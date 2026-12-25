use crate::hash::sha256_hex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use thiserror::Error;

mod context;
pub use context::{ProjectContext, UserPaths};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectKey(String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    key: ProjectKey,
    branch: Option<String>,
    repo_root: Option<PathBuf>,
}

impl ProjectKey {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Project {
    pub fn from_git_paths(
        repo_root: &Path,
        git_common_dir: &Path,
        branch: Option<String>,
    ) -> Result<Self, ProjectError> {
        let name_source = git_common_dir.parent().unwrap_or(repo_root);
        Ok(Self {
            key: ProjectKey(project_key(name_source, git_common_dir)),
            branch,
            repo_root: Some(repo_root.to_path_buf()),
        })
    }

    pub fn from_cwd(cwd: &Path) -> Result<Self, ProjectError> {
        Ok(Self {
            key: ProjectKey(project_key(cwd, cwd)),
            branch: None,
            repo_root: None,
        })
    }

    /// The Project of an origin, resolved from its Workspace Root.
    pub fn from_origin(origin: &SessionOrigin) -> Result<Self, ProjectError> {
        let dir = origin.workspace_root.canonicalize()?;
        match resolve_git_repo_root(&dir)? {
            Some(repo_root) => {
                let git_common_dir = PathBuf::from(git_output(
                    &repo_root,
                    &["rev-parse", "--path-format=absolute", "--git-common-dir"],
                )?)
                .canonicalize()?;
                let branch = git_output(&repo_root, &["rev-parse", "--abbrev-ref", "HEAD"])
                    .ok()
                    .and_then(|branch| (branch != "HEAD").then_some(branch));
                Self::from_git_paths(&repo_root, &git_common_dir, branch)
            }
            None => Self::from_cwd(&dir),
        }
    }

    pub fn key(&self) -> &ProjectKey {
        &self.key
    }

    pub fn branch(&self) -> Option<&str> {
        self.branch.as_deref()
    }

    pub fn repo_root(&self) -> Option<&Path> {
        self.repo_root.as_deref()
    }
}

/// Where a Session was launched: the canonical Workspace Root and Launch Directory.
///
/// Both paths are absolute and free of `.`/`..`, and the Launch Directory is inside the Workspace Root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "RawSessionOrigin")]
pub struct SessionOrigin {
    #[serde(with = "origin_path")]
    workspace_root: PathBuf,
    #[serde(with = "origin_path")]
    launch_directory: PathBuf,
}

#[derive(Deserialize)]
struct RawSessionOrigin {
    #[serde(with = "origin_path")]
    workspace_root: PathBuf,
    #[serde(with = "origin_path")]
    launch_directory: PathBuf,
}

impl TryFrom<RawSessionOrigin> for SessionOrigin {
    type Error = InvalidSessionOrigin;

    fn try_from(raw: RawSessionOrigin) -> Result<Self, Self::Error> {
        Self::new(raw.workspace_root, raw.launch_directory)
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum InvalidSessionOrigin {
    #[error("session origin path must be absolute with no `.` or `..` components: {}", .0.display())]
    BadPath(PathBuf),
    #[error(
        "launch directory {} is not inside workspace root {}",
        launch_directory.display(),
        workspace_root.display()
    )]
    LaunchOutsideRoot {
        workspace_root: PathBuf,
        launch_directory: PathBuf,
    },
}

fn is_clean_absolute(path: &Path) -> bool {
    path.is_absolute()
        && path
            .components()
            .all(|c| matches!(c, Component::RootDir | Component::Normal(_)))
}

/// A UTF-8 path is a plain string; any other path uses the reversible `unix-bytes:<hex>` form.
mod origin_path {
    use serde::{Deserialize, Deserializer, Serializer};
    use std::path::{Path, PathBuf};

    const PREFIX: &str = "unix-bytes:";

    pub fn serialize<S: Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
        if let Some(text) = path.to_str() {
            // Text that already looks like the encoded form is escaped so it reads back as itself.
            if text.starts_with(PREFIX) || text.starts_with("utf8-bytes:") {
                return serializer
                    .serialize_str(&format!("utf8-bytes:{}", encode_hex(text.as_bytes())));
            }
            return serializer.serialize_str(text);
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            serializer.serialize_str(&format!(
                "{PREFIX}{}",
                encode_hex(path.as_os_str().as_bytes())
            ))
        }
        #[cfg(not(unix))]
        unreachable!("non-Unix paths are valid UTF-8")
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<PathBuf, D::Error> {
        let text = String::deserialize(deserializer)?;
        #[cfg(unix)]
        if let Some(path) = decode_unix_bytes_path(&text) {
            return Ok(path);
        }
        Ok(PathBuf::from(text))
    }

    fn encode_hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// Inverse of the `unix-bytes:` form; `None` for any other text.
    #[cfg(unix)]
    fn decode_unix_bytes_path(text: &str) -> Option<PathBuf> {
        use std::os::unix::ffi::OsStringExt;

        let hex = text.strip_prefix(PREFIX)?.as_bytes();
        if hex.len() % 2 != 0 {
            return None;
        }
        let nibble = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
        let bytes = hex
            .chunks(2)
            .map(|pair| Some(nibble(pair[0])? << 4 | nibble(pair[1])?))
            .collect::<Option<Vec<u8>>>()?;
        Some(std::ffi::OsString::from_vec(bytes).into())
    }
}

impl SessionOrigin {
    pub fn new(
        workspace_root: PathBuf,
        launch_directory: PathBuf,
    ) -> Result<Self, InvalidSessionOrigin> {
        for path in [&workspace_root, &launch_directory] {
            if !is_clean_absolute(path) {
                return Err(InvalidSessionOrigin::BadPath(path.clone()));
            }
        }
        if !launch_directory.starts_with(&workspace_root) {
            return Err(InvalidSessionOrigin::LaunchOutsideRoot {
                workspace_root,
                launch_directory,
            });
        }
        Ok(Self {
            workspace_root,
            launch_directory,
        })
    }

    pub fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }

    pub fn launch_directory(&self) -> &Path {
        &self.launch_directory
    }

    pub fn with_launch_directory(
        self,
        launch_directory: PathBuf,
    ) -> Result<Self, InvalidSessionOrigin> {
        Self::new(self.workspace_root, launch_directory)
    }

    /// The Workspace Root is the git worktree top-level of `dir`, or `dir` outside git.
    pub fn from_launch(dir: &Path) -> Result<Self, ProjectError> {
        let launch_directory = dir.canonicalize()?;
        let workspace_root =
            resolve_git_repo_root(&launch_directory)?.unwrap_or_else(|| launch_directory.clone());
        Ok(Self::new(workspace_root, launch_directory)?)
    }
}

/// The environment variables captured from a Client for a Live Session; never stored.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ClientEnv(BTreeMap<OsString, OsString>);

/// Prints only the variable names: values may be secrets.
impl std::fmt::Debug for ClientEnv {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientEnv")
            .field("names", &self.0.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl ClientEnv {
    pub fn capture() -> Self {
        Self(std::env::vars_os().collect())
    }

    pub fn from_vars<K: Into<OsString>, V: Into<OsString>>(
        vars: impl IntoIterator<Item = (K, V)>,
    ) -> Self {
        Self(
            vars.into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
        )
    }

    pub fn iter(&self) -> impl Iterator<Item = (&OsString, &OsString)> {
        self.0.iter()
    }

    /// The variables as the wire carries them. A variable whose name or value is not UTF-8 is left
    /// out: JSON cannot carry it.
    pub fn utf8_vars(&self) -> BTreeMap<String, String> {
        self.iter()
            .filter_map(|(name, value)| {
                Some((name.to_str()?.to_owned(), value.to_str()?.to_owned()))
            })
            .collect()
    }

    pub fn get(&self, key: &str) -> Option<&OsString> {
        self.0.get(OsStr::new(key))
    }

    /// `SHELL` when set and non-empty, otherwise `/bin/sh`.
    pub fn shell(&self) -> PathBuf {
        self.get("SHELL")
            .filter(|shell| !shell.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/bin/sh"))
    }
}

/// The git worktree top-level around `cwd`, if any.
///
/// git runs from the nearest ancestor holding a `.git`, never from `cwd` itself: a sandboxed
/// command can plant a bare repository there whose `core.worktree` names another folder. The
/// answer counts only if it is a repo at or above that ancestor, which works on every git version.
pub fn resolve_git_repo_root(cwd: &Path) -> Result<Option<PathBuf>, ProjectError> {
    let cwd = cwd.canonicalize()?;
    let Some(nearest) = git_ancestor(&cwd) else {
        return Ok(None);
    };
    let top = git_output(nearest, &["rev-parse", "--show-toplevel"])?;
    let top = PathBuf::from(top).canonicalize()?;
    Ok((nearest.starts_with(&top) && has_git(&top)).then_some(top))
}

#[derive(Debug, Error)]
pub enum ProjectError {
    #[error("failed to resolve project path: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to resolve git project at {}: {message}", .dir.display())]
    Git { dir: PathBuf, message: String },
    #[error(
        "workspace root does not exist: {path}; recreate it (for example `git worktree add {path} <branch>`) to resume this Session, or start a new one",
        path = .0.display()
    )]
    MissingWorkspaceRoot(PathBuf),
    #[error(transparent)]
    InvalidOrigin(#[from] InvalidSessionOrigin),
}

fn git_output(cwd: &Path, args: &[&str]) -> Result<String, ProjectError> {
    let mut command = Command::new("git");
    command.args(args).current_dir(cwd);
    // A developer's `safe.bareRepository` would hide from the tests what a planted repo does.
    #[cfg(test)]
    command
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1");
    let output = command.output()?;
    if !output.status.success() {
        return Err(ProjectError::Git {
            dir: cwd.to_path_buf(),
            message: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        });
    }

    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Whether `dir` holds a repo's `.git`: a file, or a non-empty dir. An empty `.git` dir is not a
/// repo: the Linux sandbox leaves one behind as a read-only mount point in a root without git.
fn has_git(dir: &Path) -> bool {
    let git = dir.join(".git");
    git.is_file() || std::fs::read_dir(&git).is_ok_and(|mut entries| entries.next().is_some())
}

/// The nearest of `path` and its ancestors that holds a repo's `.git`.
fn git_ancestor(path: &Path) -> Option<&Path> {
    path.ancestors().find(|dir| has_git(dir))
}

fn project_key(name_source: &Path, identity_source: &Path) -> String {
    let name = sanitize_name(
        name_source
            .file_name()
            .and_then(|part| part.to_str())
            .unwrap_or("project"),
    );
    let hash = hex_hash(identity_source);
    format!("{name}-{hash}")
}

fn sanitize_name(name: &str) -> String {
    let mut sanitized = String::with_capacity(name.len());
    let mut last_was_dash = false;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            sanitized.push(ch.to_ascii_lowercase());
            last_was_dash = false;
        } else if !last_was_dash {
            sanitized.push('-');
            last_was_dash = true;
        }
    }
    sanitized = sanitized.trim_matches('-').to_string();
    if sanitized.is_empty() {
        "project".to_string()
    } else {
        sanitized
    }
}

fn hex_hash(path: &Path) -> String {
    sha256_hex(path.to_string_lossy().as_bytes())[..12].to_string()
}

/// Git fixtures pinned away from the developer's git config.
#[cfg(test)]
pub(crate) mod test_git {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    pub(crate) fn git(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args([
                "-c",
                "commit.gpgsign=false",
                "-c",
                "init.defaultBranch=main",
            ])
            .args(args)
            .current_dir(dir)
            .status()
            .expect("git runs");
        assert!(status.success(), "git {args:?} failed");
    }

    /// A temp git repo with one commit and a linked worktree, as canonical
    /// paths: `(tmp, main checkout "repo", linked worktree "other")`.
    pub(crate) fn repo_with_worktree() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let repo = base.join("repo");
        let other = base.join("other");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        std::fs::write(repo.join("marker.txt"), "marker").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "other",
                other.to_str().unwrap(),
            ],
        );
        (tmp, repo, other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn a_session_origin_inside_its_root_is_valid() {
        let origin = SessionOrigin::new("/work/repo".into(), "/work/repo/src".into()).unwrap();
        assert_eq!(origin.workspace_root(), Path::new("/work/repo"));
        assert_eq!(origin.launch_directory(), Path::new("/work/repo/src"));
    }

    #[test]
    fn a_session_origin_rejects_relative_paths() {
        let err = SessionOrigin::new("/work/repo".into(), "repo/src".into()).unwrap_err();
        assert_eq!(err, InvalidSessionOrigin::BadPath("repo/src".into()));
        assert!(err.to_string().contains("repo/src"));
    }

    #[test]
    fn a_session_origin_rejects_parent_components() {
        let err =
            SessionOrigin::new("/work/repo".into(), "/work/repo/../other".into()).unwrap_err();
        assert!(matches!(err, InvalidSessionOrigin::BadPath(_)));
    }

    #[test]
    fn a_session_origin_rejects_a_launch_directory_outside_the_root() {
        let err = SessionOrigin::new("/work/repo".into(), "/work/other".into()).unwrap_err();
        assert!(matches!(
            err,
            InvalidSessionOrigin::LaunchOutsideRoot { .. }
        ));
        assert!(err.to_string().contains("/work/other"));
    }

    #[test]
    fn a_utf8_session_origin_serializes_as_plain_strings() {
        let origin = SessionOrigin::new("/work/repo".into(), "/work/repo/src".into()).unwrap();
        assert_eq!(
            serde_json::to_value(&origin).unwrap(),
            serde_json::json!({"workspace_root": "/work/repo", "launch_directory": "/work/repo/src"})
        );
    }

    #[test]
    fn client_env_shell_is_shell_var_when_set() {
        let env = ClientEnv::from_vars([("SHELL", "/bin/zsh")]);
        assert_eq!(env.shell(), PathBuf::from("/bin/zsh"));
    }

    #[test]
    fn client_env_shell_falls_back_to_bin_sh() {
        assert_eq!(ClientEnv::default().shell(), PathBuf::from("/bin/sh"));
    }

    #[test]
    fn client_env_capture_contains_process_variables() {
        assert!(ClientEnv::capture().get("PATH").is_some());
    }

    #[test]
    fn git_backed_project_keys_are_deterministic_from_git_common_dir_input() {
        let first = Project::from_git_paths(
            Path::new("/tmp/worktree-a/miso-main"),
            Path::new("/tmp/repos/miso/.git"),
            Some("feat/session-storage".to_string()),
        )
        .unwrap();
        let second = Project::from_git_paths(
            Path::new("/tmp/worktree-b/miso-bugfix"),
            Path::new("/tmp/repos/miso/.git"),
            Some("feat/session-storage".to_string()),
        )
        .unwrap();

        assert_eq!(first.key(), second.key());
        assert!(first.key().as_str().starts_with("miso-"));
    }

    #[test]
    fn cwd_fallback_project_keys_are_deterministic_from_canonical_cwd_input() {
        let first = Project::from_cwd(Path::new("/tmp/projects/miso")).unwrap();
        let second = Project::from_cwd(Path::new("/tmp/projects/miso")).unwrap();

        assert_eq!(first.key(), second.key());
    }

    #[test]
    fn project_key_format_includes_readable_name_plus_hash() {
        let project = Project::from_git_paths(
            Path::new("/tmp/worktree/miso"),
            Path::new("/tmp/repos/miso/.git"),
            Some("main".to_string()),
        )
        .unwrap();

        assert!(project.key().as_str().starts_with("miso-"));
        assert!(!project.key().as_str().contains('/'));
    }

    #[test]
    fn branch_metadata_is_null_when_branch_resolution_fails() {
        let project = Project::from_git_paths(
            Path::new("/tmp/worktree/miso"),
            Path::new("/tmp/repos/miso/.git"),
            None,
        )
        .unwrap();

        assert_eq!(project.branch(), None);
    }

    #[test]
    fn fallback_to_cwd_depends_on_git_ancestry_not_stderr_text() {
        let dir = tempfile::tempdir().unwrap();
        let plain = dir.path().join("plain");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&plain).unwrap();
        std::fs::create_dir_all(repo.join("nested")).unwrap();
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::create_dir_all(plain.join(".git")).unwrap();

        assert_eq!(
            git_ancestor(&plain),
            None,
            "an empty .git dir is not a repo"
        );
        assert_eq!(git_ancestor(&repo.join("nested")), Some(repo.as_path()));
    }

    use super::test_git::git;

    fn init_repo(dir: &Path) {
        git(dir, &["init", "-q"]);
        git(dir, &["commit", "-q", "--allow-empty", "-m", "init"]);
    }

    #[test]
    fn client_env_debug_hides_values() {
        let env = ClientEnv::from_vars([("API_KEY", "s3cret")]);
        let debug = format!("{env:?}");
        assert!(debug.contains("API_KEY"));
        assert!(!debug.contains("s3cret"));
    }

    #[test]
    fn origin_in_nested_git_directory_has_repo_root_and_nested_launch_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let nested = repo.join("a/b");
        std::fs::create_dir_all(&nested).unwrap();
        init_repo(&repo);

        let origin = SessionOrigin::from_launch(&nested).unwrap();

        assert_eq!(origin.workspace_root, repo.canonicalize().unwrap());
        assert_eq!(origin.launch_directory, nested.canonicalize().unwrap());
    }

    #[test]
    fn two_worktrees_share_a_project_key_with_different_workspace_roots() {
        let (_tmp, repo, other) = test_git::repo_with_worktree();

        let a = SessionOrigin::from_launch(&repo).unwrap();
        let b = SessionOrigin::from_launch(&other).unwrap();

        assert_ne!(a.workspace_root, b.workspace_root);
        assert_eq!(
            Project::from_origin(&a).unwrap().key(),
            Project::from_origin(&b).unwrap().key()
        );
    }

    #[test]
    fn origin_outside_git_uses_the_launch_directory_as_workspace_root() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("plain");
        std::fs::create_dir_all(&dir).unwrap();

        let origin = SessionOrigin::from_launch(&dir).unwrap();

        let canonical = dir.canonicalize().unwrap();
        assert_eq!(origin.workspace_root, canonical);
        assert_eq!(origin.launch_directory, canonical);
        assert_eq!(Project::from_origin(&origin).unwrap().branch(), None);
    }

    #[test]
    fn origin_from_a_missing_directory_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();

        let err = SessionOrigin::from_launch(&tmp.path().join("gone")).unwrap_err();

        assert!(matches!(err, ProjectError::Io(_)));
    }

    #[test]
    fn session_origin_round_trips_through_serde() {
        let origin = SessionOrigin {
            workspace_root: PathBuf::from("/tmp/repo"),
            launch_directory: PathBuf::from("/tmp/repo/src"),
        };

        let json = serde_json::to_string(&origin).unwrap();

        assert_eq!(
            serde_json::from_str::<SessionOrigin>(&json).unwrap(),
            origin
        );
    }

    /// Where a planted bare repository names another folder as its work tree. Git 2.50 and 2.56
    /// follow only `Worktree`; other versions may follow the plain forms.
    #[derive(Debug, Clone, Copy)]
    enum Plant {
        NotBare,
        BareUnset,
        Worktree,
    }

    const PLANTS: [Plant; 3] = [Plant::NotBare, Plant::BareUnset, Plant::Worktree];

    /// What a sandboxed command can leave in `dir` without writing `.git`: an implicit bare
    /// repository whose `core.worktree` names another folder.
    fn plant_bare_repo(dir: &Path, plant: Plant, worktree: &Path) {
        std::fs::create_dir_all(dir.join("objects")).unwrap();
        std::fs::create_dir_all(dir.join("refs")).unwrap();
        std::fs::write(dir.join("HEAD"), "ref: refs/heads/planted\n").unwrap();
        let worktree = format!("\tworktree = \"{}\"\n", worktree.display());
        let config = match plant {
            Plant::NotBare => format!("[core]\n\tbare = false\n{worktree}"),
            Plant::BareUnset => format!("[core]\n{worktree}"),
            Plant::Worktree => {
                let own = format!("[core]\n\tbare = false\n{worktree}");
                std::fs::write(dir.join("config.worktree"), own).unwrap();
                "[core]\n\trepositoryformatversion = 1\n\tbare = false\n\
                 [extensions]\n\tworktreeConfig = true\n"
                    .to_string()
            }
        };
        std::fs::write(dir.join("config"), config).unwrap();
    }

    /// Launching in `launch` must give the Workspace Root `expected` and, when that is the launch
    /// directory, a Project with no repo.
    fn check_launch(launch: &Path, expected: &[(&Path, Option<&Path>)], case: &str) {
        let resolved = resolve_git_repo_root(launch);
        let origin = SessionOrigin::from_launch(launch);
        let origin = origin.unwrap_or_else(|error| panic!("{case}: {error} ({resolved:?})"));
        let root = origin.workspace_root();
        let repo_root = resolved.unwrap();
        assert!(
            expected.contains(&(root, repo_root.as_deref())),
            "{case}: root {root:?}, repo {repo_root:?}"
        );
        let project = Project::from_origin(&origin).unwrap();
        assert_eq!(project.repo_root(), repo_root.as_deref(), "{case}");
        if repo_root.is_none() {
            assert_eq!(project.branch(), None, "{case}");
        }
    }

    #[test]
    fn a_planted_bare_repo_does_not_move_the_workspace_root() {
        for plant in PLANTS {
            let tmp = tempfile::tempdir().unwrap();
            let base = tmp.path().canonicalize().unwrap();
            let ancestor = base.join("ancestor");
            let elsewhere = base.join("elsewhere");
            std::fs::create_dir_all(&elsewhere).unwrap();
            init_repo(&elsewhere);
            for (name, worktree) in [("ancestor", &ancestor), ("unrelated", &elsewhere)] {
                let planted = ancestor.join(name).join("planted");
                plant_bare_repo(&planted, plant, worktree);
                let sub = planted.join("sub");
                std::fs::create_dir_all(&sub).unwrap();
                for launch in [&planted, &sub] {
                    let case = format!("{name} {plant:?} {launch:?}");
                    check_launch(launch, &[(launch, None)], &case);
                }
            }
        }
    }

    #[test]
    fn a_bare_repo_planted_inside_a_repo_leaves_that_repo() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let repo = base.join("repo");
        let elsewhere = base.join("elsewhere");
        for dir in [&repo, &elsewhere] {
            std::fs::create_dir_all(dir).unwrap();
            init_repo(dir);
        }
        for plant in PLANTS {
            for (name, worktree) in [("above", &base), ("unrelated", &elsewhere), ("repo", &repo)] {
                let planted = repo.join(format!("{name}-{plant:?}"));
                plant_bare_repo(&planted, plant, worktree);
                let sub = planted.join("sub");
                std::fs::create_dir_all(&sub).unwrap();
                for launch in [&planted, &sub] {
                    let case = format!("{name} {plant:?} {launch:?}");
                    let expected = [(repo.as_path(), Some(repo.as_path()))];
                    check_launch(launch, &expected, &case);
                }
            }
        }
    }

    #[test]
    fn a_stored_root_that_is_a_planted_bare_repo_keeps_the_project_of_the_repo_around_it() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().canonicalize().unwrap().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let planted = repo.join("planted");
        plant_bare_repo(&planted, Plant::Worktree, &repo);
        let origin = SessionOrigin::new(planted.clone(), planted).unwrap();

        let project = Project::from_origin(&origin).unwrap();

        let around = Project::from_origin(&SessionOrigin::from_launch(&repo).unwrap());
        assert_eq!(project, around.unwrap());
    }

    #[test]
    fn a_repo_whose_git_is_a_file_is_the_workspace_root_from_inside_it() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let repo = base.join("repo");
        std::fs::create_dir_all(repo.join("a")).unwrap();
        let git_dir = base.join("git-dir");
        git(
            &repo,
            &[
                "init",
                "-q",
                "--separate-git-dir",
                git_dir.to_str().unwrap(),
            ],
        );

        let launch = repo.join("a");

        check_launch(&launch, &[(&repo, Some(&repo))], "separate git dir");
    }

    #[test]
    fn an_empty_git_dir_is_no_repo() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        std::fs::create_dir_all(dir.join(".git")).unwrap();

        check_launch(&dir, &[(&dir, None)], "empty .git");
    }
}
