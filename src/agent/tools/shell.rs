use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io;
use std::path::PathBuf;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};

pub const DEFAULT_TIMEOUT_MS: u64 = 120_000;
const MAX_COMMAND_BYTES: usize = 4 * 1024;
const MAX_TIMEOUT_MS: u64 = 600_000;
const MAX_OUTPUT_BYTES: usize = 4 * 1024;
const STREAM_RESERVE_BYTES: usize = MAX_OUTPUT_BYTES / 2;
const STREAM_CAPTURE_BYTES: usize = MAX_OUTPUT_BYTES;
const DRAIN_TIMEOUT: Duration = Duration::from_secs(2);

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
    let command = normalize_command(&raw.command.ok_or_else(|| {
        ShellResult::error("invalid_arguments", "missing required field: command")
    })?);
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

fn normalize_command(command: &str) -> String {
    command
        .chars()
        .filter(|ch| matches!(ch, '\t' | '\n') || !ch.is_control())
        .collect()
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

struct BoundedCapture {
    stdout: String,
    stderr: String,
    stdout_truncated: bool,
    stderr_truncated: bool,
}

#[derive(Default)]
struct StreamCapture {
    total_bytes: usize,
    head: Vec<u8>,
    tail: Vec<u8>,
}

struct ProcessGroupGuard {
    process_group: i32,
    armed: bool,
}

impl ProcessGroupGuard {
    fn new(process_group: i32) -> Self {
        Self {
            process_group,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for ProcessGroupGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }

        terminate_process_group(self.process_group, libc::SIGTERM);
        terminate_process_group(self.process_group, libc::SIGKILL);
    }
}

impl StreamCapture {
    fn append(&mut self, bytes: &[u8]) {
        self.total_bytes = self.total_bytes.saturating_add(bytes.len());
        let head_len = (STREAM_CAPTURE_BYTES - self.head.len()).min(bytes.len());
        self.head.extend_from_slice(&bytes[..head_len]);
        self.tail.extend_from_slice(bytes);
        if self.tail.len() > STREAM_CAPTURE_BYTES {
            self.tail.drain(..self.tail.len() - STREAM_CAPTURE_BYTES);
        }
    }
}

pub async fn execute_shell(
    input: &ShellInput,
    workspace_root: &std::path::Path,
    shell: &std::path::Path,
) -> ShellResult {
    execute_shell_with_cancellation(
        input,
        workspace_root,
        shell,
        tokio_util::sync::CancellationToken::new(),
    )
    .await
}

pub async fn execute_shell_with_cancellation(
    input: &ShellInput,
    workspace_root: &std::path::Path,
    shell: &std::path::Path,
    cancellation: tokio_util::sync::CancellationToken,
) -> ShellResult {
    let mut child = match spawn_shell(shell, workspace_root, &input.command) {
        Ok(child) => child,
        Err(err) => return spawn_error(err),
    };
    let Some(process_group) = child.id().and_then(|id| i32::try_from(id).ok()) else {
        return ShellResult::error("spawn_failed", "shell process did not provide an id");
    };
    let mut process_group_guard = ProcessGroupGuard::new(process_group);
    let Some(stdout) = child.stdout.take() else {
        return ShellResult::error("io_failed", "shell stdout was not captured");
    };
    let Some(stderr) = child.stderr.take() else {
        return ShellResult::error("io_failed", "shell stderr was not captured");
    };
    let stdout_task = tokio::spawn(read_stream(stdout));
    let stderr_task = tokio::spawn(read_stream(stderr));

    enum WaitOutcome {
        Exited(io::Result<std::process::ExitStatus>),
        TimedOut,
        Cancelled,
    }

    let outcome = {
        let wait = tokio::time::timeout(Duration::from_millis(input.timeout_ms), child.wait());
        tokio::pin!(wait);
        tokio::select! {
            result = &mut wait => match result {
                Ok(status) => WaitOutcome::Exited(status),
                Err(_) => WaitOutcome::TimedOut,
            },
            _ = cancellation.cancelled() => WaitOutcome::Cancelled,
        }
    };
    let timed_out = match outcome {
        WaitOutcome::Exited(Ok(status)) => {
            terminate_process_group_with_grace(process_group).await;
            process_group_guard.disarm();
            let (stdout, stderr) = match join_streams(stdout_task, stderr_task).await {
                Ok(streams) => streams,
                Err(result) => return result,
            };
            return completed_result(status, stdout, stderr, false);
        }
        WaitOutcome::Exited(Err(err)) => {
            terminate_process_group_with_grace(process_group).await;
            process_group_guard.disarm();
            return ShellResult::error("io_failed", err.to_string());
        }
        WaitOutcome::TimedOut => true,
        WaitOutcome::Cancelled => {
            terminate_process_group_with_grace(process_group).await;
            let _ = wait_for_child(&mut child).await;
            process_group_guard.disarm();
            let (stdout, stderr) = match join_streams(stdout_task, stderr_task).await {
                Ok(streams) => streams,
                Err(result) => return result,
            };
            let capture = bounded_stream_capture(&stdout, &stderr);
            return ShellResult::interrupted(capture.stdout, capture.stderr);
        }
    };

    terminate_process_group_with_grace(process_group).await;
    let status = match wait_for_child(&mut child).await {
        Ok(status) => status,
        Err(result) => return result,
    };
    process_group_guard.disarm();
    let (stdout, stderr) = match join_streams(stdout_task, stderr_task).await {
        Ok(streams) => streams,
        Err(result) => return result,
    };
    completed_result(status, stdout, stderr, timed_out)
}

async fn terminate_process_group_with_grace(process_group: i32) {
    terminate_process_group(process_group, libc::SIGTERM);
    if process_group_exists(process_group) {
        tokio::time::sleep(DRAIN_TIMEOUT).await;
        terminate_process_group(process_group, libc::SIGKILL);
    }
}

async fn wait_for_child(child: &mut Child) -> Result<std::process::ExitStatus, ShellResult> {
    child
        .wait()
        .await
        .map_err(|err| ShellResult::error("io_failed", err.to_string()))
}

fn spawn_shell(
    shell: &std::path::Path,
    workspace_root: &std::path::Path,
    command: &str,
) -> io::Result<Child> {
    let mut process = Command::new(shell);
    process
        .arg("-c")
        .arg(command)
        .current_dir(workspace_root)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    #[cfg(unix)]
    {
        // Each call owns a process group so timeout cleanup also reaches descendants.
        unsafe {
            process.pre_exec(|| {
                if libc::setpgid(0, 0) == -1 {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(())
                }
            });
        }
    }
    process.spawn()
}

async fn read_stream<R: tokio::io::AsyncRead + Unpin>(mut stream: R) -> io::Result<StreamCapture> {
    let mut capture = StreamCapture::default();
    let mut buffer = [0; 8 * 1024];
    loop {
        let read = stream.read(&mut buffer).await?;
        if read == 0 {
            return Ok(capture);
        }
        capture.append(&buffer[..read]);
    }
}

async fn join_streams(
    mut stdout_task: tokio::task::JoinHandle<io::Result<StreamCapture>>,
    mut stderr_task: tokio::task::JoinHandle<io::Result<StreamCapture>>,
) -> Result<(StreamCapture, StreamCapture), ShellResult> {
    let stdout = match tokio::time::timeout(DRAIN_TIMEOUT, &mut stdout_task).await {
        Ok(result) => result,
        Err(_) => {
            stdout_task.abort();
            stderr_task.abort();
            return Err(ShellResult::error(
                "io_failed",
                "shell output did not finish draining",
            ));
        }
    };
    let stderr = match tokio::time::timeout(DRAIN_TIMEOUT, &mut stderr_task).await {
        Ok(result) => result,
        Err(_) => {
            stderr_task.abort();
            return Err(ShellResult::error(
                "io_failed",
                "shell output did not finish draining",
            ));
        }
    };
    let stdout = stdout
        .map_err(|err| ShellResult::error("io_failed", format!("stdout task failed: {err}")))?
        .map_err(|err| ShellResult::error("io_failed", format!("stdout read failed: {err}")))?;
    let stderr = stderr
        .map_err(|err| ShellResult::error("io_failed", format!("stderr task failed: {err}")))?
        .map_err(|err| ShellResult::error("io_failed", format!("stderr read failed: {err}")))?;
    Ok((stdout, stderr))
}

fn completed_result(
    status: std::process::ExitStatus,
    stdout: StreamCapture,
    stderr: StreamCapture,
    timed_out: bool,
) -> ShellResult {
    #[cfg(unix)]
    use std::os::unix::process::ExitStatusExt;

    let capture = bounded_stream_capture(&stdout, &stderr);
    ShellResult::completed(
        capture.stdout,
        capture.stderr,
        if timed_out { None } else { status.code() },
        if timed_out { None } else { status.signal() },
        timed_out,
        capture.stdout_truncated,
        capture.stderr_truncated,
    )
}

fn bounded_stream_capture(stdout: &StreamCapture, stderr: &StreamCapture) -> BoundedCapture {
    let stdout_len = lossy_stream_len(stdout);
    let stderr_len = lossy_stream_len(stderr);
    let mut stdout_limit = stdout_len.min(STREAM_RESERVE_BYTES);
    let mut stderr_limit = stderr_len.min(STREAM_RESERVE_BYTES);
    let remaining = MAX_OUTPUT_BYTES - stdout_limit - stderr_limit;
    if stdout_len > stdout_limit {
        stdout_limit += remaining;
    } else if stderr_len > stderr_limit {
        stderr_limit += remaining;
    }
    let (stdout, stdout_truncated) = truncate_stream(stdout, stdout_limit);
    let (stderr, stderr_truncated) = truncate_stream(stderr, stderr_limit);
    BoundedCapture {
        stdout,
        stderr,
        stdout_truncated,
        stderr_truncated,
    }
}

fn lossy_stream_len(capture: &StreamCapture) -> usize {
    if capture.total_bytes > STREAM_CAPTURE_BYTES {
        MAX_OUTPUT_BYTES
    } else {
        String::from_utf8_lossy(&capture.head).len()
    }
}

fn truncate_stream(capture: &StreamCapture, limit: usize) -> (String, bool) {
    let complete = String::from_utf8_lossy(&capture.head).into_owned();
    if capture.total_bytes <= limit && complete.len() <= limit {
        return (complete, false);
    }

    for kept in (0..capture.total_bytes.min(limit)).rev() {
        let head = kept / 2;
        let tail = kept - head;
        let marker = format!(
            "\n... [{} bytes omitted] ...\n",
            capture.total_bytes.saturating_sub(kept)
        );
        let tail_bytes = &capture.tail[capture.tail.len() - tail..];
        let mut output = String::from_utf8_lossy(&capture.head[..head]).into_owned();
        output.push_str(&marker);
        output.push_str(&String::from_utf8_lossy(tail_bytes));
        if output.len() <= limit {
            return (output, true);
        }
    }

    unreachable!("the truncation marker fits within the stream budget")
}

fn spawn_error(error: io::Error) -> ShellResult {
    let code = if error.kind() == io::ErrorKind::NotFound {
        "shell_unavailable"
    } else {
        "spawn_failed"
    };
    ShellResult::error(code, error.to_string())
}

#[cfg(unix)]
fn terminate_process_group(process_group: i32, signal: i32) {
    unsafe {
        libc::kill(-process_group, signal);
    }
}

#[cfg(unix)]
fn process_group_exists(process_group: i32) -> bool {
    unsafe {
        libc::kill(-process_group, 0) == 0
            || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
}

#[cfg(not(unix))]
fn terminate_process_group(_process_group: i32, _signal: i32) {}

#[cfg(not(unix))]
fn process_group_exists(_process_group: i32) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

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
    fn shell_input_strips_disallowed_control_characters() {
        assert_eq!(
            parse_shell_input(r#"{"command":"printf\u0000 one\t\u000b\ntwo\u007f\u0085"}"#),
            Ok(ShellInput {
                command: "printf one\t\ntwo".to_string(),
                timeout_ms: DEFAULT_TIMEOUT_MS,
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

    #[tokio::test]
    async fn shell_execution_uses_workspace_root_and_keeps_streams_separate() {
        let workspace = tempfile::tempdir().unwrap();
        let workspace_root = workspace.path().canonicalize().unwrap();
        let result = execute_shell(
            &ShellInput {
                command: "pwd; printf out; printf err >&2".to_string(),
                timeout_ms: DEFAULT_TIMEOUT_MS,
            },
            workspace.path(),
            Path::new("/bin/sh"),
        )
        .await;

        assert_eq!(
            result,
            ShellResult::completed(
                format!("{}\nout", workspace_root.display()),
                "err",
                Some(0),
                None,
                false,
                false,
                false,
            )
        );
    }

    #[tokio::test]
    async fn shell_execution_preserves_non_zero_exit_as_completed_result() {
        let workspace = tempfile::tempdir().unwrap();
        let result = execute_shell(
            &ShellInput {
                command: "printf failure >&2; exit 7".to_string(),
                timeout_ms: DEFAULT_TIMEOUT_MS,
            },
            workspace.path(),
            Path::new("/bin/sh"),
        )
        .await;

        assert_eq!(
            result,
            ShellResult::completed("", "failure", Some(7), None, false, false, false)
        );
    }

    #[tokio::test]
    async fn shell_execution_reports_timeout() {
        let workspace = tempfile::tempdir().unwrap();
        let result = execute_shell(
            &ShellInput {
                command: "sleep 5".to_string(),
                timeout_ms: 1,
            },
            workspace.path(),
            Path::new("/bin/sh"),
        )
        .await;

        assert!(matches!(
            result,
            ShellResult::Completed {
                exit_code: None,
                signal: None,
                timed_out: true,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn shell_execution_timeout_hides_exit_status() {
        let workspace = tempfile::tempdir().unwrap();
        let result = execute_shell(
            &ShellInput {
                command: "trap 'exit 42' TERM; sleep 5".to_string(),
                timeout_ms: 1,
            },
            workspace.path(),
            Path::new("/bin/sh"),
        )
        .await;

        assert!(matches!(
            result,
            ShellResult::Completed {
                exit_code: None,
                signal: None,
                timed_out: true,
                ..
            }
        ));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shell_execution_kills_term_ignoring_descendant_after_normal_exit() {
        let workspace = tempfile::tempdir().unwrap();
        let pid_file = workspace.path().join("descendant.pid");
        let result = execute_shell(
            &ShellInput {
                command: format!(
                    "(trap '' TERM; while :; do sleep 30; done) </dev/null >/dev/null 2>&1 & printf '%s' \"$!\" > {}; exit 0",
                    pid_file.display()
                ),
                timeout_ms: DEFAULT_TIMEOUT_MS,
            },
            workspace.path(),
            Path::new("/bin/sh"),
        )
        .await;

        assert!(matches!(
            result,
            ShellResult::Completed {
                timed_out: false,
                ..
            }
        ));
        wait_for_process_exit(read_pid(&pid_file), 300).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shell_execution_kills_term_ignoring_descendant_after_timeout() {
        let workspace = tempfile::tempdir().unwrap();
        let pid_file = workspace.path().join("descendant.pid");
        let input = ShellInput {
            command: format!(
                "(trap '' TERM; while :; do sleep 30; done) </dev/null >/dev/null 2>&1 & printf '%s' \"$!\" > {}; sleep 30",
                pid_file.display()
            ),
            timeout_ms: 2_000,
        };
        let workspace_root = workspace.path().to_owned();
        let execution = tokio::spawn(async move {
            execute_shell(&input, &workspace_root, Path::new("/bin/sh")).await
        });

        wait_for_file(&pid_file).await;
        let result = execution.await.unwrap();

        assert!(matches!(
            result,
            ShellResult::Completed {
                timed_out: true,
                ..
            }
        ));
        wait_for_process_exit(read_pid(&pid_file), 300).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shell_execution_abort_kills_term_ignoring_descendant() {
        let workspace = tempfile::tempdir().unwrap();
        let pid_file = workspace.path().join("descendant.pid");
        let input = ShellInput {
            command: format!(
                "(trap '' TERM; while :; do sleep 30; done) </dev/null >/dev/null 2>&1 & printf '%s' \"$!\" > {}; sleep 30",
                pid_file.display()
            ),
            timeout_ms: DEFAULT_TIMEOUT_MS,
        };
        let workspace_root = workspace.path().to_owned();
        let execution = tokio::spawn(async move {
            execute_shell(&input, &workspace_root, Path::new("/bin/sh")).await
        });

        wait_for_file(&pid_file).await;
        execution.abort();
        let _ = execution.await;
        wait_for_process_exit(read_pid(&pid_file), 100).await;
    }

    #[tokio::test]
    async fn shell_execution_closes_stdin() {
        let workspace = tempfile::tempdir().unwrap();
        let result = execute_shell(
            &ShellInput {
                command: "cat".to_string(),
                timeout_ms: 100,
            },
            workspace.path(),
            Path::new("/bin/sh"),
        )
        .await;

        assert_eq!(
            result,
            ShellResult::completed("", "", Some(0), None, false, false, false)
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shell_execution_reports_a_structured_error_when_selected_shell_is_not_executable() {
        use std::os::unix::fs::PermissionsExt;

        let workspace = tempfile::tempdir().unwrap();
        let unavailable_shell = workspace.path().join("unavailable-shell");
        std::fs::write(&unavailable_shell, "not executable").unwrap();
        std::fs::set_permissions(&unavailable_shell, std::fs::Permissions::from_mode(0o600))
            .unwrap();

        let result = execute_shell(
            &ShellInput {
                command: "printf fallback".to_string(),
                timeout_ms: DEFAULT_TIMEOUT_MS,
            },
            workspace.path(),
            &unavailable_shell,
        )
        .await;

        assert_eq!(
            result,
            ShellResult::error("spawn_failed", "Permission denied (os error 13)")
        );
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn shell_execution_cancellation_kills_term_ignoring_descendant() {
        let workspace = tempfile::tempdir().unwrap();
        let pid_file = workspace.path().join("descendant.pid");
        let cancellation = tokio_util::sync::CancellationToken::new();
        let input = ShellInput {
            command: format!(
                "(trap '' TERM; while :; do sleep 30; done) </dev/null >/dev/null 2>&1 & printf '%s' \"$!\" > {}; sleep 30",
                pid_file.display()
            ),
            timeout_ms: DEFAULT_TIMEOUT_MS,
        };
        let workspace_root = workspace.path().to_owned();
        let execution = tokio::spawn({
            let cancellation = cancellation.clone();
            async move {
                execute_shell_with_cancellation(
                    &input,
                    &workspace_root,
                    Path::new("/bin/sh"),
                    cancellation,
                )
                .await
            }
        });

        wait_for_file(&pid_file).await;
        cancellation.cancel();

        assert!(matches!(
            execution.await.unwrap(),
            ShellResult::Interrupted { .. }
        ));
        wait_for_process_exit(read_pid(&pid_file), 300).await;
    }

    #[test]
    fn stream_capture_preserves_head_and_tail_within_shared_budget() {
        let mut stdout = StreamCapture::default();
        let mut stderr = StreamCapture::default();
        stdout.append(&[b'a'; 3_000]);
        stderr.append(&[b'b'; 3_000]);
        let capture = bounded_stream_capture(&stdout, &stderr);

        assert!(capture.stdout_truncated);
        assert!(capture.stderr_truncated);
        assert!(capture.stdout.starts_with('a'));
        assert!(capture.stdout.ends_with('a'));
        assert!(capture.stdout.contains("bytes omitted"));
        assert!(capture.stderr.starts_with('b'));
        assert!(capture.stderr.ends_with('b'));
        assert!(capture.stderr.contains("bytes omitted"));
    }

    #[test]
    fn stream_capture_handles_single_stream_just_over_its_budget() {
        let mut stdout = StreamCapture::default();
        stdout.append(&[b'a'; 5_000]);

        let capture = bounded_stream_capture(&stdout, &StreamCapture::default());

        assert!(capture.stdout_truncated);
        assert!(capture.stdout.starts_with('a'));
        assert!(capture.stdout.ends_with('a'));
        assert!(capture.stdout.contains("bytes omitted"));
        assert!(!capture.stderr_truncated);
    }

    #[test]
    fn stream_capture_bounds_lossy_utf8_after_conversion() {
        let mut stdout = StreamCapture::default();
        stdout.append(&[0xff; MAX_OUTPUT_BYTES / 2]);

        let capture = bounded_stream_capture(&stdout, &StreamCapture::default());

        assert!(capture.stdout_truncated);
        assert!(capture.stdout.len() <= MAX_OUTPUT_BYTES);
        assert!(capture.stdout.contains("bytes omitted"));
    }

    #[test]
    fn stream_capture_bounds_combined_lossy_utf8_after_conversion() {
        let mut stdout = StreamCapture::default();
        let mut stderr = StreamCapture::default();
        stdout.append(&[0xff; MAX_OUTPUT_BYTES]);
        stderr.append(&[0xff; STREAM_RESERVE_BYTES / 3 + 1]);

        let capture = bounded_stream_capture(&stdout, &stderr);

        assert!(capture.stdout_truncated);
        assert!(capture.stderr_truncated);
        assert!(capture.stdout.len() + capture.stderr.len() <= MAX_OUTPUT_BYTES);
    }

    #[cfg(unix)]
    fn read_pid(path: &Path) -> i32 {
        std::fs::read_to_string(path).unwrap().parse().unwrap()
    }

    #[cfg(unix)]
    fn process_exists(pid: i32) -> bool {
        unsafe {
            libc::kill(pid, 0) == 0
                || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
        }
    }

    #[cfg(unix)]
    async fn wait_for_file(path: &Path) {
        for _ in 0..100 {
            if path.exists() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("shell did not create {}", path.display());
    }

    #[cfg(unix)]
    async fn wait_for_process_exit(pid: i32, attempts: usize) {
        for _ in 0..attempts {
            if !process_exists(pid) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("process {pid} did not exit");
    }
}
