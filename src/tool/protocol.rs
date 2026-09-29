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

/// A tool's terminal outcome, replacing a `status: ToolStatus` field plus
/// three independently-optional `output`/`code`/`message` fields whose valid
/// combination depended on which status was present. Each real state now
/// carries only the data that is actually meaningful for it, so the
/// combination cannot drift out of sync with the status — there is no status
/// field to drift from. The on-disk shape (status + all four keys) is
/// preserved exactly via `RawToolResult` below.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "RawToolResult")]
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
        output: Option<ToolOutput>,
    },
    /// Cancelled after the tool's implementation had already started.
    Interrupted {
        output: Option<ToolOutput>,
    },
}

impl ToolResult {
    /// The status this result corresponds to, derived from the variant
    /// rather than stored redundantly alongside it.
    pub fn status(&self) -> ToolStatus {
        match self {
            Self::Completed { .. } => ToolStatus::Completed,
            Self::Failed { .. } => ToolStatus::Failed,
            Self::Denied { .. } => ToolStatus::Denied,
            Self::Cancelled { .. } => ToolStatus::Cancelled,
            Self::Interrupted { .. } => ToolStatus::Interrupted,
        }
    }

    /// The tool output this result carries, when it carries one. Every
    /// variant but `Failed`/`Denied` can carry output.
    pub fn output(&self) -> Option<&ToolOutput> {
        match self {
            Self::Completed { output } => Some(output),
            Self::Cancelled { output } | Self::Interrupted { output } => output.as_ref(),
            Self::Failed { .. } | Self::Denied { .. } => None,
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

/// Mirrors `ToolResult`'s on-disk shape exactly: a `status` discriminant
/// plus the three fields that used to vary independently of it. Parsing
/// happens once, here, at the storage boundary — `TryFrom` rejects any
/// combination that doesn't match a known variant instead of leaving the
/// mismatch to be caught later by `Session::validate()`.
#[derive(Deserialize)]
struct RawToolResult {
    status: ToolStatus,
    output: Option<ToolOutput>,
    code: Option<String>,
    message: Option<String>,
}

impl TryFrom<RawToolResult> for ToolResult {
    type Error = String;

    fn try_from(raw: RawToolResult) -> Result<Self, Self::Error> {
        let RawToolResult {
            status,
            output,
            code,
            message,
        } = raw;
        match status {
            ToolStatus::Completed => match (output, code, message) {
                (Some(output), None, None) => Ok(Self::Completed { output }),
                _ => Err(
                    "tool result status is completed but its output/code/message fields don't \
                     match the completed shape (expects output set, code and message absent)"
                        .to_string(),
                ),
            },
            ToolStatus::Failed => match (output, code, message) {
                (None, Some(code), Some(message)) => Ok(Self::Failed { code, message }),
                _ => Err(
                    "tool result status is failed but its output/code/message fields don't \
                     match the failed shape (expects output absent, code and message set)"
                        .to_string(),
                ),
            },
            ToolStatus::Denied => match (output, code, message) {
                (None, None, Some(message)) => Ok(Self::Denied { message }),
                _ => Err(
                    "tool result status is denied but its output/code/message fields don't \
                     match the denied shape (expects output and code absent, message set)"
                        .to_string(),
                ),
            },
            ToolStatus::Cancelled => match (code, message) {
                (None, None) => Ok(Self::Cancelled { output }),
                _ => {
                    Err("tool result status is cancelled but carries a code or message".to_string())
                }
            },
            ToolStatus::Interrupted => match (code, message) {
                (None, None) => Ok(Self::Interrupted { output }),
                _ => Err(
                    "tool result status is interrupted but carries a code or message".to_string(),
                ),
            },
        }
    }
}

/// Borrowed serialization view of `ToolResult`: same field names and order as
/// `RawToolResult`, without cloning the output.
#[derive(Serialize)]
struct RawToolResultRef<'a> {
    status: ToolStatus,
    output: Option<&'a ToolOutput>,
    code: Option<&'a str>,
    message: Option<&'a str>,
}

impl Serialize for ToolResult {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let status = self.status();
        let raw = match self {
            Self::Completed { output } => RawToolResultRef {
                status,
                output: Some(output),
                code: None,
                message: None,
            },
            Self::Failed { code, message } => RawToolResultRef {
                status,
                output: None,
                code: Some(code),
                message: Some(message),
            },
            Self::Denied { message } => RawToolResultRef {
                status,
                output: None,
                code: None,
                message: Some(message),
            },
            Self::Cancelled { output } | Self::Interrupted { output } => RawToolResultRef {
                status,
                output: output.as_ref(),
                code: None,
                message: None,
            },
        };
        raw.serialize(serializer)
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

    /// Every legal (status, output, code, message) combination round-trips
    /// through the raw-mirror boundary with the exact on-disk shape the
    /// golden fixtures pin down: all four keys always present, `code`/
    /// `message` explicit `null` rather than omitted.
    #[test]
    fn wire_shape_always_carries_all_four_raw_fields() {
        let cases = [
            (
                ToolResult::Completed {
                    output: ToolOutput::from("done"),
                },
                json!({"status": "completed", "output": {"text": "done"}, "code": null, "message": null}),
            ),
            (
                ToolResult::Failed {
                    code: "test_failure".into(),
                    message: "exit status 1".into(),
                },
                json!({"status": "failed", "output": null, "code": "test_failure", "message": "exit status 1"}),
            ),
            (
                ToolResult::Denied {
                    message: "not authorized".into(),
                },
                json!({"status": "denied", "output": null, "code": null, "message": "not authorized"}),
            ),
            (
                ToolResult::Cancelled {
                    output: Some(ToolOutput::from("cancelled before start")),
                },
                json!({"status": "cancelled", "output": {"text": "cancelled before start"}, "code": null, "message": null}),
            ),
            (
                ToolResult::Cancelled { output: None },
                json!({"status": "cancelled", "output": null, "code": null, "message": null}),
            ),
            (
                ToolResult::Interrupted {
                    output: Some(ToolOutput::from("partial output")),
                },
                json!({"status": "interrupted", "output": {"text": "partial output"}, "code": null, "message": null}),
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

    /// A raw shape whose status doesn't match its output/code/message
    /// combination is rejected at the parse boundary instead of loading
    /// successfully and only failing later when `Session::validate()` (or
    /// an equivalent check) happens to run. This is the type-level
    /// replacement for the runtime "contradictory terminal result fields"
    /// check that `ToolItem::validate_result` used to perform.
    #[test]
    fn malformed_raw_shapes_are_rejected_at_the_parse_boundary() {
        let malformed = [
            // Completed must carry output and nothing else.
            json!({"status": "completed", "output": null, "code": null, "message": null}),
            json!({"status": "completed", "output": {"text": "ok"}, "code": "x", "message": null}),
            json!({"status": "completed", "output": {"text": "ok"}, "code": null, "message": "x"}),
            // Failed must carry both code and message, never output.
            json!({"status": "failed", "output": null, "code": null, "message": "oops"}),
            json!({"status": "failed", "output": null, "code": "e", "message": null}),
            json!({"status": "failed", "output": {"text": "ok"}, "code": "e", "message": "oops"}),
            // Denied must carry only message.
            json!({"status": "denied", "output": null, "code": "e", "message": "no"}),
            json!({"status": "denied", "output": {"text": "ok"}, "code": null, "message": "no"}),
            json!({"status": "denied", "output": null, "code": null, "message": null}),
            // Cancelled/Interrupted must not carry code or message.
            json!({"status": "cancelled", "output": null, "code": "e", "message": null}),
            json!({"status": "cancelled", "output": null, "code": null, "message": "no"}),
            json!({"status": "interrupted", "output": null, "code": "e", "message": null}),
            json!({"status": "interrupted", "output": null, "code": null, "message": "no"}),
        ];
        for raw in malformed {
            let error = serde_json::from_value::<ToolResult>(raw.clone())
                .expect_err(&format!("expected {raw} to be rejected"));
            assert!(
                error.to_string().contains("shape") || error.to_string().contains("carries"),
                "unexpected error for {raw}: {error}"
            );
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
