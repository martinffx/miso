//! The shell values a Session records. Parsing arguments and running commands stay above.

use crate::tool::{ToolError, ToolOutput};
use serde::{Deserialize, Serialize};
use serde_json::json;

/// The longest Justification, in characters.
pub const JUSTIFICATION_MAX_CHARS: usize = 500;

/// Why a Shell Call must run outside the Sandbox: one line (each run of control characters is
/// one space), trimmed, non-empty and at most [`JUSTIFICATION_MAX_CHARS`] characters. Deserializing parses it, so a stored one is valid.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct Justification(String);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JustificationError {
    Empty,
    TooLong,
}

impl std::fmt::Display for JustificationError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => formatter.write_str("unsandboxed must not be empty"),
            Self::TooLong => write!(
                formatter,
                "unsandboxed must be at most {JUSTIFICATION_MAX_CHARS} characters"
            ),
        }
    }
}

impl TryFrom<String> for Justification {
    type Error = JustificationError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        // One line, and nothing a terminal would act on: the user reads it on the approval.
        let parts: Vec<&str> = value
            .split(char::is_control)
            .filter(|part| !part.is_empty())
            .collect();
        let line = parts.join(" ");
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return Err(JustificationError::Empty);
        }
        if trimmed.chars().count() > JUSTIFICATION_MAX_CHARS {
            return Err(JustificationError::TooLong);
        }
        Ok(Self(trimmed.to_owned()))
    }
}

impl Justification {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellErrorCode {
    InvalidArguments,
    UnknownTool,
    ShellUnavailable,
    SpawnFailed,
    IoFailed,
}

impl std::fmt::Display for ShellErrorCode {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let code = match self {
            Self::InvalidArguments => "invalid_arguments",
            Self::UnknownTool => "unknown_tool",
            Self::ShellUnavailable => "shell_unavailable",
            Self::SpawnFailed => "spawn_failed",
            Self::IoFailed => "io_failed",
        };
        formatter.write_str(code)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ShellResult {
    Completed {
        stdout: String,
        stderr: String,
        exit_code: Option<i32>,
        signal: Option<i32>,
        timed_out: bool,
        stdout_truncated: bool,
        stderr_truncated: bool,
    },
    Error {
        code: ShellErrorCode,
        message: String,
    },
    Interrupted {
        stdout: String,
        stderr: String,
    },
}

impl ShellResult {
    pub fn completed(
        stdout: impl Into<String>,
        stderr: impl Into<String>,
        exit_code: Option<i32>,
        signal: Option<i32>,
        timed_out: bool,
        stdout_truncated: bool,
        stderr_truncated: bool,
    ) -> Self {
        Self::Completed {
            stdout: stdout.into(),
            stderr: stderr.into(),
            exit_code,
            signal,
            timed_out,
            stdout_truncated,
            stderr_truncated,
        }
    }

    pub fn error(code: ShellErrorCode, message: impl Into<String>) -> Self {
        Self::Error {
            code,
            message: message.into(),
        }
    }

    pub fn interrupted(stdout: impl Into<String>, stderr: impl Into<String>) -> Self {
        Self::Interrupted {
            stdout: stdout.into(),
            stderr: stderr.into(),
        }
    }

    /// The structured result a shell Tool Item stored in its output payload, if it has one.
    pub fn parse(result: &crate::tool::ToolResult) -> Option<Self> {
        result
            .output()
            .and_then(|output| output.data.as_ref())
            .and_then(|data| serde_json::from_value::<Self>((**data).clone()).ok())
    }

    /// The result as the model reads it: how it ended, then each non-empty stream.
    pub fn model_text(&self) -> String {
        let mut parts = Vec::new();
        match self {
            Self::Completed {
                stdout,
                stderr,
                exit_code,
                signal,
                timed_out,
                stdout_truncated,
                stderr_truncated,
            } => {
                if *timed_out {
                    parts.push("timed out".to_string());
                }
                if let Some(code) = exit_code {
                    parts.push(format!("exit code: {code}"));
                }
                if let Some(signal) = signal {
                    parts.push(format!("signal: {signal}"));
                }
                push_stream(&mut parts, "stdout", *stdout_truncated, stdout);
                push_stream(&mut parts, "stderr", *stderr_truncated, stderr);
            }
            Self::Interrupted { stdout, stderr } => {
                parts.push("interrupted".to_string());
                push_stream(&mut parts, "stdout", false, stdout);
                push_stream(&mut parts, "stderr", false, stderr);
            }
            Self::Error { code, message } => parts.push(format!("error [{code}]: {message}")),
        }
        parts.join("\n")
    }
}

fn push_stream(parts: &mut Vec<String>, name: &str, truncated: bool, text: &str) {
    if !text.is_empty() {
        let note = if truncated { " (truncated)" } else { "" };
        parts.push(format!("{name}{note}:\n{}", text.trim_end_matches('\n')));
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellOutputChunk {
    Stdout(String),
    Stderr(String),
}

pub fn shell_execution_result(result: ShellResult) -> Result<ToolOutput, ToolError> {
    let data = Some(Box::new(json!(result)));
    match result {
        ShellResult::Completed { .. } => Ok(ToolOutput {
            data,
            ..ToolOutput::default()
        }),
        ShellResult::Interrupted { .. } => Err(ToolError::interrupted(ToolOutput {
            data,
            ..ToolOutput::default()
        })),
        ShellResult::Error { code, message } => Err(ToolError::failure(code.to_string(), message)),
    }
}
