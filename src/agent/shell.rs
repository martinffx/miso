use crate::config::ToolLimits;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

#[cfg(test)]
pub const DEFAULT_TIMEOUT_MS: u64 = 120_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellOutputChunk {
    Stdout(String),
    Stderr(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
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
}

/// The only failure mode of `parse_shell_input[_with_limits]`: malformed or
/// out-of-range arguments. Earlier this borrowed the whole four-variant
/// `ShellResult` as its error type, even though a parser can only ever
/// produce `ShellResult::Error`; every caller either discarded the error or
/// had to `unreachable!()` the other three variants. `code` is always
/// `ShellErrorCode::InvalidArguments` today, but is kept as a field (rather
/// than hardcoded at each call site) so a future argument-parsing failure
/// mode has somewhere to report a different code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellParseError {
    pub code: ShellErrorCode,
    pub message: String,
}

impl ShellParseError {
    fn new(code: ShellErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

pub fn parse_shell_input(arguments: &str) -> Result<ShellInput, ShellParseError> {
    parse_shell_input_with_limits(arguments, &ToolLimits::default())
}

pub fn parse_shell_input_with_limits(
    arguments: &str,
    limits: &ToolLimits,
) -> Result<ShellInput, ShellParseError> {
    let raw: RawShellInput = serde_json::from_str(arguments).map_err(|_| {
        ShellParseError::new(
            ShellErrorCode::InvalidArguments,
            "arguments must be a JSON object",
        )
    })?;
    let command = normalize_command(&raw.command.ok_or_else(|| {
        ShellParseError::new(
            ShellErrorCode::InvalidArguments,
            "missing required field: command",
        )
    })?);
    if command.len() > limits.shell_command_bytes.get() {
        return Err(ShellParseError::new(
            ShellErrorCode::InvalidArguments,
            format!(
                "command must be at most {} bytes",
                limits.shell_command_bytes
            ),
        ));
    }

    let timeout_ms = raw
        .timeout_ms
        .unwrap_or(limits.shell_default_timeout_ms.get() as u64);
    if !(1..=limits.shell_max_timeout_ms.get() as u64).contains(&timeout_ms) {
        return Err(ShellParseError::new(
            ShellErrorCode::InvalidArguments,
            format!(
                "timeout_ms must be between 1 and {}",
                limits.shell_max_timeout_ms
            ),
        ));
    }

    Ok(ShellInput {
        command,
        timeout_ms,
    })
}

fn normalize_command(command: &str) -> String {
    command
        .chars()
        .filter(|ch| matches!(ch, '\t' | '\n') || !ch.is_control())
        .collect()
}

pub fn authority_path_display(path: &Path) -> String {
    if let Some(path) = path.to_str() {
        if path.starts_with("unix-bytes:") || path.starts_with("utf8-bytes:") {
            return format!("utf8-bytes:{}", encode_hex(path.as_bytes()));
        }
        return path.to_string();
    }

    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;

        format!("unix-bytes:{}", encode_hex(path.as_os_str().as_bytes()))
    }

    #[cfg(not(unix))]
    unreachable!("non-Unix paths are valid UTF-8")
}

/// Inverse of the `unix-bytes:` form of `authority_path_display`; `None` for any other text.
#[cfg(unix)]
pub fn decode_unix_bytes_path(text: &str) -> Option<std::path::PathBuf> {
    use std::os::unix::ffi::OsStringExt;

    let hex = text.strip_prefix("unix-bytes:")?.as_bytes();
    if hex.len() % 2 != 0 {
        return None;
    }
    let nibble = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    let bytes = hex
        .chunks(2)
        .map(|pair| Some(nibble(pair[0])? << 4 | nibble(pair[1])?))
        .collect::<Option<Vec<u8>>>()?;
    Some(std::ffi::OsString::from_vec(bytes).into())
}

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut encoded = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        encoded.push(HEX[(byte >> 4) as usize] as char);
        encoded.push(HEX[(byte & 0x0f) as usize] as char);
    }
    encoded
}

#[cfg(test)]
pub fn shell_tool_definition(resolved_shell: &str) -> Value {
    shell_tool_definition_with_limits(resolved_shell, &ToolLimits::default())
}

pub fn shell_tool_definition_with_limits(resolved_shell: &str, limits: &ToolLimits) -> Value {
    json!({
        "type": "function",
        "name": "shell",
        "description": format!(
            "Execute a non-interactive command with {resolved_shell} -c from the Workspace Root. Commands not covered by a permission rule require user approval."
        ),
        "parameters": {
            "type": "object",
            "properties": {
                "command": { "type": "string", "description": format!("At most {} UTF-8 bytes after control-character normalization.", limits.shell_command_bytes) },
                "timeout_ms": { "type": "integer", "minimum": 1, "maximum": limits.shell_max_timeout_ms, "default": limits.shell_default_timeout_ms }
            },
            "required": ["command"],
            "additionalProperties": false
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn authority_path_display_encodes_non_utf8_bytes_reversibly() {
        use std::os::unix::ffi::OsStrExt;

        let path = Path::new(std::ffi::OsStr::from_bytes(b"/tmp/shell-\xff"));

        assert_eq!(
            authority_path_display(path),
            "unix-bytes:2f746d702f7368656c6c2dff"
        );
    }

    #[test]
    fn authority_path_display_escapes_reserved_prefixes() {
        assert_eq!(
            authority_path_display(Path::new("unix-bytes:ff")),
            "utf8-bytes:756e69782d62797465733a6666"
        );
        assert_ne!(
            authority_path_display(Path::new("unix-bytes:ff")),
            "unix-bytes:ff"
        );
    }
}
