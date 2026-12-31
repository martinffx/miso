use super::context::ToolContext;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// An implementation and its model-facing definition stay together in the registry.
// `async_trait` adds its own `#[must_use]` to the boxed future it returns, which newer
// clippy reports as a double `must_use`. The attribute is generated, not ours.
#[allow(clippy::double_must_use)]
#[async_trait]
pub trait Tool: Send + Sync {
    fn definition(&self) -> &ToolDefinition;

    /// What to count separately when this definition appears in a Prompt Projection.
    fn attribution(&self) -> ToolAttribution<'_> {
        ToolAttribution::Builtin
    }

    async fn execute(
        &self,
        arguments: Value,
        context: ToolContext,
    ) -> Result<ToolOutput, ToolError>;
}

/// Display labels and rendered sizes for the Agent. Kept out of the Provider's Tool Definition.
#[derive(Debug, PartialEq, Eq)]
pub enum ToolAttribution<'a> {
    Builtin,
    Mcp { server: &'a str, tool: String },
    Skills(&'a [SkillListing]),
    Agents(&'a [AgentListing]),
}

#[derive(Debug, PartialEq, Eq)]
pub struct SkillListing {
    pub name: String,
    pub source: crate::skills::SkillSource,
    pub bytes: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub struct AgentListing {
    pub name: String,
    pub bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub parameters: Value,
    pub eligibility: ToolEligibility,
    pub scope: ToolScope,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolEligibility {
    AllModes,
    NonPlanModes,
    CodeAndPlan,
}

impl ToolEligibility {
    pub fn allows(self, mode: &str) -> bool {
        use crate::prompt::{CODE_MODE_ID, PLAN_MODE_ID};
        match self {
            Self::AllModes => true,
            Self::NonPlanModes => mode != PLAN_MODE_ID,
            Self::CodeAndPlan => matches!(mode, CODE_MODE_ID | PLAN_MODE_ID),
        }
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

impl ToolStatus {
    /// Whether the call ran to its end, rather than being refused or stopped.
    pub fn ran_to_its_end(self) -> bool {
        matches!(self, Self::Completed | Self::Failed)
    }
}

/// A tool's terminal outcome, replacing a `status: ToolStatus` field plus
/// three independently-optional `output`/`code`/`message` fields whose valid
/// combination depended on which status was present. Each real state now
/// carries only the data that is actually meaningful for it, so the
/// combination cannot drift out of sync with the status — there is no status
/// field to drift from. Serialized internally tagged by `status`; unknown keys
/// (e.g. a `code` on a completed result) are rejected at parse.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum ToolResult {
    Completed {
        output: ToolOutput,
    },
    Failed {
        code: String,
        message: String,
    },
    Denied {
        message: String,
    },
    /// Cancelled before the tool's implementation started; may still carry
    /// output when the underlying `ToolError::Cancelled` was constructed
    /// with some (e.g. a tool that produced partial output before the
    /// runtime decided admission never happened).
    Cancelled {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<ToolOutput>,
    },
    /// Cancelled after the tool's implementation had already started.
    Interrupted {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output: Option<ToolOutput>,
    },
    /// Cut off by a stop of Miso while running, and not rerun. Kept apart from `Interrupted`
    /// because the model is told of it however its turn ends.
    InterruptedByRestart,
}

const INTERRUPTED_BY_RESTART: &str = "Interrupted by a restart of Miso. It may have partially run. \
    Check the current state before repeating it.";

impl ToolResult {
    /// The status this result corresponds to, derived from the variant
    /// rather than stored redundantly alongside it.
    pub fn status(&self) -> ToolStatus {
        match self {
            Self::Completed { .. } => ToolStatus::Completed,
            Self::Failed { .. } => ToolStatus::Failed,
            Self::Denied { .. } => ToolStatus::Denied,
            Self::Cancelled { .. } => ToolStatus::Cancelled,
            Self::Interrupted { .. } | Self::InterruptedByRestart => ToolStatus::Interrupted,
        }
    }

    /// The tool output this result carries, when it carries one. Only a completed, cancelled
    /// or interrupted result can.
    pub fn output(&self) -> Option<&ToolOutput> {
        match self {
            Self::Completed { output } => Some(output),
            Self::Cancelled { output } | Self::Interrupted { output } => output.as_ref(),
            Self::Failed { .. } | Self::Denied { .. } | Self::InterruptedByRestart => None,
        }
    }

    /// The machine-readable failure code, present only on `Failed`.
    pub fn code(&self) -> Option<&str> {
        match self {
            Self::Failed { code, .. } => Some(code),
            _ => None,
        }
    }

    /// The human-readable failure/denial message, present on `Failed` and
    /// `Denied`.
    pub fn message(&self) -> Option<&str> {
        match self {
            Self::Failed { message, .. } | Self::Denied { message } => Some(message),
            _ => None,
        }
    }

    pub fn model_content(&self) -> String {
        if let Some(output) = self.output() {
            return output.model_content();
        }
        match self {
            Self::Failed { code, message } => format!("Error [{code}]: {message}"),
            Self::Denied { message } => format!("Denied: {message}"),
            Self::Cancelled { .. } => "Tool execution cancelled.".into(),
            Self::Interrupted { .. } => "Tool execution interrupted.".into(),
            Self::InterruptedByRestart => INTERRUPTED_BY_RESTART.into(),
            Self::Completed { .. } => String::new(),
        }
    }

    /// `started` records runtime admission, not entry into the tool's async method.
    pub fn from_execution(result: Result<ToolOutput, ToolError>, started: bool) -> Self {
        match result {
            Ok(output) => Self::Completed { output },
            Err(ToolError::Failure { code, message }) => Self::Failed { code, message },
            Err(ToolError::Denied { message }) => Self::Denied { message },
            Err(ToolError::Cancelled { output }) => {
                if started {
                    Self::Interrupted { output }
                } else {
                    Self::Cancelled { output }
                }
            }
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
            assert_eq!(terminal.status(), expected);
            let encoded = serde_json::to_value(&terminal).unwrap();
            assert_eq!(
                serde_json::from_value::<ToolResult>(encoded).unwrap(),
                terminal
            );
            if expected == ToolStatus::Interrupted {
                assert_eq!(terminal.output().unwrap().text, "partial");
            }
        }
    }

    #[test]
    fn every_result_variant_round_trips_in_its_tagged_shape() {
        let cases = [
            (
                ToolResult::Completed {
                    output: ToolOutput::from("done"),
                },
                json!({"status": "completed", "output": {"text": "done"}}),
            ),
            (
                ToolResult::Failed {
                    code: "test_failure".into(),
                    message: "exit status 1".into(),
                },
                json!({"status": "failed", "code": "test_failure", "message": "exit status 1"}),
            ),
            (
                ToolResult::Denied {
                    message: "not authorized".into(),
                },
                json!({"status": "denied", "message": "not authorized"}),
            ),
            (
                ToolResult::Cancelled {
                    output: Some(ToolOutput::from("cancelled before start")),
                },
                json!({"status": "cancelled", "output": {"text": "cancelled before start"}}),
            ),
            (
                ToolResult::Cancelled { output: None },
                json!({"status": "cancelled"}),
            ),
            (
                ToolResult::Interrupted {
                    output: Some(ToolOutput::from("partial output")),
                },
                json!({"status": "interrupted", "output": {"text": "partial output"}}),
            ),
            (
                ToolResult::Interrupted { output: None },
                json!({"status": "interrupted"}),
            ),
            (
                ToolResult::InterruptedByRestart,
                json!({"status": "interrupted_by_restart"}),
            ),
        ];
        for (result, expected_json) in cases {
            let encoded = serde_json::to_value(&result).unwrap();
            assert_eq!(encoded, expected_json);
            assert_eq!(
                serde_json::from_value::<ToolResult>(encoded).unwrap(),
                result
            );
        }
    }

    /// The tagged enum carries only the keys its variant needs, so a result
    /// mixing keys from different outcomes is rejected at parse.
    #[test]
    fn results_with_keys_foreign_to_their_status_are_rejected() {
        let malformed = [
            json!({"status": "completed", "output": {"text": "ok"}, "code": "x"}),
            json!({"status": "failed", "code": "e", "message": "oops", "output": {"text": "ok"}}),
            json!({"status": "denied", "message": "no", "code": "e"}),
            json!({"status": "cancelled", "message": "no"}),
            // Missing required keys.
            json!({"status": "completed"}),
            json!({"status": "failed", "code": "e"}),
            json!({"status": "denied"}),
            json!({"status": "no-such-status"}),
        ];
        for raw in malformed {
            serde_json::from_value::<ToolResult>(raw.clone())
                .expect_err(&format!("expected {raw} to be rejected"));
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
