mod catalog;
pub mod context;
mod edit;
pub mod protocol;
mod read;
mod scheduler;
mod workspace;
mod write;

pub(crate) use catalog::{ToolArguments, ToolCatalog, ToolEffect, ToolFailure};
pub use catalog::{ToolRegistry, ToolRegistryError};
pub use context::{GateRequest, ToolApproval, ToolContext};
pub use edit::EditTool;
pub(crate) use edit::edit_file_with_cancellation;
pub use protocol::{
    Tool, ToolDefinition, ToolEligibility, ToolError, ToolOutput, ToolResult, ToolStatus,
};
pub use read::ReadTool;
pub(crate) use read::{ReadArguments, read_file_with_metadata};
pub(crate) use scheduler::{
    CompletionOutcome, Scheduler, SchedulerEvent, ToolCancellation, ToolInvocation,
};
pub(crate) use workspace::{ResolvedPath, WorkspaceResolver};
pub use write::WriteTool;
pub(crate) use write::write_file_with_cancellation;

#[cfg(test)]
pub(crate) use scheduler::SchedulerWork;

pub fn file_tools(
    root: impl AsRef<std::path::Path>,
    limits: &crate::config::ToolLimits,
) -> Result<Vec<std::sync::Arc<dyn Tool>>, ToolError> {
    let root = root.as_ref();
    Ok(vec![
        std::sync::Arc::new(ReadTool::new(root)?),
        std::sync::Arc::new(WriteTool::new(root)?),
        std::sync::Arc::new(EditTool::new(root, limits)?),
    ])
}

#[cfg(test)]
mod builtin_tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn file_group_preserves_order_and_mutations_wait_for_permission() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("file"), "old").unwrap();
        let tools = file_tools(root.path(), &crate::config::ToolLimits::default()).unwrap();
        assert_eq!(
            tools
                .iter()
                .map(|t| t.definition().name.as_str())
                .collect::<Vec<_>>(),
            ["read", "write", "edit"]
        );
        for (tool, args, expected) in [
            (
                tools[1].clone(),
                json!({"path":"file","content":"written"}),
                "written",
            ),
            (
                tools[2].clone(),
                json!({"path":"file","old_string":"written","new_string":"edited"}),
                "edited",
            ),
        ] {
            let before = std::fs::read_to_string(root.path().join("file")).unwrap();
            let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
            let task = tokio::spawn(async move { tool.execute(args, context).await });
            let gate = runtime.requests.recv().await.unwrap();
            assert_eq!(
                gate.request.exclusive_resource,
                Some(root.path().canonicalize().unwrap().join("file"))
            );
            assert_eq!(
                std::fs::read_to_string(root.path().join("file")).unwrap(),
                before
            );
            gate.decision.send(Ok(())).unwrap();
            task.await.unwrap().unwrap();
            assert_eq!(
                std::fs::read_to_string(root.path().join("file")).unwrap(),
                expected
            );
        }
    }

    #[tokio::test]
    async fn rejected_or_cancelled_mutations_leave_files_unchanged() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("file"), "old").unwrap();
        let tools = file_tools(root.path(), &crate::config::ToolLimits::default()).unwrap();
        for cancelled in [false, true] {
            for (tool, args) in [
                (tools[1].clone(), json!({"path":"file","content":"written"})),
                (
                    tools[2].clone(),
                    json!({"path":"file","old_string":"old","new_string":"edited"}),
                ),
            ] {
                let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
                let task = tokio::spawn(async move { tool.execute(args, context).await });
                let gate = runtime.requests.recv().await.unwrap();
                if cancelled {
                    runtime.cancellation.cancel();
                } else {
                    gate.decision.send(Err(ToolError::denied("no"))).unwrap();
                }
                assert!(task.await.unwrap().is_err());
                assert_eq!(
                    std::fs::read_to_string(root.path().join("file")).unwrap(),
                    "old"
                );
            }
        }
    }

    #[tokio::test]
    async fn invalid_mutation_arguments_fail_before_the_gate() {
        let root = tempfile::tempdir().unwrap();
        let tools = file_tools(root.path(), &crate::config::ToolLimits::default()).unwrap();
        for (tool, args) in [
            (tools[1].clone(), json!({"path":" ","content":"x"})),
            (
                tools[1].clone(),
                json!({"path":"file","content":"x".repeat(1024*1024+1)}),
            ),
            (
                tools[2].clone(),
                json!({"path":"file","old_string":"","new_string":"x"}),
            ),
            (
                tools[2].clone(),
                json!({"path":"file","old_string":"x","new_string":"x"}),
            ),
        ] {
            let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
            assert!(
                matches!(tool.execute(args, context).await, Err(ToolError::Failure { code, .. }) if code == "invalid_arguments")
            );
            assert!(runtime.requests.try_recv().is_err());
        }
    }

    #[test]
    fn builtin_groups_use_the_registry_and_register_independently() {
        let root = tempfile::tempdir().unwrap();
        let mut registry = ToolRegistry::default();
        registry
            .register_all(file_tools(root.path(), &crate::config::ToolLimits::default()).unwrap())
            .unwrap();
        assert_eq!(
            registry
                .definitions()
                .map(|d| d.name.as_str())
                .collect::<Vec<_>>(),
            ["read", "write", "edit"]
        );
        registry
            .register_all(crate::agent::tools::shell_tools(
                root.path().to_path_buf(),
                "/bin/sh".into(),
            ))
            .unwrap();
        assert_eq!(
            registry
                .definitions()
                .map(|d| d.name.as_str())
                .collect::<Vec<_>>(),
            ["read", "write", "edit", "shell"]
        );
        assert_eq!(
            registry
                .eligible_definitions("plan")
                .map(|d| d.name.as_str())
                .collect::<Vec<_>>(),
            ["read"]
        );
        assert!(
            registry
                .lookup(
                    "write",
                    &json!({"path":"file","content":"x","unknown":true}),
                    "code"
                )
                .is_err()
        );
        assert!(
            registry
                .lookup("edit", &json!({"path":"file","old_string":"x"}), "code")
                .is_err()
        );
    }
}
