use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Command;
use thiserror::Error;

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

    pub fn resolve() -> Result<Self, ProjectError> {
        let cwd = std::env::current_dir()?.canonicalize()?;
        let repo_root = resolve_git_repo_root(&cwd);

        match repo_root {
            Ok(Some(repo_root)) => {
                let git_common_dir = PathBuf::from(git_output(
                    &cwd,
                    &["rev-parse", "--path-format=absolute", "--git-common-dir"],
                )?)
                .canonicalize()?;
                let branch = git_output(&cwd, &["rev-parse", "--abbrev-ref", "HEAD"])
                    .ok()
                    .and_then(|branch| (branch != "HEAD").then_some(branch));
                Self::from_git_paths(&repo_root, &git_common_dir, branch)
            }
            Ok(None) => Self::from_cwd(&cwd),
            Err(ProjectError::Git(_)) | Err(ProjectError::Io(_)) if !has_git_ancestor(&cwd) => {
                Self::from_cwd(&cwd)
            }
            Err(err) => Err(err),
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

    pub fn workspace_root<'a>(&'a self, canonical_launch_cwd: &'a Path) -> &'a Path {
        self.repo_root().unwrap_or(canonical_launch_cwd)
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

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

    #[test]
    fn git_project_workspace_root_is_the_worktree_root_not_the_launch_subdirectory() {
        let project = Project::from_git_paths(
            Path::new("/tmp/worktree/miso"),
            Path::new("/tmp/repos/miso/.git"),
            Some("main".to_string()),
        )
        .unwrap();

        assert_eq!(
            project.workspace_root(Path::new("/tmp/worktree/miso/src")),
            Path::new("/tmp/worktree/miso")
        );
    }
}
