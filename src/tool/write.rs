use crate::config::ToolLimits;
use crate::tool::{
    GateRequest, Tool, ToolContext, ToolDefinition, ToolEligibility, ToolError, ToolOutput,
    ToolScope, WorkspaceResolver,
};
use crate::tool::{ResolvedPath, ToolCancellation, ToolFailure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct WriteArguments {
    pub(crate) path: String,
    pub(crate) content: String,
}

impl WriteArguments {
    pub(crate) fn validate(&self, content_bytes: usize) -> Result<(), ToolFailure> {
        if self.path.trim().is_empty() || self.content.len() > content_bytes {
            Err(ToolFailure::InvalidArguments)
        } else {
            Ok(())
        }
    }
}

pub struct WriteTool {
    definition: ToolDefinition,
    resolver: WorkspaceResolver,
    content_bytes: usize,
}

impl WriteTool {
    pub fn with_limits(root: impl AsRef<Path>, limits: &ToolLimits) -> Result<Self, ToolError> {
        Ok(Self {
            definition: write_definition(limits),
            content_bytes: limits.write_content_bytes.get(),
            resolver: WorkspaceResolver::new(root)?,
        })
    }
}

pub(crate) fn write_definition(limits: &ToolLimits) -> ToolDefinition {
    ToolDefinition {
        name: "write".into(),
        description: "Create or replace a UTF-8 text file in the workspace.".into(),
        eligibility: ToolEligibility::NonPlanModes,
        scope: ToolScope::AllSessions,
        parameters: json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "path": { "type": "string", "minLength": 1 },
                "content": { "type": "string", "maxLength": limits.write_content_bytes, "description": format!("UTF-8 text, at most {} bytes.", limits.write_content_bytes) }
            },
            "required": ["path", "content"]
        }),
    }
}

#[async_trait::async_trait]
impl Tool for WriteTool {
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        arguments: Value,
        mut context: ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let arguments: WriteArguments = serde_json::from_value(arguments)
            .map_err(|_| ToolError::failure("invalid_arguments", "invalid write arguments"))?;
        arguments.validate(self.content_bytes)?;
        context.check_cancelled()?;
        let path = self.resolver.resolve_for_mutation(&arguments.path)?;
        let mut gate = GateRequest::new(json!(arguments));
        gate.exclusive_resource = Some(path.mutation_key().to_path_buf());
        context.permission(gate).await?;
        let cancellation = context.cancellation.clone();
        tokio::task::spawn_blocking(move || {
            write_file_with_cancellation(&arguments, &path, &cancellation).map(ToolOutput::from)
        })
        .await
        .map_err(|error| ToolError::failure("io", error.to_string()))?
        .map_err(ToolError::from)
    }
}

#[cfg(test)]
pub(crate) fn write_file(
    arguments: &WriteArguments,
    path: &ResolvedPath,
) -> Result<String, ToolFailure> {
    write_file_with_cancellation(arguments, path, &ToolCancellation::new())
}

pub(crate) fn write_file_with_cancellation(
    arguments: &WriteArguments,
    path: &ResolvedPath,
    cancellation: &ToolCancellation,
) -> Result<String, ToolFailure> {
    cancellation.check()?;
    let target = path.execution_path();
    let parent = target.parent().ok_or(ToolFailure::OutsideWorkspace)?;
    let existing_permissions = match fs::metadata(target) {
        Ok(metadata) if metadata.is_file() => Some(metadata.permissions()),
        Ok(_) => return Err(ToolFailure::NotAFile),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => return Err(ToolFailure::Io),
    };
    let created = existing_permissions.is_none();
    fs::create_dir_all(parent).map_err(|_| ToolFailure::Io)?;

    let mut temporary = tempfile::NamedTempFile::new_in(parent).map_err(|_| ToolFailure::Io)?;
    temporary
        .write_all(arguments.content.as_bytes())
        .and_then(|_| temporary.flush())
        .map_err(|_| ToolFailure::Io)?;
    if let Some(permissions) = existing_permissions {
        temporary
            .as_file()
            .set_permissions(permissions)
            .map_err(|_| ToolFailure::Io)?;
    }
    cancellation.begin_commit()?;
    temporary.persist(target).map_err(|_| ToolFailure::Io)?;

    let action = if created { "Created" } else { "Replaced" };
    Ok(format!(
        "{action} {} ({} bytes).",
        path.relative_path().display(),
        arguments.content.len()
    ))
}

#[cfg(test)]
mod tests {
    use super::WriteArguments;
    use super::{WriteTool, write_file, write_file_with_cancellation};
    use crate::config::ToolLimits;
    use crate::tool::{
        Tool, ToolCancellation, ToolContext, ToolError, ToolFailure, WorkspaceResolver,
    };
    use serde_json::json;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn creates_missing_parents_with_exact_content_and_reports_creation() {
        let workspace = tempdir().unwrap();
        let resolver = WorkspaceResolver::new(workspace.path()).unwrap();
        let arguments = WriteArguments {
            path: "generated/nested/file.txt".to_string(),
            content: "created\nexactly".to_string(),
        };

        let output = write_file(&arguments, &resolver.resolve(&arguments.path).unwrap()).unwrap();

        assert_eq!(output, "Created generated/nested/file.txt (15 bytes).");
        assert_eq!(
            fs::read_to_string(workspace.path().join("generated/nested/file.txt")).unwrap(),
            arguments.content
        );
    }

    #[cfg(unix)]
    #[test]
    fn replaces_existing_files_preserving_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let workspace = tempdir().unwrap();
        let path = workspace.path().join("existing.txt");
        fs::write(&path, "old").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        let resolver = WorkspaceResolver::new(workspace.path()).unwrap();
        let arguments = WriteArguments {
            path: "existing.txt".to_string(),
            content: "replacement".to_string(),
        };

        let output = write_file(&arguments, &resolver.resolve(&arguments.path).unwrap()).unwrap();

        assert_eq!(output, "Replaced existing.txt (11 bytes).");
        assert_eq!(fs::read_to_string(&path).unwrap(), "replacement");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o640
        );
    }

    #[cfg(unix)]
    #[test]
    fn replaces_an_in_workspace_symlink_target() {
        use std::os::unix::fs::symlink;

        let workspace = tempdir().unwrap();
        fs::write(workspace.path().join("target.txt"), "old").unwrap();
        symlink("target.txt", workspace.path().join("link.txt")).unwrap();
        let resolver = WorkspaceResolver::new(workspace.path()).unwrap();
        let arguments = WriteArguments {
            path: "link.txt".to_string(),
            content: "new".to_string(),
        };

        write_file(&arguments, &resolver.resolve(&arguments.path).unwrap()).unwrap();

        assert_eq!(
            fs::read_to_string(workspace.path().join("link.txt")).unwrap(),
            "new"
        );
        assert!(
            fs::symlink_metadata(workspace.path().join("link.txt"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    #[test]
    fn does_not_mutate_when_resolution_rejects_an_escaping_path() {
        let workspace = tempdir().unwrap();
        let resolver = WorkspaceResolver::new(workspace.path()).unwrap();
        let arguments = WriteArguments {
            path: "../outside.txt".to_string(),
            content: "blocked".to_string(),
        };

        assert_eq!(
            resolver.resolve(&arguments.path),
            Err(ToolFailure::OutsideWorkspace)
        );
        assert!(
            !workspace
                .path()
                .parent()
                .unwrap()
                .join("outside.txt")
                .exists()
        );
    }

    #[test]
    fn rejects_an_existing_directory_without_creating_parents() {
        let workspace = tempdir().unwrap();
        fs::create_dir(workspace.path().join("directory")).unwrap();
        let resolver = WorkspaceResolver::new(workspace.path()).unwrap();
        let arguments = WriteArguments {
            path: "directory".to_string(),
            content: "blocked".to_string(),
        };

        assert_eq!(
            write_file(&arguments, &resolver.resolve(&arguments.path).unwrap()),
            Err(ToolFailure::NotAFile)
        );
        assert!(workspace.path().join("directory").is_dir());
    }

    #[test]
    fn cancellation_before_commit_leaves_the_target_unchanged() {
        let workspace = tempdir().unwrap();
        let resolver = WorkspaceResolver::new(workspace.path()).unwrap();
        let arguments = WriteArguments {
            path: "cancelled.txt".to_string(),
            content: "blocked".to_string(),
        };
        let cancellation = ToolCancellation::new();
        cancellation.cancel();

        assert_eq!(
            write_file_with_cancellation(
                &arguments,
                &resolver.resolve(&arguments.path).unwrap(),
                &cancellation,
            ),
            Err(ToolFailure::Cancelled)
        );
        assert!(!workspace.path().join("cancelled.txt").exists());
    }

    async fn call(root: &std::path::Path, arguments: serde_json::Value) -> Result<(), ToolError> {
        let tool = WriteTool::with_limits(root, &ToolLimits::default()).unwrap();
        let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
        let task = tokio::spawn(async move { tool.execute(arguments, context).await });
        if let Some(gate) = runtime.requests.recv().await {
            gate.decision.send(Ok(())).unwrap();
        }
        task.await.unwrap().map(|_| ())
    }

    fn refused(error: ToolError) -> bool {
        matches!(&error, ToolError::Failure { code, message }
            if code == "protected_path" && message.contains("Protected Path") && message.contains("use the shell tool (set `unsandboxed` with a reason when a sandbox is active)"))
    }

    #[tokio::test]
    async fn a_write_under_a_protected_path_is_refused() {
        let workspace = tempdir().unwrap();
        fs::create_dir_all(workspace.path().join(".git/hooks")).unwrap();
        for path in [
            ".git/hooks/pre-commit",
            ".git/config",
            ".miso/agents/x.md",
            ".miso",
        ] {
            let error = call(workspace.path(), json!({"path": path, "content": "x"}))
                .await
                .unwrap_err();
            assert!(refused(error), "{path}");
        }
        assert!(!workspace.path().join(".git/hooks/pre-commit").exists());
        assert!(!workspace.path().join(".miso").exists());
    }

    #[tokio::test]
    async fn a_differently_cased_protected_name_is_refused_with_none_present() {
        let workspace = tempdir().unwrap();

        for path in [".MISO/agents/x.md", ".GIT/hooks/x", ".Miso"] {
            let error = call(workspace.path(), json!({"path": path, "content": "x"}))
                .await
                .unwrap_err();
            assert!(refused(error), "{path}");
        }
        assert_eq!(fs::read_dir(workspace.path()).unwrap().count(), 0);
    }

    #[tokio::test]
    async fn the_root_mcp_json_is_refused_missing_present_and_in_any_case() {
        let workspace = tempdir().unwrap();
        for path in [".mcp.json", ".MCP.JSON", "./.Mcp.json"] {
            let error = call(workspace.path(), json!({"path": path, "content": "x"}))
                .await
                .unwrap_err();
            assert!(refused(error), "{path}");
        }
        assert_eq!(fs::read_dir(workspace.path()).unwrap().count(), 0);

        fs::write(workspace.path().join(".mcp.json"), "old").unwrap();
        let error = call(
            workspace.path(),
            json!({"path": ".mcp.json", "content": "x"}),
        )
        .await
        .unwrap_err();
        assert!(refused(error));
        assert_eq!(
            fs::read_to_string(workspace.path().join(".mcp.json")).unwrap(),
            "old"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_root_mcp_json_is_refused_through_a_symlinked_directory() {
        let workspace = tempdir().unwrap();
        std::os::unix::fs::symlink(".", workspace.path().join("here")).unwrap();

        let error = call(
            workspace.path(),
            json!({"path": "here/.mcp.json", "content": "x"}),
        )
        .await
        .unwrap_err();

        assert!(refused(error));
        assert!(!workspace.path().join(".mcp.json").exists());
    }

    #[tokio::test]
    async fn a_nested_mcp_json_still_writes() {
        let workspace = tempdir().unwrap();

        for path in ["sub/.mcp.json", ".mcp.json.bak"] {
            call(workspace.path(), json!({"path": path, "content": "x"}))
                .await
                .unwrap();
            assert!(workspace.path().join(path).exists());
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_symlink_into_the_git_dir_is_refused() {
        let workspace = tempdir().unwrap();
        fs::create_dir_all(workspace.path().join(".git/hooks")).unwrap();
        std::os::unix::fs::symlink(".git", workspace.path().join("link")).unwrap();

        let error = call(
            workspace.path(),
            json!({"path": "link/hooks/x", "content": "x"}),
        )
        .await
        .unwrap_err();

        assert!(refused(error));
        assert!(!workspace.path().join(".git/hooks/x").exists());
    }

    #[tokio::test]
    async fn a_normal_file_next_to_a_protected_path_still_writes() {
        let workspace = tempdir().unwrap();
        fs::create_dir_all(workspace.path().join(".git")).unwrap();

        for path in ["src/a.rs", ".gitignore", ".github/ci.yml"] {
            call(workspace.path(), json!({"path": path, "content": "x"}))
                .await
                .unwrap();
            assert_eq!(
                fs::read_to_string(workspace.path().join(path)).unwrap(),
                "x"
            );
        }
    }
}
