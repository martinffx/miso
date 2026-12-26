use crate::config::{DirectoryTrust, ToolLimits};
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
    /// Not part of the gate's arguments: the Justification travels on the approval request.
    #[serde(skip)]
    pub containment: Containment,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawShellInput {
    command: Option<String>,
    timeout_ms: Option<u64>,
    unsandboxed: Option<String>,
}

/// The longest Justification, in characters.
const JUSTIFICATION_MAX_CHARS: usize = 500;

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

/// The modes that sandbox calls: `Off` and a missing backend have no active Sandbox at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveMode {
    /// Sandboxed without a prompt.
    On,
    /// Gated by the rules, then sandboxed.
    Prompt,
}

/// Whether a Shell Call runs inside the Sandbox or the model asked to leave it (an
/// Unsandboxed Request).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Containment {
    #[default]
    Sandboxed,
    Unsandboxed(Justification),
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

    let containment = match raw.unsandboxed {
        None => Containment::Sandboxed,
        Some(reason) => {
            Containment::Unsandboxed(Justification::try_from(reason).map_err(|error| {
                ShellParseError::new(ShellErrorCode::InvalidArguments, error.to_string())
            })?)
        }
    };

    Ok(ShellInput {
        command,
        timeout_ms,
        containment,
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
    shell_tool_definition_with_limits(resolved_shell, &ToolLimits::default(), None)
}

/// What the model is told about the Sandbox, appended to the description only while one is active.
const SANDBOX_LIMITS: &str = " Commands run in a sandbox: they can write only in the workspace, temp dirs and user caches, plus the other checkouts of its git repository (the main checkout and linked worktrees), but not `.git`, the git common dir or `.miso/` (read-only) in any of them, nor the git hooks folder; they have no network except localhost; pathname Unix sockets are blocked, while local socketpair IPC works; credential files and credential env vars are hidden. Git writes (commit, add, checkout, stash, fetch) need `unsandboxed`. If a command fails because of the sandbox, retry it with `unsandboxed` set to a short reason; the user is always asked.";

/// What the model is told in an untrusted folder, where the Sandbox is read-only.
const UNTRUSTED_LIMITS: &str = " Commands run in a read-only sandbox: this folder is untrusted: nothing is writable except a private temp dir (`$TMPDIR`, emptied after each call); set `unsandboxed` with a reason for any other write. They have no network; pathname Unix sockets are blocked, while local socketpair IPC works; credential files and credential env vars are hidden. If a command fails because of the sandbox, retry it with `unsandboxed` set to a short reason; the user is always asked.";

/// `sandbox` is the mode and Directory Trust of the active Sandbox: `Some` advertises
/// `unsandboxed`, says when a call needs approval and states the Sandbox limits; `None` is what
/// the definition was before the Sandbox.
pub fn shell_tool_definition_with_limits(
    resolved_shell: &str,
    limits: &ToolLimits,
    sandbox: Option<(ActiveMode, DirectoryTrust)>,
) -> Value {
    let approval = match sandbox {
        Some((ActiveMode::On, _)) => "Sandboxed commands run without user approval.",
        Some((ActiveMode::Prompt, _)) => {
            "Commands not covered by a permission rule require user approval, then run sandboxed."
        }
        None => "Commands not covered by a permission rule require user approval.",
    };
    let mut description = format!(
        "Execute a non-interactive command with {resolved_shell} -c from the Workspace Root. {approval}"
    );
    let mut properties = json!({
        "command": { "type": "string", "description": format!("At most {} UTF-8 bytes after control-character normalization.", limits.shell_command_bytes) },
        "timeout_ms": { "type": "integer", "minimum": 1, "maximum": limits.shell_max_timeout_ms, "default": limits.shell_default_timeout_ms }
    });
    if let Some((_, trust)) = sandbox {
        description.push_str(match trust {
            DirectoryTrust::Trusted => SANDBOX_LIMITS,
            DirectoryTrust::Untrusted => UNTRUSTED_LIMITS,
        });
        properties["unsandboxed"] = json!({
            "type": "string",
            "description": format!("Why this command must run outside the sandbox: 1 to {JUSTIFICATION_MAX_CHARS} characters. The user is always asked to approve it.")
        });
    }
    json!({
        "type": "function",
        "name": "shell",
        "description": description,
        "parameters": {
            "type": "object",
            "properties": properties,
            "required": ["command"],
            "additionalProperties": false
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn completed(stdout: &str, stderr: &str, exit_code: Option<i32>) -> ShellResult {
        ShellResult::completed(stdout, stderr, exit_code, None, false, false, false)
    }

    #[test]
    fn model_text_of_a_success_names_the_exit_code_and_stdout_only() {
        assert_eq!(
            completed("a\nb\n", "", Some(0)).model_text(),
            "exit code: 0\nstdout:\na\nb"
        );
    }

    #[test]
    fn model_text_of_a_failure_shows_both_streams_and_the_exit_code() {
        assert_eq!(
            completed("out", "boom\n", Some(2)).model_text(),
            "exit code: 2\nstdout:\nout\nstderr:\nboom"
        );
    }

    #[test]
    fn model_text_marks_a_truncated_stream() {
        let result = ShellResult::completed("head", "", Some(0), None, false, true, false);
        assert_eq!(
            result.model_text(),
            "exit code: 0\nstdout (truncated):\nhead"
        );
    }

    #[test]
    fn model_text_of_a_timeout_or_signal_says_so() {
        let result = ShellResult::completed("", "", None, Some(9), true, false, false);
        assert_eq!(result.model_text(), "timed out\nsignal: 9");
    }

    #[test]
    fn model_text_of_an_interrupted_call_keeps_its_partial_output() {
        assert_eq!(
            ShellResult::interrupted("part", "").model_text(),
            "interrupted\nstdout:\npart"
        );
    }

    #[test]
    fn model_text_of_an_error_names_its_code() {
        assert_eq!(
            ShellResult::error(ShellErrorCode::SpawnFailed, "no shell").model_text(),
            "error [spawn_failed]: no shell"
        );
    }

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

    fn parse(arguments: serde_json::Value) -> Result<ShellInput, ShellParseError> {
        parse_shell_input(&arguments.to_string())
    }

    fn containment(reason: &str) -> Result<Containment, ShellParseError> {
        parse(json!({"command": "ls", "unsandboxed": reason})).map(|input| input.containment)
    }

    #[test]
    fn a_call_without_unsandboxed_is_sandboxed() {
        assert_eq!(
            parse(json!({"command": "ls"})).unwrap().containment,
            Containment::Sandboxed
        );
    }

    #[test]
    fn unsandboxed_carries_its_trimmed_justification() {
        let Containment::Unsandboxed(justification) = containment("  needs network \n").unwrap()
        else {
            panic!("expected an Unsandboxed Request");
        };
        assert_eq!(justification.as_str(), "needs network");
    }

    #[test]
    fn unsandboxed_rejects_an_empty_or_blank_reason() {
        for reason in ["", "   ", "\t\n"] {
            let error = containment(reason).unwrap_err();
            assert_eq!(error.code, ShellErrorCode::InvalidArguments);
            assert_eq!(error.message, "unsandboxed must not be empty", "{reason:?}");
        }
    }

    #[test]
    fn unsandboxed_counts_characters_not_bytes() {
        assert!(containment(&"é".repeat(500)).is_ok());
        assert!(containment(&format!("  {}  ", "x".repeat(500))).is_ok());
        let error = containment(&"é".repeat(501)).unwrap_err();
        assert_eq!(error.code, ShellErrorCode::InvalidArguments);
        assert_eq!(error.message, "unsandboxed must be at most 500 characters");
    }

    #[test]
    fn unsandboxed_must_be_a_string() {
        assert!(parse(json!({"command": "ls", "unsandboxed": true})).is_err());
    }

    #[test]
    fn a_justification_turns_each_run_of_control_characters_into_one_space() {
        let read = |raw: &str| Justification::try_from(raw.to_owned()).unwrap();
        assert_eq!(read("\x1b[2J reason").as_str(), "[2J reason");
        assert_eq!(read("a\r\nb").as_str(), "a b");
        assert_eq!(read("\n a\x07\x00\tb \n").as_str(), "a b");
        // A stored one reads back unchanged.
        let stored = read("a\r\nb");
        assert_eq!(read(stored.as_str()), stored);
        // The limit counts what is kept.
        assert!(Justification::try_from(format!("{}\r\n\n", "x".repeat(500))).is_ok());
        assert_eq!(
            Justification::try_from(format!("{}\r\nx", "x".repeat(499))),
            Err(JustificationError::TooLong)
        );
        assert_eq!(
            Justification::try_from("\x1b\t\n\r".to_owned()),
            Err(JustificationError::Empty)
        );
    }

    #[test]
    fn justification_serializes_as_a_plain_string_and_parses_on_deserialize() {
        let justification = Justification::try_from("needs network".to_owned()).unwrap();
        assert_eq!(json!(justification), json!("needs network"));
        assert_eq!(
            serde_json::from_value::<Justification>(json!(" needs network ")).unwrap(),
            justification
        );
        assert!(serde_json::from_value::<Justification>(json!("  ")).is_err());
    }

    #[test]
    fn the_definition_hides_the_sandbox_until_one_is_active() {
        let inactive = shell_tool_definition_with_limits("/bin/zsh", &ToolLimits::default(), None);
        assert!(inactive["parameters"]["properties"]["unsandboxed"].is_null());
        let description = inactive["description"].as_str().unwrap();
        assert!(!description.contains("sandbox"), "{description}");
        assert!(!description.contains("unsandboxed"), "{description}");
    }

    #[test]
    fn an_untrusted_definition_says_nothing_is_writable() {
        let untrusted = shell_tool_definition_with_limits(
            "/bin/zsh",
            &ToolLimits::default(),
            Some((ActiveMode::On, DirectoryTrust::Untrusted)),
        );
        assert_eq!(
            untrusted["parameters"]["properties"]["unsandboxed"]["type"],
            "string"
        );
        let description = untrusted["description"].as_str().unwrap();
        for needle in [
            "this folder is untrusted: nothing is writable except a private temp dir (`$TMPDIR`, emptied after each call); set `unsandboxed` with a reason for any other write",
            "They have no network;",
            "pathname Unix sockets are blocked, while local socketpair IPC works",
        ] {
            assert!(
                description.contains(needle),
                "missing {needle:?}: {description}"
            );
        }
        assert!(!description.contains("except localhost"), "{description}");
        assert!(
            !description.contains("write only in the workspace"),
            "{description}"
        );
    }

    #[test]
    fn the_definition_advertises_unsandboxed_and_the_limits_when_a_sandbox_is_active() {
        let active = shell_tool_definition_with_limits(
            "/bin/zsh",
            &ToolLimits::default(),
            Some((ActiveMode::On, DirectoryTrust::Trusted)),
        );
        assert_eq!(
            active["parameters"]["properties"]["unsandboxed"]["type"],
            "string"
        );
        assert_eq!(active["parameters"]["required"], json!(["command"]));
        let description = active["description"].as_str().unwrap();
        for needle in [
            "write only in the workspace, temp dirs and user caches",
            "not `.git`, the git common dir or `.miso/` (read-only)",
            "Git writes (commit, add, checkout, stash, fetch) need `unsandboxed`",
            "no network except localhost",
            "pathname Unix sockets are blocked, while local socketpair IPC works",
            "credential files and credential env vars are hidden",
            "retry it with `unsandboxed` set to a short reason",
            "the user is always asked",
        ] {
            assert!(
                description.contains(needle),
                "missing {needle:?}: {description}"
            );
        }
    }
}
