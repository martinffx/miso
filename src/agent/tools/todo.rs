use crate::agent::todo::{MAX_TODO_CONTENT_CHARS, MAX_TODOS, TodoUpdate};
use crate::tool::{
    GateRequest, Tool, ToolContext, ToolDefinition, ToolEligibility, ToolError, ToolOutput,
    ToolScope,
};
use serde_json::{Value, json};

pub struct TodoTool {
    definition: ToolDefinition,
}

impl Default for TodoTool {
    fn default() -> Self {
        Self {
            definition: ToolDefinition {
                name: "todo".into(),
                description: "Replace the entire Session checklist, or clear it with an empty todos array. Use for meaningful multi-step work and update progress promptly. Mark work done only when complete. Keep at most one item in_progress. Remove completed items when making room within the 20-item limit. Await each replacement before submitting another.".into(),
                parameters: json!({
                    "type": "object", "additionalProperties": false, "required": ["todos"],
                    "properties": {"todos": {
                        "type": "array", "maxItems": MAX_TODOS,
                        "items": {
                            "type": "object", "additionalProperties": false,
                            "required": ["content", "status"],
                            "properties": {
                                "content": {"type": "string", "minLength": 1, "maxLength": MAX_TODO_CONTENT_CHARS},
                                "status": {"type": "string", "enum": ["todo", "in_progress", "done"]}
                            }
                        }
                    }}
                }),
                eligibility: ToolEligibility::AllModes,
                scope: ToolScope::AllSessions,
            },
        }
    }
}

#[async_trait::async_trait]
impl Tool for TodoTool {
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        arguments: Value,
        mut context: ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let update = TodoUpdate::decode(arguments)
            .map_err(|message| ToolError::failure("invalid_arguments", message))?;
        let snapshot = json!(update);
        context
            .permission(GateRequest::new(snapshot.clone()))
            .await?;
        Ok(ToolOutput {
            text: if update.todos.is_empty() {
                "Checklist cleared.".into()
            } else {
                format!("Checklist updated: {} items.", update.todos.len())
            },
            data: Some(Box::new(snapshot)),
            ..ToolOutput::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::{Tool, ToolContext, ToolError, ToolRegistry};
    use serde_json::json;
    use std::sync::Arc;

    #[tokio::test]
    async fn todo_rejects_invalid_arguments_before_gate() {
        let mut registry = ToolRegistry::default();
        registry.register(Arc::new(TodoTool::default())).unwrap();
        for arguments in [
            json!({}),
            json!({"todos": [], "extra": true}),
            json!({"todos": null}),
            json!({"todos": [{}]}),
            json!({"todos": [{"content": "x"}]}),
            json!({"todos": [{"status": "todo"}]}),
            json!({"todos": [{"content": "x", "status": "pending"}]}),
            json!({"todos": [{"content": "x", "status": "todo", "id": 1}]}),
            json!({"todos": [{"content": " \t\n", "status": "todo"}]}),
            json!({"todos": [{"content": "界".repeat(1001), "status": "todo"}]}),
            json!({"todos": (0..21).map(|_| json!({"content": "x", "status": "done"})).collect::<Vec<_>>()}),
            json!({"todos": (0..2).map(|_| json!({"content": "x", "status": "in_progress"})).collect::<Vec<_>>()}),
        ] {
            let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
            let result = match registry.lookup("todo", &arguments, "code") {
                Ok(tool) => tool.execute(arguments, context).await,
                Err(error) => Err(error),
            };
            assert!(
                matches!(result, Err(ToolError::Failure { code, .. }) if code == "invalid_arguments")
            );
            assert!(runtime.requests.try_recv().is_err());
        }
    }

    #[tokio::test]
    async fn todo_all_modes_await_gate_without_approval_and_return_exact_snapshot() {
        let mut registry = ToolRegistry::default();
        registry.register(Arc::new(TodoTool::default())).unwrap();
        for mode in ["code", "plan", "custom"] {
            assert_eq!(registry.eligible_definitions(mode).count(), 1);
            for arguments in [
                json!({"todos": []}),
                json!({"todos": [{"content": "  Full\ntext  ", "status": "in_progress"}]}),
                json!({"todos": (0..20).map(|_| json!({"content": "界".repeat(1000), "status": "done"})).collect::<Vec<_>>()}),
            ] {
                let tool = registry.lookup("todo", &arguments, mode).unwrap();
                let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
                let expected = arguments.clone();
                let task = tokio::spawn(async move { tool.execute(arguments, context).await });
                let gate = runtime.requests.recv().await.unwrap();
                assert!(!task.is_finished());
                assert_eq!(gate.request.arguments, expected);
                assert!(gate.request.approval.is_none());
                assert!(gate.request.exclusive_resource.is_none());
                gate.decision.send(Ok(())).unwrap();
                let output = task.await.unwrap().unwrap();
                assert_eq!(*output.data.unwrap(), expected);
                assert!(!output.text.is_empty());
                assert!(output.text.len() < 100);
            }
        }
    }

    #[tokio::test]
    async fn todo_cancellation_before_gate_release_cannot_succeed() {
        let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
        let task = tokio::spawn(async move {
            TodoTool::default()
                .execute(json!({"todos": []}), context)
                .await
        });
        let _gate = runtime.requests.recv().await.unwrap();
        runtime.cancellation.cancel();
        assert_eq!(task.await.unwrap(), Err(ToolError::cancelled()));
    }
}
