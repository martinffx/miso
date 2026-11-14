use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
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

    /// Resolve the Project for an explicit directory.
    fn resolve_at(dir: &Path) -> Result<Self, ProjectError> {
        let dir = dir.canonicalize()?;
        match resolve_git_repo_root(&dir)? {
            Some(repo_root) => {
                let git_common_dir = PathBuf::from(git_output(
                    &dir,
                    &["rev-parse", "--path-format=absolute", "--git-common-dir"],
                )?)
                .canonicalize()?;
                let branch = git_output(&dir, &["rev-parse", "--abbrev-ref", "HEAD"])
                    .ok()
                    .and_then(|branch| (branch != "HEAD").then_some(branch));
                Self::from_git_paths(&repo_root, &git_common_dir, branch)
            }
            None => Self::from_cwd(&dir),
        }
    }

    /// The Project of an origin, resolved from its Workspace Root.
    pub fn from_origin(origin: &SessionOrigin) -> Result<Self, ProjectError> {
        Self::resolve_at(&origin.workspace_root)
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionOrigin {
    #[serde(with = "origin_path")]
    pub workspace_root: PathBuf,
    #[serde(with = "origin_path")]
    pub launch_directory: PathBuf,
}

/// A UTF-8 path is a plain string; any other path uses the reversible `unix-bytes:<hex>` form.
mod origin_path {
    use crate::agent::shell::authority_path_display;
    use serde::{Deserialize, Deserializer, Serializer};
    use std::path::{Path, PathBuf};

    pub fn serialize<S: Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&authority_path_display(path))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<PathBuf, D::Error> {
        let text = String::deserialize(deserializer)?;
        #[cfg(unix)]
        if let Some(path) = crate::agent::shell::decode_unix_bytes_path(&text) {
            return Ok(path);
        }
        Ok(PathBuf::from(text))
    }
}

impl SessionOrigin {
    /// The Workspace Root is the git worktree top-level of `dir`, or `dir` outside git.
    pub fn from_launch(dir: &Path) -> Result<Self, ProjectError> {
        let launch_directory = dir.canonicalize()?;
        let workspace_root =
            resolve_git_repo_root(&launch_directory)?.unwrap_or_else(|| launch_directory.clone());
        Ok(Self {
            workspace_root,
            launch_directory,
        })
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

pub fn resolve_git_repo_root(cwd: &Path) -> Result<Option<PathBuf>, ProjectError> {
    match git_output(cwd, &["rev-parse", "--show-toplevel"]) {
        Ok(path) => PathBuf::from(path)
            .canonicalize()
            .map(Some)
            .map_err(ProjectError::from),
        Err(ProjectError::Git(_)) | Err(ProjectError::Io(_)) if !has_git_ancestor(cwd) => Ok(None),
        Err(err) => Err(err),
    }
}

#[derive(Debug, Error)]
pub enum ProjectError {
    #[error("failed to resolve project path: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to resolve git project: {0}")]
    Git(String),
    #[error("workspace root does not exist: {}", .0.display())]
    MissingWorkspaceRoot(PathBuf),
}

fn git_output(cwd: &Path, args: &[&str]) -> Result<String, ProjectError> {
    let output = Command::new("git").args(args).current_dir(cwd).output()?;
    if !output.status.success() {
        return Err(ProjectError::Git(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ));
    }

    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn has_git_ancestor(path: &Path) -> bool {
    path.ancestors()
        .any(|ancestor| ancestor.join(".git").exists())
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
    let mut hasher = Sha256::new();
    hasher.update(path.to_string_lossy().as_bytes());
    let digest = hasher.finalize();
    format!("{:x}", digest)[..12].to_string()
}

/// Git fixtures pinned away from the developer's git config.
#[cfg(test)]
pub(crate) mod test_git {
    use std::path::Path;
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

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

        assert!(!has_git_ancestor(&plain));
        assert!(has_git_ancestor(&repo.join("nested")));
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
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let other = tmp.path().join("other");
        std::fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        git(
            &repo,
            &["worktree", "add", "-q", other.to_str().unwrap(), "-b", "wt"],
        );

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
}
