//! What the git checkout at a trusted root adds to the policy: the repo's other checkouts, which
//! become write roots, and the folders git runs hooks from, which stay read-only.
//!
//! A repo is untrusted input, so links are read as files and believed only when both ends agree.
//! `git config` is the one program run: it reads config and runs nothing from the repo.

use super::hooks_read::HooksUnreadable;
use super::policy::{MAX_LINKS, ProtectedPaths, common_dir, gitdir_target};
use miso_core::git_command::output_with_timeout;
use miso_core::project::ClientEnv;
use miso_core::protected_paths::{leaves_missing, read_link_file};
use std::ffi::OsString;
use std::io::ErrorKind;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const GIT_TIMEOUT: Duration = Duration::from_secs(5);

/// A checkout and its git dir, both canonical.
#[derive(Debug, PartialEq, Eq)]
struct Checkout {
    dir: PathBuf,
    git_dir: PathBuf,
}

#[derive(Debug, Default)]
pub(super) struct Repo {
    /// The checkouts the call may write besides the root; empty when in any doubt.
    pub(super) checkouts: Vec<PathBuf>,
    /// Where git looks for hooks, as absolute paths that may not exist.
    pub(super) hooks: Vec<PathBuf>,
}

impl Repo {
    /// Reads the repo of the canonical Workspace Root `root`, with the Client's git config. An
    /// error when git cannot say where the hooks of a checkout are: none could be kept safe.
    pub(super) fn of(
        root: &Path,
        home: Option<&Path>,
        env: &ClientEnv,
    ) -> Result<Self, HooksUnreadable> {
        let Some(git_dir) = root_git_dir(root)? else {
            return Ok(Self::default());
        };
        let git = GitConfig {
            env,
            deadline: Instant::now() + GIT_TIMEOUT,
        };
        let common = common_dir(&git_dir).unwrap_or_else(|| git_dir.clone());
        let root = Checkout {
            dir: root.to_path_buf(),
            git_dir,
        };
        // Without a HOME to keep out, nothing is widened.
        let others = match home.and_then(|home| home.canonicalize().ok()) {
            Some(home) => {
                let mut all = checkouts(&common, &root, &git)?;
                all.retain(|checkout| *checkout != root && !holds(&checkout.dir, &home));
                all
            }
            None => Vec::new(),
        };

        // The default folder is inside the common dir, so it only needs its own entry as a link.
        let default = common.join("hooks");
        let mut hooks: Vec<PathBuf> = default
            .is_symlink()
            .then_some(default)
            .into_iter()
            .collect();
        for checkout in std::iter::once(&root).chain(&others) {
            let args = ["--type=path", "--get-all", "core.hooksPath"];
            hooks.extend(
                git.values(&checkout.git_dir, &checkout.dir, &args)?
                    .into_iter()
                    .filter(|value| !value.as_os_str().is_empty())
                    .map(|value| checkout.dir.join(value)),
            );
        }
        Ok(Self {
            checkouts: others.into_iter().map(|checkout| checkout.dir).collect(),
            hooks,
        })
    }
}

/// `read`, or `None` when there is nothing there. Any other error leaves it unknown whether there
/// is a repo.
fn found<T>(read: std::io::Result<T>) -> Result<Option<T>, HooksUnreadable> {
    match read {
        Ok(value) => Ok(Some(value)),
        // A file where a folder would be holds nothing either.
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Ok(None)
        }
        Err(_) => Err(HooksUnreadable::BadConfig),
    }
}

/// The canonical git dir of `root`'s own `.git`, a dir or a `gitdir:` file; `None` without a repo.
fn root_git_dir(root: &Path) -> Result<Option<PathBuf>, HooksUnreadable> {
    let git = root.join(".git");
    let named = match found(std::fs::metadata(&git))? {
        Some(meta) if meta.is_dir() => Some(git),
        Some(meta) if meta.is_file() => {
            // `gitdir_target` takes a file it cannot read for one that names nothing.
            found(std::fs::read_to_string(&git))?;
            gitdir_target(&git, root)
        }
        _ => None,
    };
    let Some(named) = named else { return Ok(None) };
    let Some(git_dir) = found(named.canonicalize())? else {
        return Ok(None);
    };
    // Without a HEAD git takes it for no repo, such as the empty dir the Linux Sandbox leaves.
    if found(std::fs::symlink_metadata(git_dir.join("HEAD")))?.is_none() {
        return Ok(None);
    }
    // git reads `commondir` too, and would wait on a FIFO there until its deadline.
    match found(std::fs::metadata(git_dir.join("commondir")))? {
        Some(meta) if !meta.is_file() => Err(HooksUnreadable::BadConfig),
        _ => Ok(Some(git_dir)),
    }
}

/// Every checkout of the repo whose git common dir is `common`, when that is the `.git` dir of an
/// ordinary main checkout (not bare, a submodule or a separate git dir) and `root` is one of them;
/// none otherwise.
fn checkouts(
    common: &Path,
    root: &Checkout,
    git_config: &GitConfig,
) -> Result<Vec<Checkout>, HooksUnreadable> {
    let Some(main) = common.parent() else {
        return Ok(Vec::new());
    };
    let git = main.join(".git");
    let is_main_git_dir = git == common
        && std::fs::symlink_metadata(&git).is_ok_and(|meta| meta.is_dir())
        && std::fs::symlink_metadata(common.join("commondir")).is_err();
    if !is_main_git_dir {
        return Ok(Vec::new());
    }
    let bare = git_config.values(common, main, &["--type=bool", "--get-all", "core.bare"])?;
    let moved = git_config.values(common, main, &["--get-all", "core.worktree"])?;
    if bare.iter().any(|value| value == Path::new("true")) || !moved.is_empty() {
        return Ok(Vec::new());
    }

    let mut all = vec![Checkout {
        dir: main.to_path_buf(),
        git_dir: common.to_path_buf(),
    }];
    if let Ok(entries) = std::fs::read_dir(common.join("worktrees")) {
        all.extend(
            entries
                .filter_map(Result::ok)
                .filter_map(|entry| linked(common, &entry.path())),
        );
    }
    Ok(if all.contains(root) { all } else { Vec::new() })
}

/// The linked worktree that the entry `git_dir` of `common` names, when its `.git` file names the
/// entry back. A missing, moved or symlinked one is none.
fn linked(common: &Path, git_dir: &Path) -> Option<Checkout> {
    let dot_git = git_dir.join(read_link_file(&git_dir.join("gitdir"))?);
    if dot_git.file_name()? != ".git" {
        return None;
    }
    let dir = dot_git.parent()?.canonicalize().ok()?;
    let dot_git = dir.join(".git");
    let agrees = std::fs::symlink_metadata(&dot_git).is_ok_and(|meta| meta.is_file())
        // Canonical targets, so an entry that is itself a symlink does not match.
        && gitdir_target(&dot_git, &dir)?.canonicalize().ok()? == git_dir
        && git_dir.parent()? == common.join("worktrees")
        && common_dir(git_dir)? == common;
    agrees.then(|| Checkout {
        dir,
        git_dir: git_dir.to_path_buf(),
    })
}

/// Whether `dir` is `home` or holds it, compared as files so no spelling of a path slips by.
fn holds(dir: &Path, home: &Path) -> bool {
    let Ok(dir) = std::fs::metadata(dir) else {
        return true;
    };
    home.ancestors().any(|ancestor| {
        std::fs::metadata(ancestor)
            .is_ok_and(|meta| (meta.dev(), meta.ino()) == (dir.dev(), dir.ino()))
    })
}

/// `git config` as the Client's git would read it, within one deadline for all its calls.
struct GitConfig<'a> {
    env: &'a ClientEnv,
    deadline: Instant,
}

impl GitConfig<'_> {
    /// The values `git config <args>` reads for a checkout.
    fn values(
        &self,
        git_dir: &Path,
        work_tree: &Path,
        args: &[&str],
    ) -> Result<Vec<PathBuf>, HooksUnreadable> {
        let mut command = Command::new("git");
        command
            .arg("--git-dir")
            .arg(git_dir)
            .arg("--work-tree")
            .arg(work_tree)
            .args(["config", "--null"])
            .args(args)
            .current_dir("/");
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("GIT_") {
                command.env_remove(name);
            }
        }
        // The config sources are the Client's; the program and its PATH stay the Daemon's.
        for name in ["HOME", "XDG_CONFIG_HOME"] {
            match self.env.get(name) {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            };
        }
        command.envs(
            self.env
                .iter()
                .filter(|(name, _)| name.to_string_lossy().starts_with("GIT_CONFIG_")),
        );
        let output = output_with_timeout(
            command,
            self.deadline.saturating_duration_since(Instant::now()),
        )
        .ok_or(HooksUnreadable::NoAnswer)?;
        match output.status.code() {
            Some(0) => Ok(output
                .stdout
                .split(|byte| *byte == 0)
                .filter(|value| !value.is_empty())
                .map(|value| PathBuf::from(OsString::from_vec(value.to_vec())))
                .collect()),
            // Unset.
            Some(1) => Ok(Vec::new()),
            _ => Err(HooksUnreadable::BadConfig),
        }
    }
}

/// Keeps the hooks folder `path` read-only wherever it lies inside a write root: the folder, each
/// link on the way to it, and, when it does not exist, its first missing part. A folder the path
/// leaves through `..` stays in place.
pub(super) fn protect_hooks(protected: &mut ProtectedPaths, path: &Path, write_roots: &[PathBuf]) {
    follow(protected, path, write_roots, MAX_LINKS);
}

fn follow(protected: &mut ProtectedPaths, path: &Path, write_roots: &[PathBuf], hops: usize) {
    let writable = |path: &Path| write_roots.iter().any(|root| path.starts_with(root));
    let mut real = PathBuf::new();
    let mut rest = path.components();
    while let Some(part) = rest.next() {
        if part == Component::ParentDir && writable(&real) && real.is_dir() {
            protected.add_anchor(real.clone());
        }
        let next = real.join(part);
        let meta = match std::fs::symlink_metadata(&next) {
            Ok(meta) => meta,
            Err(error) => {
                if error.kind() == ErrorKind::NotFound && writable(&next) {
                    protected.add_absent(next);
                    // The Sandbox may make that folder, and then the path leads on from `real`.
                    if leaves_missing(&mut rest) {
                        continue;
                    }
                } else if writable(&real) && !real.is_dir() {
                    // A file stands where a folder would be: keep it from being replaced.
                    protected.add_present(real);
                }
                return;
            }
        };
        if meta.is_symlink() {
            if writable(&next) {
                protected.add_link(next.clone());
            }
            // One hop at a time, so that every link of a chain is kept, also one to nothing yet.
            if let (Ok(target), Some(hops)) = (std::fs::read_link(&next), hops.checked_sub(1)) {
                let target = real.join(target).join(rest.as_path());
                follow(protected, &target, write_roots, hops);
            }
            return;
        }
        // Resolves `..` and the case of a name.
        match next.canonicalize() {
            Ok(canonical) => real = canonical,
            Err(_) => return,
        }
    }
    if writable(&real) && !protected.contains(&real) {
        protected.add_present(real);
    }
}

#[cfg(test)]
mod tests;
