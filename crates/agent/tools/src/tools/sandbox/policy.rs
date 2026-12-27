//! The sandbox policy: the paths a sandboxed Shell Call may write or must not touch.

use super::hooks_read::HooksUnreadable;
use super::repo::{Repo, protect_hooks};
use miso_core::config::DirectoryTrust;
use miso_core::project::ClientEnv;
pub(crate) use miso_core::protected_paths::ProtectedPaths;
pub(super) use miso_core::protected_paths::{MAX_LINKS, common_dir, gitdir_target};
use std::io;
use std::path::{Path, PathBuf};

/// Directories under the Client's HOME a sandboxed call may write.
const HOME_WRITE_ROOTS: &[&str] = &[".cache", ".cargo/registry", ".cargo/git"];
/// Files cargo writes directly under `~/.cargo`.
const HOME_WRITE_FILES: &[&str] = &[
    ".cargo/.package-cache",
    ".cargo/.package-cache-mutate",
    ".cargo/.global-cache",
    ".cargo/.global-cache-journal",
];
/// Credentials a sandboxed call can neither read nor write.
const HOME_SECRETS: &[&str] = &[
    ".ssh",
    ".aws",
    ".gnupg",
    ".netrc",
    ".config/gh",
    ".kube",
    ".docker",
    // Miso's own credentials at the OS defaults, hidden even when `XDG_DATA_HOME` moved them.
    // The directory, not `auth.json`: each write goes through a temporary file beside it.
    ".local/share/miso",
    "Library/Application Support/miso",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretKind {
    File,
    Dir,
}

/// A path that exists and must be hidden from a sandboxed call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Secret {
    pub(crate) path: PathBuf,
    pub(crate) kind: SecretKind,
}

/// What a sandboxed Shell Call may write, and what it must not read or write.
/// Every path is canonical (or canonical up to its deepest existing ancestor), the Protected
/// Paths' `links` apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxPolicy {
    root: PathBuf,
    trust: DirectoryTrust,
    write_roots: Vec<PathBuf>,
    /// The repo's other checkouts among the write roots.
    checkouts: Vec<PathBuf>,
    write_files: Vec<PathBuf>,
    secrets: Vec<Secret>,
    runtime_dir: Option<PathBuf>,
    protected: ProtectedPaths,
    unread: Option<Unread>,
}

/// Why a trusted root's policy is read-only for now, and what else to build the full one from.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Unread {
    why: HooksUnreadable,
    env: ClientEnv,
    auth_path: PathBuf,
    daemon_dir: PathBuf,
}

impl SandboxPolicy {
    /// Builds the policy from the Workspace Root, the Client Environment's HOME, TMPDIR and
    /// XDG_RUNTIME_DIR, the directory of Miso's auth file and the Daemon's runtime dir (its socket and lock,
    /// masked like a secret; the caller resolves it). Reads the filesystem to canonicalize and
    /// tag paths, and the Workspace Root's `.git` to find its Protected Paths. A Trusted root
    /// in a git checkout also gets every checkout of its repo as a write root, each with its own
    /// Protected Paths, and the repo's hooks folders are protected (see `repo`, which runs
    /// `git config` with the Client's config sources). An Untrusted root gets a read-only policy: no write roots, write files or
    /// Protected Paths (with nothing writable there is nothing to protect), and so does a trusted one
    /// while git cannot say where the hooks are (see `hooks_unreadable`), but the secrets and
    /// the runtime dir stay masked. Each backend adds a private temp dir per call
    /// and drops the network (see `Run::command`).
    pub fn new(
        workspace_root: &Path,
        env: &ClientEnv,
        auth_path: &Path,
        daemon_dir: &Path,
        trust: DirectoryTrust,
    ) -> io::Result<Self> {
        let root = workspace_root.canonicalize()?;
        let home = env_path(env, "HOME");
        let tmpdir = env_path(env, "TMPDIR");
        let in_home = |rel: &str| home.as_ref().map(|home| home.join(rel));
        let system_tmp = canonical_lenient(Path::new("/tmp"));
        let tmpdir = tmpdir.map(|dir| canonical_lenient(&dir));

        let mut write_roots = vec![root.clone(), system_tmp.clone()];
        write_roots.extend(tmpdir.clone());
        write_roots.extend(HOME_WRITE_ROOTS.iter().copied().filter_map(in_home));
        if cfg!(target_os = "macos") {
            write_roots.extend(in_home("Library/Caches"));
        }
        let write_files = dedup(
            HOME_WRITE_FILES
                .iter()
                .copied()
                .filter_map(in_home)
                .map(|path| canonical_lenient(&path)),
        );

        let secrets = HOME_SECRETS
            .iter()
            .copied()
            .filter_map(in_home)
            .chain(auth_path.parent().map(Path::to_path_buf))
            .chain([daemon_dir.to_path_buf()])
            .filter_map(|path| secret(&path))
            .collect();

        let runtime_dir = env_path(env, "XDG_RUNTIME_DIR").and_then(|dir| dir.canonicalize().ok());
        let mut checkouts = Vec::new();
        let mut unread = None;
        let (write_roots, write_files, protected) = match trust {
            DirectoryTrust::Trusted => match Repo::of(&root, home.as_deref(), env) {
                Ok(repo) => {
                    write_roots.extend(repo.checkouts.iter().cloned());
                    let write_roots =
                        prune_nested(write_roots.iter().map(|path| canonical_lenient(path)));
                    let protected = protected_paths_of_repo(&root, &repo, &write_roots);
                    checkouts = repo.checkouts;
                    (write_roots, write_files, protected)
                }
                // The unknown hooks folder may lie in any write root, so none is kept.
                Err(why) => {
                    unread = Some(Unread {
                        why,
                        env: env.clone(),
                        auth_path: auth_path.to_path_buf(),
                        daemon_dir: daemon_dir.to_path_buf(),
                    });
                    Default::default()
                }
            },
            DirectoryTrust::Untrusted => Default::default(),
        };

        Ok(Self {
            root,
            trust,
            write_roots,
            checkouts,
            write_files,
            secrets,
            runtime_dir,
            protected,
            unread,
        })
    }

    /// Why this policy of a trusted root is read-only, and how to try for the full one.
    #[allow(clippy::type_complexity)]
    pub(super) fn hooks_unreadable(
        &self,
    ) -> Option<(
        HooksUnreadable,
        std::sync::Arc<dyn Fn() -> Result<Self, HooksUnreadable> + Send + Sync>,
    )> {
        let (root, unread) = (self.root.clone(), self.unread.clone()?);
        let why = unread.why;
        let rebuild = move || {
            let Unread {
                env,
                auth_path,
                daemon_dir,
                ..
            } = &unread;
            let policy = Self::new(&root, env, auth_path, daemon_dir, DirectoryTrust::Trusted)
                .map_err(|_| HooksUnreadable::NoAnswer)?;
            match &policy.unread {
                Some(unread) => Err(unread.why),
                None => Ok(policy),
            }
        };
        Some((why, std::sync::Arc::new(rebuild)))
    }

    /// A policy from explicit fields, so backend goldens need no real HOME.
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_test(
        root: &str,
        write_roots: &[&str],
        write_files: &[&str],
        secrets: &[(&str, SecretKind)],
        runtime_dir: Option<&str>,
    ) -> Self {
        let paths = |paths: &[&str]| paths.iter().map(PathBuf::from).collect();
        Self {
            root: root.into(),
            trust: DirectoryTrust::Trusted,
            write_roots: paths(write_roots),
            checkouts: Vec::new(),
            write_files: paths(write_files),
            secrets: secrets
                .iter()
                .map(|(path, kind)| Secret {
                    path: path.into(),
                    kind: *kind,
                })
                .collect(),
            runtime_dir: runtime_dir.map(PathBuf::from),
            protected: ProtectedPaths::default(),
            unread: None,
        }
    }

    /// `self` as an Untrusted policy (the fields are whatever `for_test` was given).
    #[cfg(test)]
    pub(crate) fn untrusted_for_test(mut self) -> Self {
        self.trust = DirectoryTrust::Untrusted;
        self
    }

    /// `self` with explicit Protected Paths.
    #[cfg(test)]
    pub(crate) fn with_protected_for_test(mut self, protected: ProtectedPaths) -> Self {
        self.protected = protected;
        self
    }

    /// `self` with one more write root, for paths `for_test` can't spell.
    #[cfg(test)]
    pub(crate) fn with_write_root_for_test(mut self, path: PathBuf) -> Self {
        self.write_roots.push(path);
        self
    }

    /// `self` without the missing Protected Paths of checkouts removed since it was built:
    /// bubblewrap would fail every call for want of a mount point, or, for one inside another write
    /// root, make the folder again.
    pub(crate) fn without_removed_checkouts(&self) -> Self {
        let mut policy = self.clone();
        policy
            .protected
            .drop_absent_dirs_of_removed(&self.checkouts);
        policy
    }

    /// The canonical Workspace Root.
    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    /// Whether the root is trusted with a writable Sandbox.
    pub(crate) fn trust(&self) -> DirectoryTrust {
        self.trust
    }

    /// Directories (recursively) a call may write.
    pub(crate) fn write_roots(&self) -> &[PathBuf] {
        &self.write_roots
    }

    /// Single files a call may write.
    pub(crate) fn write_files(&self) -> &[PathBuf] {
        &self.write_files
    }

    /// Existing credentials hidden from a call.
    pub(crate) fn secrets(&self) -> &[Secret] {
        &self.secrets
    }

    /// The Protected Paths: read-only to a call whatever the write roots say.
    pub(crate) fn protected(&self) -> &ProtectedPaths {
        &self.protected
    }

    /// The Client's XDG_RUNTIME_DIR (D-Bus, the Miso daemon socket), when set and present.
    pub(crate) fn runtime_dir(&self) -> Option<&Path> {
        self.runtime_dir.as_deref()
    }
}

/// The Client Environment's variables that name a non-empty path.
fn env_path(env: &ClientEnv, name: &str) -> Option<PathBuf> {
    env.get(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// Canonicalizes the deepest existing ancestor of `path` and re-appends the rest.
fn canonical_lenient(path: &Path) -> PathBuf {
    if let Ok(canonical) = path.canonicalize() {
        return canonical;
    }
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => canonical_lenient(parent).join(name),
        _ => path.to_path_buf(),
    }
}

fn secret(path: &Path) -> Option<Secret> {
    let path = path.canonicalize().ok()?;
    let kind = if std::fs::symlink_metadata(&path).ok()?.is_dir() {
        SecretKind::Dir
    } else {
        SecretKind::File
    };
    Some(Secret { path, kind })
}

fn dedup(paths: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut unique: Vec<PathBuf> = Vec::new();
    for path in paths {
        if !unique.contains(&path) {
            unique.push(path);
        }
    }
    unique
}

/// Drops duplicates and every path already under another path in the list.
fn prune_nested(paths: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let paths = dedup(paths);
    paths
        .iter()
        .filter(|path| {
            !paths
                .iter()
                .any(|other| other != *path && path.starts_with(other))
        })
        .cloned()
        .collect()
}

/// The Protected Paths of `root` and of the repo's other checkouts, with the hooks folders
/// inside `write_roots`.
fn protected_paths_of_repo(root: &Path, repo: &Repo, write_roots: &[PathBuf]) -> ProtectedPaths {
    let mut protected = ProtectedPaths::of(root);
    for checkout in &repo.checkouts {
        protected.merge(ProtectedPaths::of(checkout));
    }
    for hooks in &repo.hooks {
        protect_hooks(&mut protected, hooks, write_roots);
    }
    protected
}

/// What the file tools, which write anywhere in `root`, must refuse there when no trusted
/// policy says it. Runs `git config`, as `SandboxPolicy::new` does.
pub(super) fn protected_paths_for_file_tools(
    root: &Path,
    env: &ClientEnv,
) -> Result<ProtectedPaths, HooksUnreadable> {
    let Ok(root) = root.canonicalize() else {
        return Ok(ProtectedPaths::default());
    };
    let repo = Repo::of(&root, env_path(env, "HOME").as_deref(), env)?;
    Ok(protected_paths_of_repo(
        &root,
        &repo,
        std::slice::from_ref(&root),
    ))
}

/// A copy of `env` without credentials: `*_KEY`, `*_TOKEN`, `*_SECRET`, `*PASSWORD*`, `AWS_*`
/// (any case) and `SSH_AUTH_SOCK`.
pub(crate) fn scrub_env(env: &ClientEnv) -> ClientEnv {
    ClientEnv::from_vars(env.iter().filter(|(name, _)| !is_credential(name)))
}

fn is_credential(name: &std::ffi::OsStr) -> bool {
    let name = name.to_string_lossy().to_uppercase();
    name == "SSH_AUTH_SOCK"
        || name.starts_with("AWS_")
        || name.contains("PASSWORD")
        || ["_KEY", "_TOKEN", "_SECRET"]
            .iter()
            .any(|suffix| name.ends_with(suffix))
}

#[cfg(test)]
mod tests;
