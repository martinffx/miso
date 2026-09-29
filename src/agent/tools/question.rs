use crate::agent::question::{
    MAX_DESCRIPTION_CHARS, MAX_ID_HEADER_CHARS, MAX_LABEL_CHARS, MAX_OPTIONS, MAX_QUESTION_CHARS,
    MAX_QUESTIONS, QuestionClient, QuestionRequest,
};
use crate::tool::{
    GateRequest, Tool, ToolContext, ToolDefinition, ToolEligibility, ToolError, ToolOutput,
    ToolScope,
};
use serde_json::{Value, json};

pub struct QuestionTool {
    definition: ToolDefinition,
    client: QuestionClient,
}

impl QuestionTool {
    pub fn new(client: QuestionClient) -> Self {
        Self {
            client,
            definition: ToolDefinition {
                name: "question".into(),
                description: "Ask the user single-choice questions with optional notes. Supply at least one suggested option per question. The UI adds None of the above; do not supply that option. Await the answers before requesting actions that depend on them. Dismissal returns a declined result.".into(),
                eligibility: ToolEligibility::AllModes,
                scope: ToolScope::RootOnly,
                parameters: json!({
                    "type":"object", "additionalProperties":false, "required":["questions"],
                    "properties":{"questions":{"type":"array", "minItems":1, "maxItems":MAX_QUESTIONS, "items":{
                        "type":"object", "additionalProperties":false, "required":["id","question","options"],
                        "properties":{
                            "id":{"type":"string","minLength":1,"maxLength":MAX_ID_HEADER_CHARS}, "header":{"type":"string","maxLength":MAX_ID_HEADER_CHARS},
                            "question":{"type":"string","minLength":1,"maxLength":MAX_QUESTION_CHARS},
                            "options":{"type":"array", "minItems":1, "maxItems":MAX_OPTIONS, "items":{
                                "type":"object", "additionalProperties":false, "required":["label"],
                                "properties":{"label":{"type":"string","minLength":1,"maxLength":MAX_LABEL_CHARS}, "description":{"type":"string","maxLength":MAX_DESCRIPTION_CHARS}}
                            }}
                        }
                    }}}
                }),
            },
        }
    }
}

#[async_trait::async_trait]
impl Tool for QuestionTool {
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        arguments: Value,
        mut context: ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let request: QuestionRequest = serde_json::from_value(arguments.clone())
            .map_err(|error| ToolError::failure("invalid_arguments", error.to_string()))?;
        let request = request.validated()?;
        context.permission(GateRequest::new(arguments)).await?;
        let result = self.client.ask(request, &context).await?;
        Ok(ToolOutput {
            data: Some(Box::new(json!(result))),
            ..ToolOutput::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::question::{QuestionClient, QuestionResult};
    use crate::tool::{ToolRegistry, ToolResult, ToolStatus};
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::time::timeout;

    fn arguments() -> Value {
        json!({"questions":[{"id":"q", "question":"Choose?", "options":[{"label":"Yes"}]}]})
    }

    #[test]
    fn question_schema_advertises_runtime_limits() {
        let (client, _) = QuestionClient::channel();
        let tool = QuestionTool::new(client);
        let questions = &tool.definition.parameters["properties"]["questions"];
        assert_eq!(questions["maxItems"], MAX_QUESTIONS);
        let fields = &questions["items"]["properties"];
        for (field, max) in [
            ("id", MAX_ID_HEADER_CHARS),
            ("header", MAX_ID_HEADER_CHARS),
            ("question", MAX_QUESTION_CHARS),
        ] {
            assert_eq!(fields[field]["maxLength"], max);
        }
        assert_eq!(fields["options"]["maxItems"], MAX_OPTIONS);
        let option = &fields["options"]["items"]["properties"];
        assert_eq!(option["label"]["maxLength"], MAX_LABEL_CHARS);
        assert_eq!(option["description"]["maxLength"], MAX_DESCRIPTION_CHARS);
    }

    #[tokio::test]
    async fn question_all_modes_gate_and_structured_results() {
        for mode in ["code", "plan", "custom"] {
            let (client, mut requests) = QuestionClient::channel();
            let mut registry = ToolRegistry::default();
            registry
                .register(Arc::new(QuestionTool::new(client)))
                .unwrap();
            assert_eq!(registry.eligible_definitions(mode).count(), 1);
            for result in [QuestionResult::Declined {}, serde_json::from_value(json!({"outcome":"answered", "answers":{"q":{"kind":"option", "option_index":0, "label":"Yes"}}})).unwrap()] {
                let tool = registry.lookup("question", &arguments(), mode).unwrap();
                let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
                let id = context.item_id;
                let task = tokio::spawn(async move { tool.execute(arguments(), context).await });
                let gate = runtime.requests.recv().await.unwrap();
                assert!(gate.request.approval.is_none());
                assert!(requests.try_recv().is_err());
                gate.decision.send(Ok(())).unwrap();
                let request = timeout(Duration::from_secs(1), requests.recv()).await.unwrap().unwrap();
                assert_eq!(request.item_id, id);
                request.reply.send(Ok(result.clone())).unwrap();
                let output = task.await.unwrap().unwrap();
                assert!(output.text.is_empty());
                assert_eq!(*output.data.unwrap(), json!(result));
            }
        }
    }

    #[tokio::test]
    async fn question_invalid_input_never_reaches_gate() {
        let (client, _requests) = QuestionClient::channel();
        let tool = QuestionTool::new(client);
        for input in [
            json!({"questions":[]}),
            json!({"questions":[{"id":"q", "question":" ", "options":[{"label":"Yes"}]}]}),
            json!({"questions":42}),
        ] {
            let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
            assert!(
                matches!(tool.execute(input, context).await, Err(ToolError::Failure { code, .. }) if code == "invalid_arguments")
            );
            assert!(runtime.requests.try_recv().is_err());
        }
    }

    #[tokio::test]
    async fn question_cancellation_and_disconnection_release_waiters() {
        for cancel in [false, true] {
            let (client, mut requests) = QuestionClient::channel();
            let tool = QuestionTool::new(client);
            let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
            let task = tokio::spawn(async move { tool.execute(arguments(), context).await });
            runtime
                .requests
                .recv()
                .await
                .unwrap()
                .decision
                .send(Ok(()))
                .unwrap();
            let request = requests.recv().await.unwrap();
            if cancel {
                runtime.cancellation.cancel();
            } else {
                drop(request);
            }
            let result = timeout(Duration::from_secs(1), task)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                ToolResult::from_execution(result, true).status(),
                if cancel {
                    ToolStatus::Interrupted
                } else {
                    ToolStatus::Failed
                }
            );
        }
        let (client, requests) = QuestionClient::channel();
        drop(requests);
        let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
        let task = tokio::spawn(async move {
            QuestionTool::new(client)
                .execute(arguments(), context)
                .await
        });
        runtime
            .requests
            .recv()
            .await
            .unwrap()
            .decision
            .send(Ok(()))
            .unwrap();
        assert!(
            timeout(Duration::from_secs(1), task)
                .await
                .unwrap()
                .unwrap()
                .is_err()
        );
    }

    #[tokio::test]
    async fn question_cancellation_while_request_channel_is_full() {
        let (client, _requests) = QuestionClient::channel();
        let tool = Arc::new(QuestionTool::new(client));
        let mut tasks = Vec::new();
        let mut runtimes = Vec::new();
        // Capacity is one; at least one invocation must be waiting to send.
        for _ in 0..3 {
            let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
            let tool = tool.clone();
            tasks.push(tokio::spawn(async move {
                tool.execute(arguments(), context).await
            }));
            runtime
                .requests
                .recv()
                .await
                .unwrap()
                .decision
                .send(Ok(()))
                .unwrap();
            runtimes.push(runtime);
        }
        tokio::task::yield_now().await;
        for runtime in runtimes {
            runtime.cancellation.cancel();
        }
        for task in tasks {
            assert_eq!(
                timeout(Duration::from_secs(1), task)
                    .await
                    .unwrap()
                    .unwrap(),
                Err(ToolError::cancelled())
            );
        }
    }
}
