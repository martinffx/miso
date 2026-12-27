//! The paths under a Workspace Root that nothing may write, read from the filesystem. The repo's
//! other checkouts and hooks are added by the sandbox.

use std::io;
use std::path::{Component, Components, Path, PathBuf};

/// Symlinks followed along a Protected Path or a hooks folder before giving up, as many as Linux
/// follows (macOS follows 32).
pub const MAX_LINKS: usize = 40;

/// The paths a sandboxed call and the file tools must not write under a Workspace Root: its
/// `.git` (and, for a worktree or submodule, the `gitdir:` target and the git common dir) and
/// `.miso`. A symlink on the way to either is protected, and so is the first missing component,
/// so a sandboxed `git init` can't plant a `core.fsmonitor` that Miso's own git calls would run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProtectedPaths {
    present: Vec<PathBuf>,
    /// Protected Paths that are not their own canonical form: symlinks, dangling or not (on a
    /// case-insensitive volume, also a name spelt in another case). Apart from `present` because
    /// `bwrap` must never be given a symlink: depending on its version, a bind on one lands on the
    /// target or aborts the call.
    links: Vec<PathBuf>,
    absent_dirs: Vec<PathBuf>,
    /// Folders a Protected Path leaves through `..`. They stay in place, or a link put there would
    /// lead the path elsewhere, but what they hold may be written.
    anchors: Vec<PathBuf>,
}

impl ProtectedPaths {
    /// The Protected Paths of the canonical Workspace Root `root`, read from the filesystem
    /// now. A `.git` or `.miso` that does not exist is an absent dir, and so is the first missing
    /// component on the way through a dangling `.git` or `.miso` symlink.
    pub fn of(root: &Path) -> Self {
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
                let walk = walk(gitdir);
                paths.add_links(walk.links);
                paths.add_anchors(walk.anchors);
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

    /// Protects `path` itself, every symlink followed from it and whatever is missing.
    fn add_named(&mut self, path: &Path) {
        let walk = walk(path);
        self.add_links(walk.links);
        self.add_anchors(walk.anchors);
        for missing in walk.missing {
            self.add_absent(missing);
        }
        if let Some(end) = walk.end {
            self.add_present(end);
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

    fn add_anchors(&mut self, anchors: Vec<PathBuf>) {
        for anchor in anchors {
            self.add_anchor(anchor);
        }
    }

    /// Paths that exist, by their canonical form: none is a symlink.
    pub fn present(&self) -> &[PathBuf] {
        &self.present
    }

    /// Directories that do not exist yet and must stay uncreatable; the parent of each exists.
    /// One found through a symlink may lie anywhere, outside every write root too.
    pub fn absent_dirs(&self) -> &[PathBuf] {
        &self.absent_dirs
    }

    /// Canonical directories that must stay in place. They are not Protected Paths: `named` and
    /// `contains` leave them out, since what they hold may be written.
    pub fn anchors(&self) -> &[PathBuf] {
        &self.anchors
    }

    /// Whether `path` is a Protected Path or lies under one.
    pub fn contains(&self, path: &Path) -> bool {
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
    pub fn named(&self) -> impl Iterator<Item = &PathBuf> {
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

    pub fn merge(&mut self, other: Self) {
        for path in other.present {
            push_new(&mut self.present, path);
        }
        for path in other.links {
            self.add_link(path);
        }
        for path in other.absent_dirs {
            self.add_absent(path);
        }
        self.add_anchors(other.anchors);
    }

    pub fn add_anchor(&mut self, path: PathBuf) {
        push_new(&mut self.anchors, path);
    }

    pub fn add_absent(&mut self, path: PathBuf) {
        push_new(&mut self.absent_dirs, path);
    }

    /// Protects a link itself, not what it points at.
    pub fn add_link(&mut self, path: PathBuf) {
        push_new(&mut self.links, path);
    }

    pub fn add_present(&mut self, path: PathBuf) {
        let canonical = path.canonicalize().ok();
        if canonical.as_ref() != Some(&path) {
            self.add_link(path);
        }
        if let Some(real) = canonical {
            push_new(&mut self.present, real);
        }
    }

    /// Drops the absent dirs inside a checkout that is no longer a directory.
    pub fn drop_absent_dirs_of_removed(&mut self, checkouts: &[PathBuf]) {
        self.absent_dirs.retain(|path| {
            !checkouts
                .iter()
                .any(|checkout| path.starts_with(checkout) && !checkout.is_dir())
        });
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn for_test(present: &[&str], absent_dirs: &[&str]) -> Self {
        let paths = |paths: &[&str]| paths.iter().map(PathBuf::from).collect();
        Self {
            present: paths(present),
            links: Vec::new(),
            absent_dirs: paths(absent_dirs),
            anchors: Vec::new(),
        }
    }
}

fn push_new(paths: &mut Vec<PathBuf>, path: PathBuf) {
    if !paths.contains(&path) {
        paths.push(path);
    }
}

/// The target of a `.git` file's `gitdir:` line, which need not exist.
pub fn gitdir_target(git_file: &Path, root: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(git_file).ok()?;
    let target = text.lines().find_map(|line| line.strip_prefix("gitdir:"))?;
    Some(root.join(target.trim()))
}

/// What following a Protected Path finds.
#[derive(Default)]
struct Walk {
    /// Every symlink followed, each named in its canonical parent.
    links: Vec<PathBuf>,
    /// Every component that does not exist, named in its canonical parent. There is more than one
    /// only when the path leaves the one before through `..`.
    missing: Vec<PathBuf>,
    /// Every directory left through `..`, canonical.
    anchors: Vec<PathBuf>,
    /// Where the path would lead if the `missing` folders were made, when that exists.
    end: Option<PathBuf>,
}

/// Follows `path` a component at a time, through every symlink on the way and the one it ends at,
/// and stops at the first component that does not exist, unless a `..` leaves it again: the
/// Sandbox may make that folder, so what follows counts too.
/// A loop and an unreadable link give no missing path.
fn walk(path: &Path) -> Walk {
    let mut walk = Walk::default();
    let mut path = path.to_path_buf();
    'follow: while walk.links.len() < MAX_LINKS {
        let mut prefix = PathBuf::new();
        let mut rest = path.components();
        while let Some(part) = rest.next() {
            if part == Component::ParentDir
                && let Ok(left) = prefix.canonicalize()
                && left.is_dir()
            {
                walk.anchors.push(left);
            }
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
                    if error.kind() != io::ErrorKind::NotFound {
                        break 'follow;
                    }
                    let Some(missing) = canonical_name(&prefix) else {
                        break 'follow;
                    };
                    walk.missing.push(missing);
                    if !leaves_missing(&mut rest) {
                        break 'follow;
                    }
                    prefix.pop();
                }
            }
        }
        if !walk.missing.is_empty() {
            walk.end = Some(prefix);
        }
        break;
    }
    walk
}

/// Moves `rest`, met inside a folder that does not exist, past the `..` that leaves that folder,
/// and says whether there is one. Nothing is in such a folder, so names below it need no look.
pub fn leaves_missing(rest: &mut Components<'_>) -> bool {
    let mut depth = 1usize;
    while depth > 0 {
        match rest.next() {
            Some(Component::ParentDir) => depth -= 1,
            Some(Component::Normal(_)) => depth += 1,
            Some(_) => {}
            None => return false,
        }
    }
    true
}

/// `path`'s name in its canonical parent.
fn canonical_name(path: &Path) -> Option<PathBuf> {
    Some(path.parent()?.canonicalize().ok()?.join(path.file_name()?))
}

/// The canonical git common dir of a gitdir that names one in its `commondir` file (a linked
/// worktree), which is not the gitdir itself.
pub fn common_dir(gitdir: &Path) -> Option<PathBuf> {
    let target = read_link_file(&gitdir.join("commondir"))?;
    gitdir.join(target).canonicalize().ok()
}

/// The path in a regular file of one line; anything else (a FIFO would block) is none.
pub fn read_link_file(file: &Path) -> Option<PathBuf> {
    std::fs::metadata(file).ok()?.is_file().then_some(())?;
    let text = std::fs::read_to_string(file).ok()?;
    Some(PathBuf::from(text.trim()))
}
