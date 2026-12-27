//! The Agent handles plan actions in order because they affect the next provider call.
use miso_core::tool::{
    Tool, ToolContext, ToolDefinition, ToolEligibility, ToolError, ToolOutput, ToolScope,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum PlanAction {
    Enter {},
    Start { topic: String, markdown: String },
    Read {},
    Update { markdown: String },
    RequestApproval {},
}

impl PlanAction {
    pub fn parse(arguments: &str) -> Result<Self, ToolError> {
        serde_json::from_str(arguments).map_err(|error| {
            ToolError::failure(
                "invalid_arguments",
                format!("Invalid plan arguments: {error}"),
            )
        })
    }
}

pub(crate) struct PlanTool(ToolDefinition);

impl PlanTool {
    pub(crate) fn new() -> Self {
        Self(ToolDefinition {
            name: "plan".into(),
            description: concat!(
                "In Code, enter switches the next call to Plan Mode. In Plan, start creates a ",
                "new draft from topic and markdown, read returns its latest text and path, ",
                "update replaces the full markdown, and request_approval shows it for human ",
                "review. Markdown is limited to 1 MiB of UTF-8. If the draft is missing or ",
                "over the limit, use start to create another file."
            )
            .into(),
            eligibility: ToolEligibility::CodeAndPlan,
            scope: ToolScope::RootOnly,
            parameters: json!({
                "type":"object","additionalProperties":false,"required":["action"],
                "properties":{
                    "action":{"type":"string","enum":["enter","start","read","update","request_approval"]},
                    "topic":{"type":"string"},"markdown":{"type":"string"}
                }
            }),
        })
    }
}

#[async_trait::async_trait]
impl Tool for PlanTool {
    fn definition(&self) -> &ToolDefinition {
        &self.0
    }
    async fn execute(
        &self,
        _arguments: Value,
        _context: ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        Err(ToolError::failure(
            "not_executable",
            "The root Agent handles plan actions",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn plan_calls_require_exact_action_fields() {
        for input in [
            r#"{"action":"enter"}"#,
            r#"{"action":"start","topic":"x","markdown":"y"}"#,
            r#"{"action":"read"}"#,
            r#"{"action":"update","markdown":"y"}"#,
            r#"{"action":"request_approval"}"#,
        ] {
            assert!(PlanAction::parse(input).is_ok(), "{input}");
        }
        for input in [
            "{",
            r#"{"action":"start","topic":"x"}"#,
            r#"{"action":"update","markdown":42}"#,
            r#"{"action":"enter","markdown":"y"}"#,
            r#"{"action":"request_approval","decision":"yes"}"#,
            r#"{"action":"read","action":"enter"}"#,
            r#"{"action":"approve"}"#,
        ] {
            assert!(PlanAction::parse(input).is_err(), "{input}");
        }
    }

    #[test]
    fn plan_is_absent_even_when_a_child_explicitly_requests_it() {
        let mut registry = crate::ToolRegistry::default();
        registry
            .register(std::sync::Arc::new(PlanTool::new()))
            .unwrap();
        for mode in ["code", "plan"] {
            let args = json!({"action":"enter"});
            assert!(registry.lookup("plan", &args, mode).is_ok());
            let child = registry.for_child(mode, Some(&["plan".into()]));
            assert!(child.lookup("plan", &args, mode).is_err());
        }
    }
}
