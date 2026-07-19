use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::PathBuf;

pub const DEFAULT_TIMEOUT_MS: u64 = 120_000;
const MAX_COMMAND_BYTES: usize = 4 * 1024;
const MAX_TIMEOUT_MS: u64 = 600_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellInput {
    pub command: String,
    pub timeout_ms: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawShellInput {
    command: Option<String>,
    timeout_ms: Option<u64>,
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
    Denied {
        message: String,
    },
    Error {
        code: String,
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

    pub fn denied(message: impl Into<String>) -> Self {
        Self::Denied {
            message: message.into(),
        }
    }

    pub fn error(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Error {
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn interrupted(stdout: impl Into<String>, stderr: impl Into<String>) -> Self {
        Self::Interrupted {
            stdout: stdout.into(),
            stderr: stderr.into(),
        }
    }
}

pub fn parse_shell_input(arguments: &str) -> Result<ShellInput, ShellResult> {
    let raw: RawShellInput = serde_json::from_str(arguments)
        .map_err(|_| ShellResult::error("invalid_arguments", "arguments must be a JSON object"))?;
    let command = raw.command.ok_or_else(|| {
        ShellResult::error("invalid_arguments", "missing required field: command")
    })?;
    if command.len() > MAX_COMMAND_BYTES {
        return Err(ShellResult::error(
            "invalid_arguments",
            "command must be at most 4096 bytes",
        ));
    }

    let timeout_ms = raw.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS);
    if !(1..=MAX_TIMEOUT_MS).contains(&timeout_ms) {
        return Err(ShellResult::error(
            "invalid_arguments",
            "timeout_ms must be between 1 and 600000",
        ));
    }

    Ok(ShellInput {
        command,
        timeout_ms,
    })
}

pub fn resolved_shell() -> PathBuf {
    std::env::var_os("SHELL")
        .filter(|shell| !shell.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/bin/sh"))
}

pub fn shell_tool_definition(resolved_shell: &str) -> Value {
    json!({
        "type": "function",
        "name": "shell",
        "description": format!(
            "Execute a non-interactive command with {resolved_shell} -c from the Workspace Root. Every command requires user approval."
        ),
        "parameters": {
            "type": "object",
            "properties": {
                "command": { "type": "string" },
                "timeout_ms": { "type": "integer", "minimum": 1, "maximum": MAX_TIMEOUT_MS }
            },
            "required": ["command"],
            "additionalProperties": false
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_input_requires_a_command_and_constrains_timeout() {
        assert_eq!(
            parse_shell_input("{}"),
            Err(ShellResult::error(
                "invalid_arguments",
                "missing required field: command"
            ))
        );
        assert_eq!(
            parse_shell_input(r#"{"command":"pwd","timeout_ms":0}"#),
            Err(ShellResult::error(
                "invalid_arguments",
                "timeout_ms must be between 1 and 600000"
            ))
        );
        assert_eq!(
            parse_shell_input(&format!(r#"{{"command":"{}"}}"#, "x".repeat(4097))),
            Err(ShellResult::error(
                "invalid_arguments",
                "command must be at most 4096 bytes"
            ))
        );
        assert_eq!(
            parse_shell_input(r#"{"command":"pwd"}"#),
            Ok(ShellInput {
                command: "pwd".to_string(),
                timeout_ms: 120_000,
            })
        );
    }

    #[test]
    fn shell_input_rejects_unknown_arguments() {
        assert_eq!(
            parse_shell_input(r#"{"command":"pwd","cwd":"/tmp"}"#),
            Err(ShellResult::error(
                "invalid_arguments",
                "arguments must be a JSON object"
            ))
        );
    }

    #[test]
    fn shell_result_envelopes_serialize_deterministically() {
        let completed = ShellResult::completed("out", "err", Some(1), None, false, false, true);
        assert_eq!(
            serde_json::to_string(&completed).unwrap(),
            r#"{"status":"completed","stdout":"out","stderr":"err","exit_code":1,"signal":null,"timed_out":false,"stdout_truncated":false,"stderr_truncated":true}"#
        );
        assert_eq!(
            serde_json::to_string(&ShellResult::denied("denied by user")).unwrap(),
            r#"{"status":"denied","message":"denied by user"}"#
        );
        assert_eq!(
            serde_json::to_string(&ShellResult::error("invalid_arguments", "bad input")).unwrap(),
            r#"{"status":"error","code":"invalid_arguments","message":"bad input"}"#
        );
        assert_eq!(
            serde_json::to_string(&ShellResult::interrupted("partial", "")).unwrap(),
            r#"{"status":"interrupted","stdout":"partial","stderr":""}"#
        );
    }

    #[test]
    fn tool_definition_names_the_resolved_shell_and_workspace_behavior() {
        let definition = shell_tool_definition("/bin/zsh");

        assert_eq!(definition["name"], "shell");
        assert!(
            definition["description"]
                .as_str()
                .unwrap()
                .contains("/bin/zsh")
        );
        assert!(
            definition["description"]
                .as_str()
                .unwrap()
                .contains("Workspace Root")
        );
        assert!(
            definition["parameters"]["properties"]["command"]
                .get("maxLength")
                .is_none()
        );
    }
}
