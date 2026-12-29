//! Where a shell command may reach without asking: the Workspace Root.
//!
//! A command with a path argument outside the scope always prompts, whichever Permission Rule
//! would otherwise match (ADR-0005). The check is deliberately simple and lexical: it catches the
//! ordinary ways a command leaves the project (`/etc/passwd`, `../x`), to prevent mistakes. It
//! does not follow symlinks or look inside flag values, and it is not a sandbox.

use std::path::{Component, Path, PathBuf};

use super::shell_segments::Segment;
use crate::project::ClientEnv;

/// Why a `read_roots` entry was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReadRootError {
    #[error("read root `{0}` must be an absolute path or start with `~/`")]
    NotAbsolute(String),
    #[error("read root `{0}` is not an existing directory")]
    NotADirectory(String),
}

/// An extra directory the agent may read but not change (`[permissions] read_roots`). Built only
/// through `ReadRoot::resolve`: absolute after `~` expansion, an existing directory, canonical.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadRoot(PathBuf);

impl ReadRoot {
    pub fn path(&self) -> &Path {
        &self.0
    }

    /// The usable roots among the configured `entries`, with `~` taken from the Session's Client
    /// Environment. One that is relative or no longer an existing directory is logged and
    /// skipped: a stale optional setting must not stop miso.
    pub fn resolve_all(entries: &[String], env: &ClientEnv) -> Vec<Self> {
        entries
            .iter()
            .filter_map(|entry| match Self::resolve(entry.clone(), env) {
                Ok(root) => Some(root),
                Err(error) => {
                    tracing::warn!(%error, "ignoring a [permissions] read_roots entry");
                    None
                }
            })
            .collect()
    }
}

impl ReadRoot {
    /// Parses one configured entry. A leading `~/` is the Client Environment's `HOME`, not the
    /// daemon's, so each Session reads from its own user's home. A Client with no `HOME` falls
    /// back to the user's home directory, as before.
    pub fn resolve(raw: String, env: &ClientEnv) -> Result<Self, ReadRootError> {
        let expanded = match raw.strip_prefix("~/") {
            Some(rest) => env
                .get("HOME")
                .filter(|home| !home.is_empty())
                .map(PathBuf::from)
                .or_else(dirs::home_dir)
                .map(|home| home.join(rest)),
            None => Some(PathBuf::from(&raw)),
        };
        let Some(path) = expanded.filter(|path| path.is_absolute()) else {
            return Err(ReadRootError::NotAbsolute(raw));
        };
        match std::fs::canonicalize(&path) {
            Ok(path) if path.is_dir() => Ok(Self(path)),
            _ => Err(ReadRootError::NotADirectory(raw)),
        }
    }
}

/// The directory shell commands may name without a prompt.
#[derive(Debug, Clone)]
pub struct WorkspaceScope {
    root: PathBuf,
    read_roots: Vec<PathBuf>,
}

impl WorkspaceScope {
    /// Scope for `root`, canonicalized once so an absolute path written with the real location
    /// (`/private/tmp` for `/tmp`) is still inside. Falls back to `root` as given.
    pub fn new(root: PathBuf) -> Self {
        Self {
            root: std::fs::canonicalize(&root).unwrap_or(root),
            read_roots: Vec::new(),
        }
    }

    pub fn with_read_roots(mut self, roots: &[ReadRoot]) -> Self {
        self.read_roots = roots.iter().map(|root| root.path().to_path_buf()).collect();
        self
    }

    /// A fixed root, so tests resolve paths lexically and never touch the disk.
    #[cfg(any(test, feature = "test-support"))]
    pub fn for_tests() -> Self {
        Self::new(PathBuf::from("/workspace"))
    }

    /// True when any argument of any segment is a path outside the scope. The program word is
    /// exempt: rules already match it literally (see `program_leaves_workspace`). With
    /// `reading_only`, paths inside a read-only root count as inside too; the caller passes it
    /// only for commands that cannot write.
    pub(crate) fn leaves_workspace(&self, segments: &[Segment], reading_only: bool) -> bool {
        segments
            .iter()
            .flat_map(|segment| segment.words.iter().skip(1))
            .any(|word| self.is_outside(word, reading_only))
    }

    /// [`Self::leaves_workspace`] for a call that Yolo Mode runs in an active Sandbox: paths below
    /// a shared temp dir count as inside, and the `files` it redirects to are checked too, never as
    /// read-only root paths.
    pub(crate) fn contained_call_leaves_workspace(
        &self,
        segments: &[Segment],
        files: &[String],
        reading_only: bool,
    ) -> bool {
        let arguments = segments
            .iter()
            .flat_map(|segment| segment.words.iter().skip(1));
        arguments
            .map(|word| (word, reading_only))
            .chain(files.iter().map(|file| (file, false)))
            .any(|(word, reading_only)| self.is_outside(word, reading_only) && !is_temp(word))
    }

    /// True when some segment's program word is a path outside the scope. Checked with the same
    /// rule as arguments and never as a read-only root path. Under Yolo Mode such a command goes
    /// through the Permission Rules and may prompt.
    pub(crate) fn program_leaves_workspace(&self, segments: &[Segment]) -> bool {
        segments
            .iter()
            .filter_map(|segment| segment.words.first())
            .any(|word| self.is_outside(word, false))
    }

    // review-decision: flag values (`--x=/etc/y`, `-f/etc/y`) and interpreter scripts (`sh -c '…'`) are not inspected as paths — this is a lexical filter, not a sandbox (ADR-0005). Under Yolo Mode they run unprompted; the user accepted this and ADR-0017 records it as a limitation. Reconsider if Yolo Mode is meant to be a security boundary.
    fn is_outside(&self, word: &str, reading_only: bool) -> bool {
        if !(word.contains('/') || word == "..") {
            return false;
        }
        let path = Path::new(word);
        let joined = if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.root.join(path)
        };
        let joined = normalize(&joined);
        !(joined.starts_with(&self.root)
            || (reading_only && self.read_roots.iter().any(|root| joined.starts_with(root))))
    }
}

/// The system's shared temp dir, and where it really is on macOS.
const TEMP_DIRS: [&str; 2] = ["/tmp", "/private/tmp"];

/// True for an absolute path strictly below a shared temp dir, never the directory itself.
/// Lexical like the rest: a symlink there can lead out, which only the Sandbox stops.
fn is_temp(word: &str) -> bool {
    let path = normalize(Path::new(word));
    TEMP_DIRS
        .iter()
        .any(|dir| path.starts_with(dir) && path != Path::new(dir))
}

/// Removes `.` and resolves `..` without touching the disk. `..` at the root stays at the root.
// review-decision: paths are compared lexically and symlinks are not followed — the guard never touches the disk per command (ADR-0005). Reconsider if out-of-workspace reads through committed symlinks become a concern.
fn normalize(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(words: &[&str]) -> Segment {
        Segment {
            words: words.iter().map(|word| (*word).to_owned()).collect(),
        }
    }

    fn leaves(words: &[&str]) -> bool {
        WorkspaceScope::for_tests().leaves_workspace(&[seg(words)], false)
    }

    #[test]
    fn absolute_and_parent_paths_are_outside() {
        for words in [
            &["cat", "/etc/passwd"][..],
            &["ls", "/"],
            &["ls", ".."],
            &["cat", "../x"],
            &["cat", "./../x"],
            &["cat", "a/../../x"],
            &["grep", "-r", "secret", "/Users/me"],
            // A sibling that merely shares the root's name as a prefix is outside.
            &["cat", "/workspace-other/x"],
        ] {
            assert!(leaves(words), "{words:?} should leave the workspace");
        }
    }

    #[test]
    fn paths_inside_the_workspace_are_inside() {
        for words in [
            &["ls"][..],
            &["ls", "src"],
            &["cat", "src/main.rs"],
            &["cat", "./src/main.rs"],
            &["grep", "-rn", "todo", "."],
            &["ls", "a/../b"],
            &["cat", "/workspace/src/x"],
            // Not paths: URLs, sed scripts, plain words and flags.
            &["echo", "https://example.com/a/../b"],
            &["sed", "s/a/b/"],
            &["echo", "hello"],
            &["cargo", "test", "--lib"],
        ] {
            assert!(!leaves(words), "{words:?} should stay inside");
        }
    }

    #[test]
    fn the_program_word_is_checked_by_its_own_method() {
        let scope = WorkspaceScope::for_tests();
        let outside = [seg(&["/usr/bin/git", "status"])];
        assert!(!scope.leaves_workspace(&outside, false));
        assert!(scope.program_leaves_workspace(&outside));
        assert!(scope.program_leaves_workspace(&[seg(&["ls"]), seg(&["../x/run"])]));
        assert!(
            !scope.program_leaves_workspace(&[seg(&["./a.sh", "/etc/passwd"]), seg(&["cargo"])])
        );
    }

    #[test]
    fn the_program_word_is_never_a_path_argument() {
        assert!(!leaves(&["/usr/bin/git", "status"]));
    }

    #[test]
    fn every_segment_is_checked() {
        let scope = WorkspaceScope::for_tests();
        assert!(scope.leaves_workspace(&[seg(&["ls"]), seg(&["cat", "/etc/passwd"])], false));
        assert!(!scope.leaves_workspace(&[seg(&["ls"]), seg(&["cat", "Cargo.toml"])], false));
    }

    fn scope_with_read_root(dir: &Path) -> WorkspaceScope {
        let root =
            ReadRoot::resolve(dir.to_string_lossy().into_owned(), &ClientEnv::default()).unwrap();
        WorkspaceScope::for_tests().with_read_roots(&[root])
    }

    #[test]
    fn read_root_must_be_an_existing_absolute_directory() {
        let dir = tempfile::tempdir().unwrap();
        let ok = ReadRoot::resolve(
            dir.path().to_string_lossy().into_owned(),
            &ClientEnv::default(),
        )
        .unwrap();
        assert_eq!(ok.path(), std::fs::canonicalize(dir.path()).unwrap());
        for bad in ["relative/dir", "/definitely/not/here"] {
            assert!(
                ReadRoot::resolve(bad.to_owned(), &ClientEnv::default()).is_err(),
                "{bad}"
            );
        }
        let file = dir.path().join("f");
        std::fs::write(&file, "x").unwrap();
        assert!(
            ReadRoot::resolve(file.to_string_lossy().into_owned(), &ClientEnv::default()).is_err()
        );
    }

    #[test]
    fn a_tilde_resolves_from_the_clients_home_not_the_daemons() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join("notes")).unwrap();
        let client = ClientEnv::from_vars([("HOME", home.path())]);

        let root = ReadRoot::resolve("~/notes".into(), &client).unwrap();
        assert_eq!(
            root.path(),
            std::fs::canonicalize(home.path().join("notes")).unwrap()
        );
        assert_eq!(ReadRoot::resolve_all(&["~/notes".into()], &client), [root]);
    }

    #[test]
    fn read_only_commands_may_name_a_read_root_and_others_may_not() {
        let dir = tempfile::tempdir().unwrap();
        let scope = scope_with_read_root(dir.path());
        let inside = format!("{}/src/lib.rs", scope.read_roots[0].display());
        let segments = [seg(&["cat", &inside])];
        assert!(!scope.leaves_workspace(&segments, true));
        assert!(scope.leaves_workspace(&segments, false));
        // A read root does not open its parent or a sibling.
        let sibling = format!("{}-x/f", scope.read_roots[0].display());
        assert!(scope.leaves_workspace(&[seg(&["cat", &sibling])], true));
        assert!(scope.leaves_workspace(&[seg(&["cat", "/etc/passwd"])], true));
    }

    #[test]
    fn the_root_is_canonical_so_its_real_path_is_inside() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(dir.path(), &link).unwrap();
        let scope = WorkspaceScope::new(link);
        let real = std::fs::canonicalize(dir.path()).unwrap();
        let file = format!("{}/src/lib.rs", real.display());
        assert!(!scope.leaves_workspace(&[seg(&["cat", &file])], false));
        assert!(scope.leaves_workspace(&[seg(&["cat", "/etc/passwd"])], false));
    }
}
