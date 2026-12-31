use crate::mcp::GroupGuard;
use crate::tool::context::ToolOrigin;
use crate::tool::{
    ApprovalRequest, ApprovalSubject, GateRequest, ShellApproval, Tool, ToolContext,
    ToolDefinition, ToolEligibility, ToolError, ToolOutput, ToolScope,
};
use crate::tools::sandbox::launch::ShellSandbox;
use crate::tools::sandbox::plan::Run;
#[cfg(test)]
use crate::tools::shell_input::DEFAULT_TIMEOUT_MS;
use crate::tools::shell_input::{
    Containment, ShellErrorCode, ShellInput, ShellOutputChunk, ShellParseError, ShellResult,
};
use crate::tools::shell_input::{
    authority_path_display, parse_shell_input_with_limits, shell_tool_definition_with_limits,
};
#[cfg(test)]
use crate::tools::shell_input::{parse_shell_input, shell_tool_definition};
use miso_core::config::ToolLimits;
use miso_core::shell_permissions::{DefaultRules, ShellPermissions, Verdict};
use process_wrap::tokio::{ChildWrapper, CommandWrap, KillOnDrop, ProcessSession};
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::Notify;

pub struct ShellTool {
    definition: ToolDefinition,
    workspace_root: PathBuf,
    shell: PathBuf,
    env: miso_core::project::ClientEnv,
    limits: ToolLimits,
    permissions: ShellPermissions,
    sandbox: Arc<ShellSandbox>,
}

impl ShellTool {
    /// A Shell Tool with no Sandbox: every call is gated by the rules and runs as before.
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_permissions(
        workspace_root: PathBuf,
        shell: PathBuf,
        env: miso_core::project::ClientEnv,
        limits: &ToolLimits,
        permissions: ShellPermissions,
    ) -> Self {
        Self::with_sandbox(
            workspace_root,
            shell,
            env,
            limits,
            permissions,
            Arc::new(ShellSandbox::Off),
        )
    }

    pub(crate) fn with_sandbox(
        workspace_root: PathBuf,
        shell: PathBuf,
        env: miso_core::project::ClientEnv,
        limits: &ToolLimits,
        permissions: ShellPermissions,
        sandbox: Arc<ShellSandbox>,
    ) -> Self {
        let definition = shell_tool_definition_with_limits(
            &authority_path_display(&shell),
            limits,
            sandbox.active_trust(),
        );
        Self {
            definition: ToolDefinition {
                name: "shell".into(),
                description: definition["description"].as_str().unwrap().into(),
                parameters: definition["parameters"].clone(),
                eligibility: ToolEligibility::AllModes,
                scope: ToolScope::AllSessions,
            },
            workspace_root,
            shell,
            env,
            limits: limits.clone(),
            // Told here, beside the Sandbox its calls run in. `/reload` can swap the Sandbox while
            // a call waits, so the loop's own reader, which rechecks that call, is never told.
            permissions: permissions.with_active_sandbox(sandbox.active_trust().is_some()),
            sandbox,
        }
    }

    /// What the model's `input` needs before it runs and where it runs. The permissions decide the
    /// first, whatever the Sandbox: a command that cannot be read fully, or that leaves the
    /// workspace, always prompts and offers no rules, and Default rules never clear an Unsandboxed
    /// Request. Under Yolo Mode such an unreadable or outside command is refused: it never prompts
    /// and never runs.
    fn plan_for_model(
        &self,
        input: &ShellInput,
    ) -> Result<(Option<ApprovalRequest>, Run), ToolError> {
        let defaults = match input.containment {
            Containment::Sandboxed => DefaultRules::Apply,
            Containment::Unsandboxed(_) => DefaultRules::Ignore,
        };
        let verdict = self.permissions.evaluate(&input.command, defaults);
        if let Verdict::Refused(reason) = &verdict {
            return Err(ToolError::failure("yolo_refused", reason.message()));
        }
        let run = self.sandbox.plan(&input.containment).map_err(
            |ShellParseError { code, message }| ToolError::failure(code.to_string(), message),
        )?;
        let approval = match verdict {
            Verdict::Prompt { offer } => Some(self.approval(input, offer)),
            Verdict::Permitted | Verdict::Refused(_) => None,
        };
        Ok((approval, run))
    }

    fn approval(
        &self,
        input: &ShellInput,
        offer: Vec<miso_core::shell_permissions::PermissionRule>,
    ) -> ApprovalRequest {
        let justification = match &input.containment {
            Containment::Sandboxed => None,
            Containment::Unsandboxed(reason) => Some(Box::new(reason.clone())),
        };
        let mut details = json!({
            "command": input.command,
            "timeout_ms": input.timeout_ms,
            "workspace_root": authority_path_display(&self.workspace_root),
            "shell": authority_path_display(&self.shell),
        });
        if let Some(justification) = &justification {
            details["justification"] = json!(justification.as_str());
        }
        ApprovalRequest {
            title: "Run shell command".into(),
            details,
            subject: ApprovalSubject::Shell(ShellApproval {
                command: input.command.clone(),
                offer,
                justification,
            }),
        }
    }
}

#[async_trait::async_trait]
impl Tool for ShellTool {
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        arguments: Value,
        mut context: ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let input = parse_shell_input_with_limits(&arguments.to_string(), &self.limits).map_err(
            |ShellParseError { code, message }| ToolError::failure(code.to_string(), message),
        )?;
        // The origin comes from how the Agent scheduled the call, never from its arguments.
        let (approval, run) = match context.origin() {
            // The user typed it, so it has their authority: no approval, rules or Sandbox
            // (ADR-0018).
            ToolOrigin::User => (None, Run::Unsandboxed),
            ToolOrigin::Model => self.plan_for_model(&input)?,
        };
        let mut gate = GateRequest::new(json!(input));
        gate.approval = approval;
        context.permission(gate).await?;
        let read_only = match run {
            Run::Sandboxed => {
                let read_only = tokio::select! {
                    why = self.sandbox.read_only_because() => why,
                    () = context.cancelled() => None,
                };
                context.check_cancelled()?;
                read_only
            }
            Run::Unsandboxed => None,
        };
        // `_scratch` outlives the child: it is dropped when `execute` returns.
        let (command, _scratch) =
            match run.command(&self.sandbox, &self.shell, &self.env, &input.command) {
                Ok(launched) => launched,
                Err(error) => return shell_execution_result(spawn_error(error)),
            };
        let notify = Arc::new(Notify::new());
        let (output, monitor) = shell_output_state_with_limits(Arc::clone(&notify), &self.limits);
        let run = execute_shell_with_cancellation_and_output(
            &input,
            &self.workspace_root,
            command,
            context.cancellation().token(),
            Some(output),
            &self.limits,
        );
        tokio::pin!(run);
        let mut result = loop {
            tokio::select! {
                result = &mut run => break result,
                _ = notify.notified() => if let Some(update) = monitor.take_update() {
                    context.report_progress_with_data(
                        String::new(),
                        Some(json!({"chunks": update.chunks, "lines": update.lines})),
                    );
                }
            }
        };
        if let (
            Some(why),
            ShellResult::Completed { stderr, .. } | ShellResult::Interrupted { stderr, .. },
        ) = (read_only, &mut result)
        {
            // Over the output limit by this one fixed text: cutting it, or the command's output
            // for it, would hide why the command failed.
            if !stderr.is_empty() && !stderr.ends_with('\n') {
                stderr.push('\n');
            }
            let _ = write!(stderr, "[{why}]");
        }
        shell_execution_result(result)
    }
}

pub(crate) use miso_core::shell::shell_execution_result;

mod output;
pub(crate) use output::ShellOutputSink;
use output::shell_output_state_with_limits;
#[cfg(test)]
use output::{append_live_output, chunk_line_count, chunk_text};

#[cfg(test)]
const MAX_OUTPUT_BYTES: usize = 4 * 1024;
#[cfg(test)]
const STREAM_RESERVE_BYTES: usize = MAX_OUTPUT_BYTES / 2;
#[cfg(test)]
const MAX_LIVE_OUTPUT_BYTES: usize = 2 * 1024;

struct BoundedCapture {
    stdout: String,
    stderr: String,
    stdout_truncated: bool,
    stderr_truncated: bool,
}

#[derive(Clone)]
struct StreamCapture {
    max_bytes: usize,
    total_bytes: usize,
    head: Vec<u8>,
    tail: Vec<u8>,
}

struct ShellProcess {
    child: Box<dyn ChildWrapper>,
    /// The command's group, until it has been ended.
    group: Option<GroupGuard>,
}

impl ShellProcess {
    /// Takes the child, which leads its own group. It fails, with the group killed, when the
    /// Daemon is exiting.
    fn new(child: Box<dyn ChildWrapper>) -> io::Result<Self> {
        let leader = child
            .id()
            .ok_or_else(|| io::Error::other("no process id"))?;
        Ok(Self {
            group: Some(GroupGuard::new(leader)?),
            child,
        })
    }

    fn terminate_group(&mut self) {
        let Some(group) = self.group.take() else {
            return;
        };
        // The group may already be gone after a normal exit. Other cleanup
        // failures are diagnostic and must not replace the command's result.
        if let Err(error) = group.kill_with(|| self.child.start_kill())
            && error.raw_os_error() != Some(libc::ESRCH)
        {
            tracing::warn!(%error, "shell process-group cleanup failed");
        }
    }
}

impl Drop for ShellProcess {
    fn drop(&mut self) {
        self.terminate_group();
    }
}

impl Default for StreamCapture {
    fn default() -> Self {
        Self::new(ToolLimits::default().shell_output_bytes.get())
    }
}

impl StreamCapture {
    fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            total_bytes: 0,
            head: Vec::new(),
            tail: Vec::new(),
        }
    }
    fn append(&mut self, bytes: &[u8]) {
        self.total_bytes = self.total_bytes.saturating_add(bytes.len());
        let head_len = (self.max_bytes - self.head.len()).min(bytes.len());
        self.head.extend_from_slice(&bytes[..head_len]);
        self.tail.extend_from_slice(bytes);
        if self.tail.len() > self.max_bytes {
            self.tail.drain(..self.tail.len() - self.max_bytes);
        }
    }
}

#[cfg(test)]
pub(crate) async fn execute_shell(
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

#[cfg(test)]
pub(crate) async fn execute_shell_with_cancellation(
    input: &ShellInput,
    workspace_root: &std::path::Path,
    shell: &std::path::Path,
    cancellation: tokio_util::sync::CancellationToken,
) -> ShellResult {
    let (command, _) = Run::Unsandboxed
        .command(
            &ShellSandbox::Off,
            shell,
            &miso_core::project::ClientEnv::capture(),
            &input.command,
        )
        .expect("an unsandboxed command always builds");
    execute_shell_with_cancellation_and_output(
        input,
        workspace_root,
        command,
        cancellation,
        None,
        &ToolLimits::default(),
    )
    .await
}

pub(crate) async fn execute_shell_with_cancellation_and_output(
    input: &ShellInput,
    workspace_root: &std::path::Path,
    command: Command,
    cancellation: tokio_util::sync::CancellationToken,
    output: Option<ShellOutputSink>,
    limits: &ToolLimits,
) -> ShellResult {
    let process = match spawn_shell(command, workspace_root) {
        Ok(process) => process,
        Err(err) => return spawn_error(err),
    };
    execute_spawned_shell(process, input.timeout_ms, cancellation, output, limits).await
}

async fn execute_spawned_shell(
    mut process: ShellProcess,
    timeout_ms: u64,
    cancellation: tokio_util::sync::CancellationToken,
    output: Option<ShellOutputSink>,
    limits: &ToolLimits,
) -> ShellResult {
    let drain_timeout = Duration::from_millis(limits.shell_drain_timeout_ms.get() as u64);
    let Some(stdout) = process.child.stdout().take() else {
        return ShellResult::error(ShellErrorCode::IoFailed, "shell stdout was not captured");
    };
    let Some(stderr) = process.child.stderr().take() else {
        return ShellResult::error(ShellErrorCode::IoFailed, "shell stderr was not captured");
    };
    let stdout_capture = Arc::new(Mutex::new(StreamCapture::new(
        limits.shell_output_bytes.get(),
    )));
    let stderr_capture = Arc::new(Mutex::new(StreamCapture::new(
        limits.shell_output_bytes.get(),
    )));
    let stdout_task = tokio::spawn(read_stream(
        stdout,
        output.clone(),
        ShellOutputChunk::Stdout,
        Arc::clone(&stdout_capture),
    ));
    let stderr_task = tokio::spawn(read_stream(
        stderr,
        output,
        ShellOutputChunk::Stderr,
        Arc::clone(&stderr_capture),
    ));

    enum WaitOutcome {
        Exited(io::Result<std::process::ExitStatus>),
        TimedOut,
        Cancelled,
    }

    let outcome = {
        let wait = tokio::time::timeout(Duration::from_millis(timeout_ms), process.child.wait());
        tokio::pin!(wait);
        tokio::select! {
            result = &mut wait => match result {
                Ok(status) => WaitOutcome::Exited(status),
                Err(_) => WaitOutcome::TimedOut,
            },
            _ = cancellation.cancelled() => WaitOutcome::Cancelled,
        }
    };
    process.terminate_group();
    let timed_out = match outcome {
        WaitOutcome::Exited(Ok(status)) => {
            let (stdout, stderr) = match join_streams(
                stdout_task,
                stderr_task,
                &stdout_capture,
                &stderr_capture,
                drain_timeout,
            )
            .await
            {
                Ok(streams) => streams,
                Err(result) => return result,
            };
            return completed_result(status, stdout, stderr, false);
        }
        WaitOutcome::Exited(Err(err)) => {
            let _ = wait_for_child_bounded(process.child.as_mut(), drain_timeout).await;
            drain_streams_best_effort(
                stdout_task,
                stderr_task,
                &stdout_capture,
                &stderr_capture,
                drain_timeout,
            )
            .await;
            return ShellResult::error(ShellErrorCode::IoFailed, err.to_string());
        }
        WaitOutcome::TimedOut => true,
        WaitOutcome::Cancelled => {
            if let Err(error) = wait_for_child_bounded(process.child.as_mut(), drain_timeout).await
            {
                tracing::warn!(?error, "interrupted shell did not finish reaping");
            }
            let (stdout, stderr) = drain_streams_best_effort(
                stdout_task,
                stderr_task,
                &stdout_capture,
                &stderr_capture,
                drain_timeout,
            )
            .await;
            let capture = bounded_stream_capture(&stdout, &stderr);
            return ShellResult::interrupted(capture.stdout, capture.stderr);
        }
    };

    let status = match wait_for_child_bounded(process.child.as_mut(), drain_timeout).await {
        Ok(status) => status,
        Err(result) => {
            drain_streams_best_effort(
                stdout_task,
                stderr_task,
                &stdout_capture,
                &stderr_capture,
                drain_timeout,
            )
            .await;
            return result;
        }
    };
    let (stdout, stderr) = match join_streams(
        stdout_task,
        stderr_task,
        &stdout_capture,
        &stderr_capture,
        drain_timeout,
    )
    .await
    {
        Ok(streams) => streams,
        Err(result) => return result,
    };
    completed_result(status, stdout, stderr, timed_out)
}

async fn wait_for_child_bounded(
    child: &mut dyn ChildWrapper,
    drain_timeout: Duration,
) -> Result<std::process::ExitStatus, ShellResult> {
    match tokio::time::timeout(drain_timeout, child.wait()).await {
        Ok(result) => {
            result.map_err(|err| ShellResult::error(ShellErrorCode::IoFailed, err.to_string()))
        }
        Err(_) => Err(ShellResult::error(
            ShellErrorCode::IoFailed,
            "shell process did not exit after termination",
        )),
    }
}

/// Held while a child that may outlive a moment is spawned. macOS has no `pipe2`, so std marks a
/// new child's pipes close-on-exec only after making them. A child forked in between keeps them
/// open for as long as it lives, and the Shell Call they belong to never sees its output end.
pub(crate) fn spawn_lock() -> std::sync::MutexGuard<'static, ()> {
    static SPAWN: Mutex<()> = Mutex::new(());
    SPAWN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Wires the cwd, the pipes and the process group around the command `Run::command` built.
fn spawn_shell(mut process: Command, workspace_root: &std::path::Path) -> io::Result<ShellProcess> {
    process
        .current_dir(workspace_root)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let _alone = spawn_lock();
    // A session of its own has no terminal, so nothing it runs can write to or wait on the user's.
    CommandWrap::from(process)
        .wrap(ProcessSession)
        .wrap(KillOnDrop)
        .spawn()
        .and_then(ShellProcess::new)
}

/// How many bytes at the end of `bytes` start a character without finishing it.
fn unfinished_len(bytes: &[u8]) -> usize {
    let invalid = bytes.utf8_chunks().last().map_or(&[][..], |c| c.invalid());
    let unfinished = std::str::from_utf8(invalid).is_err_and(|error| error.error_len().is_none());
    if unfinished { invalid.len() } else { 0 }
}

async fn read_stream<R: tokio::io::AsyncRead + Unpin>(
    mut stream: R,
    output: Option<ShellOutputSink>,
    chunk: fn(String) -> ShellOutputChunk,
    capture: Arc<Mutex<StreamCapture>>,
) -> io::Result<()> {
    let max_bytes = capture
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .max_bytes;
    let show = |bytes: &[u8]| {
        if let Some(output) = &output
            && !bytes.is_empty()
        {
            output.append(chunk(String::from_utf8_lossy(bytes).into_owned()));
        }
    };
    // At least a whole character, so there is always room to read after an unfinished one.
    let mut buffer = vec![0; max_bytes.saturating_mul(2).clamp(4, 8 * 1024)];
    // How many bytes at the start of `buffer` begin a character that the next read finishes.
    let mut carried = 0;
    loop {
        let read = stream.read(&mut buffer[carried..]).await?;
        if read == 0 {
            show(&buffer[..carried]);
            return Ok(());
        }
        capture
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .append(&buffer[carried..carried + read]);
        let end = carried + read;
        carried = unfinished_len(&buffer[..end]);
        show(&buffer[..end - carried]);
        buffer.copy_within(end - carried..end, 0);
    }
}

async fn join_streams(
    mut stdout_task: tokio::task::JoinHandle<io::Result<()>>,
    mut stderr_task: tokio::task::JoinHandle<io::Result<()>>,
    stdout_capture: &Arc<Mutex<StreamCapture>>,
    stderr_capture: &Arc<Mutex<StreamCapture>>,
    drain_timeout: Duration,
) -> Result<(StreamCapture, StreamCapture), ShellResult> {
    let stdout = match tokio::time::timeout(drain_timeout, &mut stdout_task).await {
        Ok(result) => result,
        Err(_) => {
            stdout_task.abort();
            stderr_task.abort();
            return Err(ShellResult::error(
                ShellErrorCode::IoFailed,
                "shell output did not finish draining",
            ));
        }
    };
    let stderr = match tokio::time::timeout(drain_timeout, &mut stderr_task).await {
        Ok(result) => result,
        Err(_) => {
            stderr_task.abort();
            return Err(ShellResult::error(
                ShellErrorCode::IoFailed,
                "shell output did not finish draining",
            ));
        }
    };
    stdout
        .map_err(|err| {
            ShellResult::error(
                ShellErrorCode::IoFailed,
                format!("stdout task failed: {err}"),
            )
        })?
        .map_err(|err| {
            ShellResult::error(
                ShellErrorCode::IoFailed,
                format!("stdout read failed: {err}"),
            )
        })?;
    stderr
        .map_err(|err| {
            ShellResult::error(
                ShellErrorCode::IoFailed,
                format!("stderr task failed: {err}"),
            )
        })?
        .map_err(|err| {
            ShellResult::error(
                ShellErrorCode::IoFailed,
                format!("stderr read failed: {err}"),
            )
        })?;
    Ok(capture_snapshots(stdout_capture, stderr_capture))
}

async fn drain_streams_best_effort(
    mut stdout_task: tokio::task::JoinHandle<io::Result<()>>,
    mut stderr_task: tokio::task::JoinHandle<io::Result<()>>,
    stdout_capture: &Arc<Mutex<StreamCapture>>,
    stderr_capture: &Arc<Mutex<StreamCapture>>,
    drain_timeout: Duration,
) -> (StreamCapture, StreamCapture) {
    if tokio::time::timeout(drain_timeout, &mut stdout_task)
        .await
        .is_err()
    {
        stdout_task.abort();
    }
    if tokio::time::timeout(drain_timeout, &mut stderr_task)
        .await
        .is_err()
    {
        stderr_task.abort();
    }
    capture_snapshots(stdout_capture, stderr_capture)
}

fn capture_snapshots(
    stdout: &Arc<Mutex<StreamCapture>>,
    stderr: &Arc<Mutex<StreamCapture>>,
) -> (StreamCapture, StreamCapture) {
    let stdout = stdout
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let stderr = stderr
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    (stdout, stderr)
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
    let mut stdout_limit = stdout_len.min(stdout.max_bytes / 2);
    let mut stderr_limit = stderr_len.min(stdout.max_bytes / 2);
    let remaining = stdout.max_bytes - stdout_limit - stderr_limit;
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
    if capture.total_bytes > capture.max_bytes {
        capture.max_bytes
    } else {
        String::from_utf8_lossy(&capture.head).len()
    }
}

fn truncate_stream(capture: &StreamCapture, limit: usize) -> (String, bool) {
    let complete = String::from_utf8_lossy(&capture.head).into_owned();
    if capture.total_bytes <= limit && complete.len() <= limit {
        return (complete, false);
    }

    if limit < marker_len(capture.total_bytes) {
        let mut end = complete.len().min(limit);
        while !complete.is_char_boundary(end) {
            end -= 1;
        }
        return (complete[..end].to_string(), true);
    }
    let head = LossySegment::new(&capture.head);
    let tail = LossySegment::new(&capture.tail);
    let kept = capture.total_bytes.min(limit);
    let mut head_index = head.last_boundary_at_or_before(kept / 2);
    let mut tail_index =
        tail.first_boundary_at_or_after(tail.raw_len().saturating_sub(kept - kept / 2));

    loop {
        let head_boundary = head.boundaries[head_index];
        let tail_boundary = tail.boundaries[tail_index];
        let kept_raw = head_boundary.raw + tail.raw_len().saturating_sub(tail_boundary.raw);
        let omitted = capture.total_bytes.saturating_sub(kept_raw);
        let output_len = head_boundary.rendered
            + marker_len(omitted)
            + tail.rendered_len().saturating_sub(tail_boundary.rendered);
        if output_len <= limit {
            let mut output = String::with_capacity(output_len);
            output.push_str(&head.text[..head_boundary.rendered]);
            write!(&mut output, "\n... [{omitted} bytes omitted] ...\n")
                .expect("writing to a String cannot fail");
            output.push_str(&tail.text[tail_boundary.rendered..]);
            return (output, true);
        }

        let head_raw = head_boundary.raw;
        let tail_raw = tail.raw_len().saturating_sub(tail_boundary.raw);
        if head_raw >= tail_raw && head_index > 0 {
            head_index -= 1;
        } else if tail_index + 1 < tail.boundaries.len() {
            tail_index += 1;
        } else if head_index > 0 {
            head_index -= 1;
        } else {
            unreachable!("the truncation marker fits within the stream budget");
        }
    }
}

#[derive(Clone, Copy)]
struct LossyBoundary {
    raw: usize,
    rendered: usize,
}

struct LossySegment {
    text: String,
    boundaries: Vec<LossyBoundary>,
    raw_len: usize,
}

impl LossySegment {
    fn new(bytes: &[u8]) -> Self {
        let text = String::from_utf8_lossy(bytes).into_owned();
        let mut boundaries = vec![LossyBoundary {
            raw: 0,
            rendered: 0,
        }];
        let mut raw = 0;
        let mut rendered = 0;
        for chunk in bytes.utf8_chunks() {
            for character in chunk.valid().chars() {
                let len = character.len_utf8();
                raw += len;
                rendered += len;
                boundaries.push(LossyBoundary { raw, rendered });
            }
            if !chunk.invalid().is_empty() {
                raw += chunk.invalid().len();
                rendered += char::REPLACEMENT_CHARACTER.len_utf8();
                boundaries.push(LossyBoundary { raw, rendered });
            }
        }
        Self {
            text,
            boundaries,
            raw_len: bytes.len(),
        }
    }

    fn raw_len(&self) -> usize {
        self.raw_len
    }

    fn rendered_len(&self) -> usize {
        self.text.len()
    }

    fn last_boundary_at_or_before(&self, raw: usize) -> usize {
        self.boundaries
            .partition_point(|boundary| boundary.raw <= raw)
            - 1
    }

    fn first_boundary_at_or_after(&self, raw: usize) -> usize {
        self.boundaries
            .partition_point(|boundary| boundary.raw < raw)
    }
}

fn marker_len(omitted: usize) -> usize {
    const PREFIX: &str = "\n... [";
    const SUFFIX: &str = " bytes omitted] ...\n";
    PREFIX.len() + decimal_digits(omitted) + SUFFIX.len()
}

fn decimal_digits(mut value: usize) -> usize {
    let mut digits = 1;
    while value >= 10 {
        value /= 10;
        digits += 1;
    }
    digits
}

fn spawn_error(error: io::Error) -> ShellResult {
    let code = if error.kind() == io::ErrorKind::NotFound {
        ShellErrorCode::ShellUnavailable
    } else {
        ShellErrorCode::SpawnFailed
    };
    ShellResult::error(code, error.to_string())
}

#[cfg(test)]
mod tests;

#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod os_sandbox_tests;
#[cfg(test)]
mod sandbox_tests;
#[cfg(test)]
mod tool_contract_tests;
