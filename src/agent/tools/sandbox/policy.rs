//! The sandbox policy: the paths a sandboxed Shell Call may write or must not touch.

use super::repo::{Repo, protect_hooks};
use crate::config::DirectoryTrust;
use crate::project::ClientEnv;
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
    ".local/share/miso/auth.json",
    "Library/Application Support/miso/auth.json",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SecretKind {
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
/// Every path is canonical (or canonical up to its deepest existing ancestor).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SandboxPolicy {
    root: PathBuf,
    trust: DirectoryTrust,
    write_roots: Vec<PathBuf>,
    write_files: Vec<PathBuf>,
    secrets: Vec<Secret>,
    runtime_dir: Option<PathBuf>,
    protected: ProtectedPaths,
}

impl SandboxPolicy {
    /// Builds the policy from the Workspace Root, the Client Environment's HOME, TMPDIR and
    /// XDG_RUNTIME_DIR, Miso's auth file and the Daemon's runtime dir (its socket and lock,
    /// masked like a secret; the caller resolves it). Reads the filesystem to canonicalize and
    /// tag paths, and the Workspace Root's `.git` to find its Protected Paths. A Trusted root
    /// in a git checkout also gets every checkout of its repo as a write root, each with its own
    /// Protected Paths, and the repo's hooks folders are protected (see `repo`, which runs
    /// `git config` with the Client's config sources). An Untrusted root gets a read-only policy: no write roots, write files or
    /// Protected Paths (with nothing writable there is nothing to protect), but the secrets and
    /// the runtime dir stay masked. Each backend adds a private temp dir per call
    /// and drops the network (see `Run::command`).
    pub(crate) fn new(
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
            .chain([auth_path.to_path_buf(), daemon_dir.to_path_buf()])
            .filter_map(|path| secret(&path))
            .collect();

        let runtime_dir = env_path(env, "XDG_RUNTIME_DIR").and_then(|dir| dir.canonicalize().ok());
        let (write_roots, write_files, protected) = match trust {
            DirectoryTrust::Trusted => {
                let repo = Repo::of(&root, home.as_deref(), env);
                write_roots.extend(repo.checkouts.iter().cloned());
                let write_roots =
                    prune_nested(write_roots.iter().map(|path| canonical_lenient(path)));
                let mut protected = ProtectedPaths::of(&root);
                for checkout in &repo.checkouts {
                    protected.merge(ProtectedPaths::of(checkout));
                }
                for hooks in &repo.hooks {
                    protect_hooks(&mut protected, hooks, &write_roots);
                }
                (write_roots, write_files, protected)
            }
            DirectoryTrust::Untrusted => Default::default(),
        };

        Ok(Self {
            root,
            trust,
            write_roots,
            write_files,
            secrets,
            runtime_dir,
            protected,
        })
    }

    /// A policy from explicit fields, so backend goldens need no real HOME.
    #[cfg(test)]
    pub(crate) fn for_test(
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

    /// `self` without the missing Protected Paths whose folder has gone since it was built (a
    /// removed worktree): bubblewrap cannot make their mount points, and would fail every call.
    pub(crate) fn without_vanished_absent_dirs(&self) -> Self {
        let mut policy = self.clone();
        policy.protected.absent_dirs.retain(|dir| {
            dir.parent()
                .is_some_and(|parent| parent == self.root || parent.is_dir())
        });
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

/// The paths a sandboxed call and the file tools must not write under a Workspace Root: its
/// `.git` (and, for a worktree or submodule, the `gitdir:` target and the git common dir) and
/// `.miso`. A missing `.git` is protected too, so a sandboxed `git init` can't plant a
/// `core.fsmonitor` that Miso's own git calls would run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ProtectedPaths {
    present: Vec<PathBuf>,
    absent_dirs: Vec<PathBuf>,
}

impl ProtectedPaths {
    /// The Protected Paths of the canonical Workspace Root `root`, read from the filesystem
    /// now. A `.git` or `.miso` that does not exist is an absent dir.
    pub(crate) fn of(root: &Path) -> Self {
        let mut paths = Self::default();
        let git = root.join(".git");
        if std::fs::symlink_metadata(&git).is_err() {
            paths.absent_dirs.push(git);
        } else if let Ok(meta) = std::fs::metadata(&git) {
            paths.add_present(git.clone());
            let gitdir = if meta.is_file() {
                gitdir_target(&git, root)
            } else {
                git.canonicalize().ok()
            };
            if let Some(gitdir) = gitdir {
                paths.add_present(gitdir.clone());
                if let Some(common) = common_dir(&gitdir) {
                    paths.add_present(common);
                }
            }
        } else {
            paths.add_present(git);
        }
        let miso = root.join(".miso");
        if std::fs::symlink_metadata(&miso).is_ok() {
            paths.add_present(miso);
        } else {
            paths.absent_dirs.push(miso);
        }
        paths
    }

    /// Paths that exist, each also by its canonical target when it is a symlink.
    pub(crate) fn present(&self) -> &[PathBuf] {
        &self.present
    }

    /// Directories that do not exist yet and must stay uncreatable.
    pub(crate) fn absent_dirs(&self) -> &[PathBuf] {
        &self.absent_dirs
    }

    /// Whether `path` is a Protected Path or lies under one.
    pub(crate) fn contains(&self, path: &Path) -> bool {
        self.present
            .iter()
            .chain(&self.absent_dirs)
            .any(|protected| path.starts_with(protected))
    }

    /// Whether the first component of `relative` (a path under the Workspace Root) is `.git` or
    /// `.miso` in any case, so `.MISO` can't create `.miso` on a case-insensitive volume while
    /// none exists to canonicalize to.
    pub(crate) fn names_protected_dir(relative: &Path) -> bool {
        relative.components().next().is_some_and(|first| {
            let first = first.as_os_str();
            [".git", ".miso"]
                .iter()
                .any(|name| first.eq_ignore_ascii_case(name))
        })
    }

    fn merge(&mut self, other: Self) {
        for path in other.present {
            self.add_link(path);
        }
        for path in other.absent_dirs {
            self.add_absent(path);
        }
    }

    pub(super) fn add_absent(&mut self, path: PathBuf) {
        if !self.absent_dirs.contains(&path) {
            self.absent_dirs.push(path);
        }
    }

    /// Protects `path` itself, not what it points at.
    pub(super) fn add_link(&mut self, path: PathBuf) {
        if !self.present.contains(&path) {
            self.present.push(path);
        }
    }

    pub(super) fn add_present(&mut self, path: PathBuf) {
        let canonical = path.canonicalize().ok().filter(|real| *real != path);
        for path in std::iter::once(path).chain(canonical) {
            self.add_link(path);
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test(present: &[&str], absent_dirs: &[&str]) -> Self {
        let paths = |paths: &[&str]| paths.iter().map(PathBuf::from).collect();
        Self {
            present: paths(present),
            absent_dirs: paths(absent_dirs),
        }
    }
}

/// The canonical target of a `.git` file's `gitdir:` line, when it exists.
pub(super) fn gitdir_target(git_file: &Path, root: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(git_file).ok()?;
    let target = text.lines().find_map(|line| line.strip_prefix("gitdir:"))?;
    root.join(target.trim()).canonicalize().ok()
}

/// The canonical git common dir of a gitdir that names one in its `commondir` file (a linked
/// worktree), which is not the gitdir itself.
pub(super) fn common_dir(gitdir: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(gitdir.join("commondir")).ok()?;
    gitdir.join(text.trim()).canonicalize().ok()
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
