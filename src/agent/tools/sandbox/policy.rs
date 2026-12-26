//! The sandbox policy: the paths a sandboxed Shell Call may write or must not touch.

use super::repo::{Repo, protect_hooks, read_link_file};
use crate::config::DirectoryTrust;
use crate::project::ClientEnv;
use std::io;
use std::path::{Component, Path, PathBuf};

/// Directories under the Client's HOME a sandboxed call may write.
const HOME_WRITE_ROOTS: &[&str] = &[".cache", ".cargo/registry", ".cargo/git"];
/// Files cargo writes directly under `~/.cargo`.
const HOME_WRITE_FILES: &[&str] = &[
    ".cargo/.package-cache",
    ".cargo/.package-cache-mutate",
    ".cargo/.global-cache",
    ".cargo/.global-cache-journal",
];
/// Symlinks followed along a Protected Path or a hooks folder before giving up, as many as Linux
/// follows (macOS follows 32).
pub(super) const MAX_LINKS: usize = 40;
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
/// Every path is canonical (or canonical up to its deepest existing ancestor), the Protected
/// Paths' `links` apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SandboxPolicy {
    root: PathBuf,
    trust: DirectoryTrust,
    write_roots: Vec<PathBuf>,
    /// The repo's other checkouts among the write roots.
    checkouts: Vec<PathBuf>,
    write_files: Vec<PathBuf>,
    secrets: Vec<Secret>,
    runtime_dir: Option<PathBuf>,
    protected: ProtectedPaths,
}

impl SandboxPolicy {
    /// Builds the policy from the Workspace Root, the Client Environment's HOME, TMPDIR and
    /// XDG_RUNTIME_DIR, the directory of Miso's auth file and the Daemon's runtime dir (its socket and lock,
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
            .chain(auth_path.parent().map(Path::to_path_buf))
            .chain([daemon_dir.to_path_buf()])
            .filter_map(|path| secret(&path))
            .collect();

        let runtime_dir = env_path(env, "XDG_RUNTIME_DIR").and_then(|dir| dir.canonicalize().ok());
        let mut checkouts = Vec::new();
        let (write_roots, write_files, protected) = match trust {
            DirectoryTrust::Trusted => {
                let repo = Repo::of(&root, home.as_deref(), env);
                write_roots.extend(repo.checkouts.iter().cloned());
                let write_roots =
                    prune_nested(write_roots.iter().map(|path| canonical_lenient(path)));
                let protected = ProtectedPaths::of_repo(&root, &repo, &write_roots);
                checkouts = repo.checkouts;
                (write_roots, write_files, protected)
            }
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
        policy.protected.absent_dirs.retain(|path| {
            !self
                .checkouts
                .iter()
                .any(|checkout| path.starts_with(checkout) && !checkout.is_dir())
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
/// `.miso`. A symlink on the way to either is protected, and so is the first missing component,
/// so a sandboxed `git init` can't plant a `core.fsmonitor` that Miso's own git calls would run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ProtectedPaths {
    present: Vec<PathBuf>,
    /// Protected Paths that are not their own canonical form: symlinks, dangling or not (on a
    /// case-insensitive volume, also a name spelt in another case). Apart from `present` because
    /// `bwrap` must never be given a symlink: depending on its version, a bind on one lands on the
    /// target or aborts the call.
    links: Vec<PathBuf>,
    absent_dirs: Vec<PathBuf>,
}

impl ProtectedPaths {
    /// The Protected Paths of the canonical Workspace Root `root`, read from the filesystem
    /// now. A `.git` or `.miso` that does not exist is an absent dir, and so is the first missing
    /// component on the way through a dangling `.git` or `.miso` symlink.
    pub(crate) fn of(root: &Path) -> Self {
        let mut paths = Self::default();
        let git = root.join(".git");
        paths.add_named(&git);
        if let Ok(meta) = std::fs::metadata(&git) {
            let gitdir = if meta.is_file() {
                gitdir_target(&git, root)
            } else {
                Some(git)
            };
            if let Some(gitdir) = &gitdir {
                paths.add_links(walk(gitdir).links);
            }
            if let Some(gitdir) = gitdir.and_then(|dir| dir.canonicalize().ok()) {
                paths.add_present(gitdir.clone());
                if let Some(common) = common_dir(&gitdir) {
                    paths.add_present(common);
                }
            }
        }
        paths.add_named(&root.join(".miso"));
        paths
    }

    /// The Protected Paths of `root` and of the repo's other checkouts, with the hooks folders
    /// inside `write_roots`.
    fn of_repo(root: &Path, repo: &Repo, write_roots: &[PathBuf]) -> Self {
        let mut protected = Self::of(root);
        for checkout in &repo.checkouts {
            protected.merge(Self::of(checkout));
        }
        for hooks in &repo.hooks {
            protect_hooks(&mut protected, hooks, write_roots);
        }
        protected
    }

    /// What the file tools, which write anywhere in `root`, must refuse there when no trusted
    /// policy says it. Runs `git config`, as `SandboxPolicy::new` does.
    pub(crate) fn for_file_tools(root: &Path, env: &ClientEnv) -> Self {
        let Ok(root) = root.canonicalize() else {
            return Self::default();
        };
        let repo = Repo::of(&root, env_path(env, "HOME").as_deref(), env);
        Self::of_repo(&root, &repo, std::slice::from_ref(&root))
    }

    /// Protects `path` itself, every symlink followed from it and whatever is missing.
    fn add_named(&mut self, path: &Path) {
        let walk = walk(path);
        self.add_links(walk.links);
        if let Some(missing) = walk.missing {
            self.add_absent(missing);
        }
        if std::fs::symlink_metadata(path).is_ok() {
            self.add_present(path.to_path_buf());
        }
    }

    /// Protects each link by its name only: one above a target may point at a directory that must
    /// stay writable, such as `/tmp` on macOS.
    fn add_links(&mut self, links: Vec<PathBuf>) {
        for link in links {
            self.add_link(link);
        }
    }

    /// Paths that exist, by their canonical form: none is a symlink.
    pub(crate) fn present(&self) -> &[PathBuf] {
        &self.present
    }

    /// Directories that do not exist yet and must stay uncreatable; the parent of each exists.
    /// One found through a symlink may lie anywhere, outside every write root too.
    pub(crate) fn absent_dirs(&self) -> &[PathBuf] {
        &self.absent_dirs
    }

    /// Whether `path` is a Protected Path or lies under one.
    pub(crate) fn contains(&self, path: &Path) -> bool {
        self.named().any(|protected| path.starts_with(protected))
    }

    /// Whether `path` lies under a missing Protected Path spelt in any case: on a case-insensitive
    /// volume it would create that path, and nothing exists yet to canonicalize to.
    pub(crate) fn contains_missing(&self, path: &Path) -> bool {
        self.absent_dirs.iter().any(|absent| {
            let mut parts = path.components();
            absent.components().all(|part| {
                parts
                    .next()
                    .is_some_and(|other| part.as_os_str().eq_ignore_ascii_case(other))
            })
        })
    }

    /// Every path a Protected Path goes by: `present`, the links to them and `absent_dirs`.
    pub(crate) fn named(&self) -> impl Iterator<Item = &PathBuf> {
        self.present
            .iter()
            .chain(&self.links)
            .chain(&self.absent_dirs)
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
            push_new(&mut self.present, path);
        }
        for path in other.links {
            self.add_link(path);
        }
        for path in other.absent_dirs {
            self.add_absent(path);
        }
    }

    pub(super) fn add_absent(&mut self, path: PathBuf) {
        push_new(&mut self.absent_dirs, path);
    }

    /// Protects a link itself, not what it points at.
    pub(super) fn add_link(&mut self, path: PathBuf) {
        push_new(&mut self.links, path);
    }

    pub(super) fn add_present(&mut self, path: PathBuf) {
        let canonical = path.canonicalize().ok();
        if canonical.as_ref() != Some(&path) {
            self.add_link(path);
        }
        if let Some(real) = canonical {
            push_new(&mut self.present, real);
        }
    }

    #[cfg(test)]
    pub(crate) fn for_test(present: &[&str], absent_dirs: &[&str]) -> Self {
        let paths = |paths: &[&str]| paths.iter().map(PathBuf::from).collect();
        Self {
            present: paths(present),
            links: Vec::new(),
            absent_dirs: paths(absent_dirs),
        }
    }
}

fn push_new(paths: &mut Vec<PathBuf>, path: PathBuf) {
    if !paths.contains(&path) {
        paths.push(path);
    }
}

/// The target of a `.git` file's `gitdir:` line, which need not exist.
pub(super) fn gitdir_target(git_file: &Path, root: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(git_file).ok()?;
    let target = text.lines().find_map(|line| line.strip_prefix("gitdir:"))?;
    Some(root.join(target.trim()))
}

/// What following a Protected Path finds.
#[derive(Default)]
struct Walk {
    /// Every symlink followed, each named in its canonical parent.
    links: Vec<PathBuf>,
    /// The first component that does not exist, named in its canonical parent.
    missing: Option<PathBuf>,
}

/// Follows `path` a component at a time, through every symlink on the way and the one it ends at,
/// and stops at the first component that does not exist.
/// A loop, an unreadable link and a `..` after a missing component give no missing path.
fn walk(path: &Path) -> Walk {
    let mut walk = Walk::default();
    let mut path = path.to_path_buf();
    'follow: while walk.links.len() < MAX_LINKS {
        let mut prefix = PathBuf::new();
        let mut rest = path.components();
        while let Some(part) = rest.next() {
            prefix.push(part);
            match std::fs::symlink_metadata(&prefix) {
                Ok(meta) if meta.is_symlink() => {
                    let (Some(link), Ok(target)) =
                        (canonical_name(&prefix), std::fs::read_link(&prefix))
                    else {
                        break 'follow;
                    };
                    let mut next = link.parent().unwrap_or(&link).join(target);
                    next.extend(rest);
                    walk.links.push(link);
                    path = next;
                    continue 'follow;
                }
                Ok(_) => {}
                Err(error) => {
                    let resolvable = rest.all(|part| matches!(part, Component::Normal(_)));
                    if error.kind() == io::ErrorKind::NotFound && resolvable {
                        walk.missing = canonical_name(&prefix);
                    }
                    break 'follow;
                }
            }
        }
        break;
    }
    walk
}

/// `path`'s name in its canonical parent.
fn canonical_name(path: &Path) -> Option<PathBuf> {
    Some(path.parent()?.canonicalize().ok()?.join(path.file_name()?))
}

/// The canonical git common dir of a gitdir that names one in its `commondir` file (a linked
/// worktree), which is not the gitdir itself.
pub(super) fn common_dir(gitdir: &Path) -> Option<PathBuf> {
    let target = read_link_file(&gitdir.join("commondir"))?;
    gitdir.join(target).canonicalize().ok()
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
