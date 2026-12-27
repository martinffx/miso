//! What needs git to say where a repo's hooks are, and the retry while it cannot. A success is kept
//! for the Session; a failure never is, so the next write asks git again.

use super::policy::{SandboxPolicy, protected_paths_for_file_tools};
use crate::tool::ToolError;
use miso_core::project::ClientEnv;
use miso_core::protected_paths::ProtectedPaths;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use tokio::sync::Mutex;

/// Why Miso does not know which folders git runs hooks from. Nothing may be written meanwhile: a
/// planted hook would run with the user's authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum HooksUnreadable {
    #[error(
        "Miso cannot write here: git did not say where this repository's hooks are. Check that git is installed where the Miso daemon can find it and that `git config --get-all core.hooksPath` answers quickly, then try again."
    )]
    NoAnswer,
    #[error(
        "Miso cannot write here: git could not read this repository's config to say where its hooks are. Run `git config --get-all core.hooksPath` to see the problem, fix it, then try again."
    )]
    BadConfig,
}

type Read<T> = Arc<dyn Fn() -> Result<T, HooksUnreadable> + Send + Sync>;

/// A `T` that takes a git call to make, made at most once.
struct Reread<T> {
    ready: Arc<OnceLock<T>>,
    read: Read<T>,
    /// Finished attempts, so callers that waited for one share its outcome.
    attempts: Arc<AtomicU64>,
    /// Held during an attempt; the last failure.
    failed: Arc<Mutex<HooksUnreadable>>,
}

impl<T: Send + Sync + 'static> Reread<T> {
    /// `read` runs git, so it is called off the runtime's threads.
    fn new(first: Result<T, HooksUnreadable>, read: Read<T>) -> Self {
        let ready = OnceLock::new();
        let failed = match first {
            Ok(value) => {
                let _ = ready.set(value);
                HooksUnreadable::NoAnswer
            }
            Err(why) => why,
        };
        Self {
            ready: Arc::new(ready),
            read,
            attempts: Arc::default(),
            failed: Arc::new(Mutex::new(failed)),
        }
    }

    // ponytail: a git that hangs holds up each call for one deadline; run the attempt in the
    // background if that is ever common.
    async fn get(&self) -> Result<&T, HooksUnreadable> {
        if let Some(value) = self.ready.get() {
            return Ok(value);
        }
        let seen = self.attempts.load(Ordering::SeqCst);
        let mut failed = Arc::clone(&self.failed).lock_owned().await;
        if let Some(value) = self.ready.get() {
            return Ok(value);
        }
        if self.attempts.load(Ordering::SeqCst) != seen {
            return Err(*failed);
        }
        let read = Arc::clone(&self.read);
        let (ready, attempts) = (Arc::clone(&self.ready), Arc::clone(&self.attempts));
        // The attempt holds the lock itself, so a caller that goes away does not let a second git
        // start beside it.
        let outcome = tokio::task::spawn_blocking(move || {
            let outcome = read().map(|value| {
                let _ = ready.set(value);
            });
            if let Err(why) = outcome {
                *failed = why;
            }
            attempts.fetch_add(1, Ordering::SeqCst);
            outcome
        })
        .await;
        match outcome {
            Ok(Err(why)) => Err(why),
            Ok(Ok(())) | Err(_) => self.ready.get().ok_or(HooksUnreadable::NoAnswer),
        }
    }
}

/// The policy of a Session's Sandbox: read-only until git has said where the hooks are.
pub struct SessionPolicy {
    built: SandboxPolicy,
    /// Only while `built` is read-only for want of an answer from git.
    full: Option<Reread<SandboxPolicy>>,
}

impl SessionPolicy {
    pub(super) fn new(built: SandboxPolicy) -> Self {
        let full = built
            .hooks_unreadable()
            .map(|(why, rebuild)| Reread::new(Err(why), rebuild));
        Self { built, full }
    }

    pub(super) fn current(&self) -> &SandboxPolicy {
        self.full
            .as_ref()
            .and_then(|full| full.ready.get())
            .unwrap_or(&self.built)
    }

    async fn full(&self) -> Result<&SandboxPolicy, HooksUnreadable> {
        match &self.full {
            Some(full) => full.get().await,
            None => Ok(&self.built),
        }
    }

    /// Asks git again if it has not answered yet, and says why `current` stays read-only.
    pub(super) async fn refresh(&self) -> Option<HooksUnreadable> {
        self.full().await.err()
    }
}

impl PartialEq for SessionPolicy {
    fn eq(&self, other: &Self) -> bool {
        self.current() == other.current()
    }
}

impl Eq for SessionPolicy {}

impl std::fmt::Debug for SessionPolicy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.current().fmt(f)
    }
}

/// What the `write` and `edit` tools must refuse besides the root's own Protected Paths.
#[derive(Clone)]
pub(crate) struct FileProtection(Source);

#[derive(Clone)]
enum Source {
    /// A trusted root's active policy has worked it out.
    Policy(Arc<SessionPolicy>),
    Own(Arc<Reread<ProtectedPaths>>),
}

impl FileProtection {
    pub(super) fn of_policy(policy: &Arc<SessionPolicy>) -> Self {
        Self(Source::Policy(Arc::clone(policy)))
    }

    pub(super) fn of_root(root: &Path, env: &ClientEnv) -> Self {
        let (root, env) = (root.to_path_buf(), env.clone());
        let read = move || protected_paths_for_file_tools(&root, &env);
        Self(Source::Own(Arc::new(Reread::new(read(), Arc::new(read)))))
    }

    /// Nothing besides the root's own Protected Paths.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn none() -> Self {
        let read = || Ok(ProtectedPaths::default());
        Self(Source::Own(Arc::new(Reread::new(read(), Arc::new(read)))))
    }

    /// The paths, or a refusal of every write while git cannot say where the hooks are.
    pub(crate) async fn paths(&self) -> Result<ProtectedPaths, ToolError> {
        let paths = match &self.0 {
            Source::Policy(policy) => policy.full().await.map(SandboxPolicy::protected),
            Source::Own(paths) => paths.get().await,
        };
        paths
            .cloned()
            .map_err(|why| ToolError::failure("hooks_unreadable", why.to_string()))
    }
}

#[cfg(test)]
mod tests;
