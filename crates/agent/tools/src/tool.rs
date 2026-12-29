mod catalog;
pub(crate) use miso_core::tool::{context, protocol};
mod diff;
mod edit;
mod read;
mod scheduler;
mod skill;
mod write;

use crate::tools::sandbox::hooks_read::FileProtection;
pub use catalog::{ToolRegistry, ToolRegistryError};
pub(crate) use edit::EditTool;
#[cfg(test)]
pub(crate) use miso_core::tool::ToolResult;
pub(crate) use miso_core::tool::context::ToolCancellation;
pub(crate) use miso_core::tool::{
    ApprovalRequest, ApprovalSubject, GateRequest, McpApproval, ShellApproval, Tool, ToolContext,
    ToolDefinition, ToolEligibility, ToolError, ToolOutput, ToolScope, ToolStatus,
};
pub(crate) use miso_core::tool::{ReadArguments, ToolFailure};
pub(crate) use miso_core::workspace::{ResolvedPath, WorkspaceResolver};
pub(crate) use read::ReadTool;
pub use scheduler::{Scheduler, SchedulerEvent, SharedAdmission, ToolInvocation};
pub use skill::SkillTool;
pub(crate) use write::WriteTool;

#[cfg(any(test, feature = "test-support"))]
pub use scheduler::SchedulerWork;

#[cfg(any(test, feature = "test-support"))]
pub fn file_tools(
    root: impl AsRef<std::path::Path>,
    limits: &miso_core::config::ToolLimits,
) -> Result<Vec<std::sync::Arc<dyn Tool>>, ToolError> {
    file_tools_with(root, limits, &[], FileProtection::none())
}

/// The file tools: `read` may also open files in `read_roots`, and `write` and `edit` refuse
/// `protected` besides the root's own Protected Paths.
pub(crate) fn file_tools_with(
    root: impl AsRef<std::path::Path>,
    limits: &miso_core::config::ToolLimits,
    read_roots: &[std::path::PathBuf],
    protected: FileProtection,
) -> Result<Vec<std::sync::Arc<dyn Tool>>, ToolError> {
    let root = root.as_ref();
    Ok(vec![
        std::sync::Arc::new(ReadTool::with_read_roots(root, limits, read_roots)?),
        std::sync::Arc::new(WriteTool::with_limits(root, limits)?.protecting(protected.clone())),
        std::sync::Arc::new(EditTool::new(root, limits)?.protecting(protected)),
    ])
}

#[cfg(test)]
mod builtin_tests {
    use super::*;
    use serde_json::json;
    use std::num::NonZeroUsize;

    #[tokio::test]
    async fn configured_read_limits_control_schema_defaults_and_source() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("file"), "one\ntwo\nthree").unwrap();
        let limits = miso_core::config::ToolLimits {
            read_lines: NonZeroUsize::new(1).unwrap(),
            read_source_bytes: NonZeroUsize::new(13).unwrap(),
            ..Default::default()
        };
        let mut registry = ToolRegistry::default();
        registry
            .register_all(file_tools(root.path(), &limits).unwrap())
            .unwrap();
        assert!(
            registry
                .lookup("read", &json!({"path":"file","limit":2}), "plan")
                .is_err()
        );
        let tool = registry
            .lookup("read", &json!({"path":"file"}), "plan")
            .unwrap();
        let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
        let task = tokio::spawn(async move { tool.execute(json!({"path":"file"}), context).await });
        let gate = runtime.requests.recv().await.unwrap();
        assert_eq!(gate.request.arguments["limit"], 1);
        gate.decision.send(Ok(())).unwrap();
        assert_eq!(
            task.await.unwrap().unwrap().text,
            "1: one\n... [truncated; use offset 2]"
        );
        std::fs::write(root.path().join("file"), "x".repeat(14)).unwrap();
        let tool = registry
            .lookup("read", &json!({"path":"file"}), "plan")
            .unwrap();
        let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
        let task = tokio::spawn(async move { tool.execute(json!({"path":"file"}), context).await });
        runtime
            .requests
            .recv()
            .await
            .unwrap()
            .decision
            .send(Ok(()))
            .unwrap();
        assert!(
            matches!(task.await.unwrap(), Err(ToolError::Failure { code, .. }) if code == "too_large")
        );
    }

    #[tokio::test]
    async fn configured_read_output_and_line_limits_preserve_utf8() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("file"), "éééé\nnext").unwrap();
        for budget in [1, 7, 40, 100] {
            let limits = miso_core::config::ToolLimits {
                read_output_bytes: NonZeroUsize::new(budget).unwrap(),
                read_line_chars: NonZeroUsize::new(2).unwrap(),
                ..Default::default()
            };
            let tool = file_tools(root.path(), &limits).unwrap().remove(0);
            let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
            let task =
                tokio::spawn(async move { tool.execute(json!({"path":"file"}), context).await });
            runtime
                .requests
                .recv()
                .await
                .unwrap()
                .decision
                .send(Ok(()))
                .unwrap();
            let text = task.await.unwrap().unwrap().text;
            assert!(text.len() <= budget, "{budget}: {text}");
            if budget == 100 {
                assert!(text.contains("1: éé... [line truncated]"));
            }
        }
    }

    #[tokio::test]
    async fn configured_write_limit_rejects_utf8_bytes_before_mutation() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("file"), "old").unwrap();
        let limits = miso_core::config::ToolLimits {
            write_content_bytes: NonZeroUsize::new(3).unwrap(),
            ..Default::default()
        };
        let tool = file_tools(root.path(), &limits).unwrap().remove(1);
        let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
        assert!(
            matches!(tokio::time::timeout(std::time::Duration::from_millis(100), tool.execute(json!({"path":"file", "content":"éé"}), context)).await.expect("oversize writes must reject before gate"),
            Err(ToolError::Failure { code, .. }) if code == "invalid_arguments")
        );
        assert!(runtime.requests.recv().await.is_none());
        assert_eq!(
            std::fs::read_to_string(root.path().join("file")).unwrap(),
            "old"
        );
    }

    #[tokio::test]
    async fn file_group_preserves_order_and_mutations_wait_for_permission() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("file"), "old").unwrap();
        let tools = file_tools(root.path(), &miso_core::config::ToolLimits::default()).unwrap();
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
        let tools = file_tools(root.path(), &miso_core::config::ToolLimits::default()).unwrap();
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
        let tools = file_tools(root.path(), &miso_core::config::ToolLimits::default()).unwrap();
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
            .register_all(
                file_tools(root.path(), &miso_core::config::ToolLimits::default()).unwrap(),
            )
            .unwrap();
        assert_eq!(
            registry
                .definitions()
                .map(|d| d.name.as_str())
                .collect::<Vec<_>>(),
            ["read", "write", "edit"]
        );
        registry
            .register_all(crate::tools::shell_tools(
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
            ["read", "shell"]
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
