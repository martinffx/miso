use crate::agent::question::{
    MAX_DESCRIPTION_CHARS, MAX_ID_HEADER_CHARS, MAX_LABEL_CHARS, MAX_OPTIONS, MAX_QUESTION_CHARS,
    MAX_QUESTIONS,
};
use crate::tool::{
    Tool, ToolContext, ToolDefinition, ToolEligibility, ToolError, ToolOutput, ToolScope,
};
use serde_json::{Value, json};

/// The `question` tool as the model sees it. A question never runs: the agent records the
/// completed call as waiting in the session and the user's answer settles it, so this only
/// supplies the definition (schema, eligibility and scope) for the registry.
pub struct QuestionTool {
    definition: ToolDefinition,
}

impl QuestionTool {
    pub fn new() -> Self {
        Self {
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
        _arguments: Value,
        _context: ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        Err(ToolError::failure(
            "not_executable",
            "question calls wait for the user in the session and are never executed",
        ))
    }
}

impl Default for QuestionTool {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::ToolRegistry;
    use std::sync::Arc;

    #[test]
    fn question_schema_advertises_runtime_limits() {
        let tool = QuestionTool::new();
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

    #[test]
    fn the_question_tool_stays_registered_for_every_mode_and_for_the_root_only() {
        let mut registry = ToolRegistry::default();
        registry.register(Arc::new(QuestionTool::new())).unwrap();
        for mode in ["code", "plan", "custom"] {
            assert_eq!(registry.eligible_definitions(mode).count(), 1);
        }
        assert_eq!(QuestionTool::new().definition().scope, ToolScope::RootOnly);
    }

    #[tokio::test]
    async fn executing_a_question_is_refused() {
        let (context, _runtime) = ToolContext::channel(uuid::Uuid::new_v4());
        let result = QuestionTool::new().execute(json!({}), context).await;
        assert!(matches!(result, Err(ToolError::Failure { code, .. }) if code == "not_executable"));
    }
}
