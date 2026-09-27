use super::context::ToolContext;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// An implementation and its model-facing definition stay together in the registry.
#[async_trait]
pub trait Tool: Send + Sync {
    fn definition(&self) -> &ToolDefinition;

    async fn execute(
        &self,
        arguments: Value,
        context: ToolContext,
    ) -> Result<ToolOutput, ToolError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub parameters: Value,
    pub eligibility: ToolEligibility,
    pub scope: ToolScope,
}

impl ToolDefinition {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn description(&self) -> &str {
        &self.description
    }

    pub fn parameters(&self) -> &Value {
        &self.parameters
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolEligibility {
    AllModes,
    NonPlanModes,
}

impl ToolEligibility {
    pub fn allows(self, mode: &str) -> bool {
        self == Self::AllModes || mode != "plan"
    }
}

/// Whether a tool is eligible for a child Session's Tool Registry.
///
/// `RootOnly` tools (delegation and interactive-question tools) are excluded
/// from `for_child` regardless of the definition's name, so adding a future
/// root-only tool cannot accidentally reach children by default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToolScope {
    #[default]
    AllSessions,
    RootOnly,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolOutput {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Box<Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui: Option<Box<Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_sha256: Option<String>,
}

impl ToolOutput {
    pub fn model_content(&self) -> String {
        match &self.data {
            Some(data) if self.text.is_empty() => data.to_string(),
            Some(data) => format!("{}\n{data}", self.text),
            None => self.text.clone(),
        }
    }
}

impl From<String> for ToolOutput {
    fn from(text: String) -> Self {
        Self {
            text,
            ..Self::default()
        }
    }
}

impl From<&str> for ToolOutput {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ToolError {
    #[error("{code}: {message}")]
    Failure { code: String, message: String },
    #[error("{message}")]
    Denied { message: String },
    #[error("tool cancelled")]
    Cancelled { output: Option<ToolOutput> },
}

impl ToolError {
    pub fn failure(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Failure {
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn denied(message: impl Into<String>) -> Self {
        Self::Denied {
            message: message.into(),
        }
    }

    pub fn cancelled() -> Self {
        Self::Cancelled { output: None }
    }

    pub fn interrupted(output: ToolOutput) -> Self {
        Self::Cancelled {
            output: Some(output),
        }
    }
}

impl From<super::ToolFailure> for ToolError {
    fn from(failure: super::ToolFailure) -> Self {
        if failure == super::ToolFailure::Cancelled {
            Self::cancelled()
        } else {
            Self::failure(
                failure.code(),
                format!("file tool failed: {}", failure.code()),
            )
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    Completed,
    Failed,
    Denied,
    Cancelled,
    Interrupted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolResult {
    pub status: ToolStatus,
    pub output: Option<ToolOutput>,
    pub code: Option<String>,
    pub message: Option<String>,
}

impl ToolResult {
    pub fn model_content(&self) -> String {
        if let Some(output) = &self.output {
            return output.model_content();
        }
        match self.status {
            ToolStatus::Failed => format!(
                "Error [{}]: {}",
                self.code.as_deref().unwrap_or("tool_failed"),
                self.message.as_deref().unwrap_or("tool execution failed")
            ),
            ToolStatus::Denied => format!(
                "Denied: {}",
                self.message.as_deref().unwrap_or("tool execution denied")
            ),
            ToolStatus::Cancelled => "Tool execution cancelled.".into(),
            ToolStatus::Interrupted => "Tool execution interrupted.".into(),
            ToolStatus::Completed => String::new(),
        }
    }

    /// `started` records runtime admission, not entry into the tool's async method.
    pub fn from_execution(result: Result<ToolOutput, ToolError>, started: bool) -> Self {
        let (status, output, code, message) = match result {
            Ok(output) => (ToolStatus::Completed, Some(output), None, None),
            Err(ToolError::Failure { code, message }) => {
                (ToolStatus::Failed, None, Some(code), Some(message))
            }
            Err(ToolError::Denied { message }) => (ToolStatus::Denied, None, None, Some(message)),
            Err(ToolError::Cancelled { output }) => (
                if started {
                    ToolStatus::Interrupted
                } else {
                    ToolStatus::Cancelled
                },
                output,
                None,
                None,
            ),
        };
        Self {
            status,
            output,
            code,
            message,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn terminal_results_distinguish_all_outcomes_and_preserve_partial_output() {
        let cases = [
            (Ok(ToolOutput::from("done")), false, ToolStatus::Completed),
            (
                Err(ToolError::failure("remote_domain_error", "remote failure")),
                true,
                ToolStatus::Failed,
            ),
            (
                Err(ToolError::denied("declined")),
                false,
                ToolStatus::Denied,
            ),
            (Err(ToolError::cancelled()), false, ToolStatus::Cancelled),
            (
                Err(ToolError::interrupted(ToolOutput::from("partial"))),
                true,
                ToolStatus::Interrupted,
            ),
        ];
        for (result, started, expected) in cases {
            let terminal = ToolResult::from_execution(result, started);
            assert_eq!(terminal.status, expected);
            let encoded = serde_json::to_value(&terminal).unwrap();
            assert_eq!(
                serde_json::from_value::<ToolResult>(encoded).unwrap(),
                terminal
            );
            if expected == ToolStatus::Interrupted {
                assert_eq!(terminal.output.unwrap().text, "partial");
            }
        }
    }

    #[test]
    fn model_output_excludes_ui_and_source_hash_metadata() {
        let output = ToolOutput {
            text: "visible".into(),
            data: Some(Box::new(json!({"answer": 42}))),
            ui: Some(Box::new(json!({"title": "private presentation"}))),
            source_sha256: Some("source hash".into()),
        };
        let model = output.model_content();
        assert!(model.contains("visible"));
        assert!(model.contains("42"));
        assert!(!model.contains("private presentation"));
        assert!(!model.contains("source hash"));
    }
    #[test]
    fn structured_only_output_has_no_leading_separator() {
        let data = json!({"stdout":"output", "exit_code":0});
        let output = ToolOutput {
            data: Some(Box::new(data.clone())),
            ..ToolOutput::default()
        };
        assert_eq!(output.model_content(), data.to_string());
    }
}
