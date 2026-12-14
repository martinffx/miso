#[cfg(test)]
use crate::agent::shell::DEFAULT_TIMEOUT_MS;
use crate::agent::shell::{
    ShellErrorCode, ShellInput, ShellOutputChunk, ShellParseError, ShellResult,
};
use crate::agent::shell::{
    authority_path_display, parse_shell_input_with_limits, shell_tool_definition_with_limits,
};
#[cfg(test)]
use crate::agent::shell::{parse_shell_input, shell_tool_definition};
use crate::agent::shell_permissions::{ShellPermissions, Verdict};
use crate::config::ToolLimits;
use crate::tool::context::ToolOrigin;
use crate::tool::{
    ApprovalRequest, GateRequest, ShellApproval, Tool, ToolContext, ToolDefinition,
    ToolEligibility, ToolError, ToolOutput, ToolScope,
};
use process_wrap::tokio::{ChildWrapper, CommandWrap, KillOnDrop, ProcessGroup};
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
    env: crate::project::ClientEnv,
    limits: ToolLimits,
    permissions: ShellPermissions,
}

impl ShellTool {
    pub(crate) fn with_permissions(
        workspace_root: PathBuf,
        shell: PathBuf,
        env: crate::project::ClientEnv,
        limits: &ToolLimits,
        permissions: ShellPermissions,
    ) -> Self {
        let definition =
            shell_tool_definition_with_limits(&authority_path_display(&shell), limits, false);
        Self {
            definition: ToolDefinition {
                name: "shell".into(),
                description: definition["description"].as_str().unwrap().into(),
                parameters: definition["parameters"].clone(),
                eligibility: ToolEligibility::NonPlanModes,
                scope: ToolScope::AllSessions,
            },
            workspace_root,
            shell,
            env,
            limits: limits.clone(),
            permissions,
        }
    }

    /// The approval to request for `input`, or `None` when the permissions let it skip approval.
    /// A command that cannot be read fully, or that leaves the workspace, always prompts and
    /// offers no rules. Under Yolo Mode such a command is refused instead: it never prompts and
    /// never runs.
    fn approval_for(&self, input: &ShellInput) -> Result<Option<ApprovalRequest>, ToolError> {
        let offer = match self.permissions.evaluate(&input.command) {
            Verdict::Permitted => return Ok(None),
            Verdict::Refused(reason) => {
                return Err(ToolError::failure("yolo_refused", reason.message()));
            }
            Verdict::Prompt { offer } => offer,
        };
        Ok(Some(ApprovalRequest {
            title: "Run shell command".into(),
            details: json!({
                "command": input.command,
                "timeout_ms": input.timeout_ms,
                "workspace_root": authority_path_display(&self.workspace_root),
                "shell": authority_path_display(&self.shell),
            }),
            shell: Some(ShellApproval {
                command: input.command.clone(),
                offer,
                justification: None,
            }),
        }))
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
        let mut gate = GateRequest::new(json!(input));
        // The user typed a User Shell Call, so it needs no approval; a model call still does.
        if context.origin() == ToolOrigin::Model {
            gate.approval = self.approval_for(&input)?;
        }
        context.permission(gate).await?;
        let notify = Arc::new(Notify::new());
        let (output, monitor) = shell_output_state_with_limits(Arc::clone(&notify), &self.limits);
        let run = execute_shell_with_cancellation_and_output(
            &input,
            &self.workspace_root,
            &self.shell,
            &self.env,
            context.cancellation.token(),
            Some(output),
            &self.limits,
        );
        tokio::pin!(run);
        let result = loop {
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
        shell_execution_result(result)
    }
}

pub(crate) fn shell_execution_result(result: ShellResult) -> Result<ToolOutput, ToolError> {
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

#[cfg(test)]
const MAX_OUTPUT_BYTES: usize = 4 * 1024;
#[cfg(test)]
const STREAM_RESERVE_BYTES: usize = MAX_OUTPUT_BYTES / 2;
#[cfg(test)]
const MAX_LIVE_OUTPUT_BYTES: usize = 2 * 1024;

#[derive(Default)]
struct ShellOutputState {
    chunks: Vec<ShellOutputChunk>,
    /// Every line break the command wrote, counted before the cap drops any, so the count
    /// is right however the reads split a line.
    newlines: u64,
    version: u64,
    emitted_version: u64,
}

#[derive(Clone)]
pub(crate) struct ShellOutputSink {
    state: Arc<Mutex<ShellOutputState>>,
    notify: Arc<Notify>,
    limits: ToolLimits,
}

pub(crate) struct ShellOutputMonitor {
    state: Arc<Mutex<ShellOutputState>>,
}

fn shell_output_state_with_limits(
    notify: Arc<Notify>,
    limits: &ToolLimits,
) -> (ShellOutputSink, ShellOutputMonitor) {
    let state = Arc::new(Mutex::new(ShellOutputState::default()));
    (
        ShellOutputSink {
            state: Arc::clone(&state),
            notify,
            limits: limits.clone(),
        },
        ShellOutputMonitor { state },
    )
}

impl ShellOutputSink {
    fn append(&self, chunk: ShellOutputChunk) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.newlines += chunk_text(&chunk).matches('\n').count() as u64;
        append_live_output_with_limits(&mut state.chunks, chunk, &self.limits);
        state.version = state.version.wrapping_add(1);
        drop(state);
        self.notify.notify_one();
    }
}

/// What the monitor hands out when output changed: the capped chunks, and how many lines the
/// command has written in all, which the cap cannot lose.
pub(crate) struct ShellOutputUpdate {
    pub(crate) chunks: Vec<ShellOutputChunk>,
    pub(crate) lines: u64,
}

impl ShellOutputMonitor {
    pub(crate) fn take_update(&self) -> Option<ShellOutputUpdate> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.version == state.emitted_version {
            return None;
        }
        state.emitted_version = state.version;
        // A last line still being written counts as a line.
        let unfinished = state
            .chunks
            .last()
            .is_some_and(|chunk| !chunk_text(chunk).ends_with('\n'));
        Some(ShellOutputUpdate {
            chunks: state.chunks.clone(),
            lines: state.newlines + u64::from(unfinished),
        })
    }
}

#[cfg(test)]
fn append_live_output(chunks: &mut Vec<ShellOutputChunk>, chunk: ShellOutputChunk) {
    append_live_output_with_limits(chunks, chunk, &ToolLimits::default());
}

fn append_live_output_with_limits(
    chunks: &mut Vec<ShellOutputChunk>,
    chunk: ShellOutputChunk,
    limits: &ToolLimits,
) {
    match (chunks.last_mut(), chunk) {
        (Some(ShellOutputChunk::Stdout(previous)), ShellOutputChunk::Stdout(next))
        | (Some(ShellOutputChunk::Stderr(previous)), ShellOutputChunk::Stderr(next)) => {
            previous.push_str(&next);
        }
        (_, ShellOutputChunk::Stdout(text)) if !text.is_empty() => {
            chunks.push(ShellOutputChunk::Stdout(text));
        }
        (_, ShellOutputChunk::Stderr(text)) if !text.is_empty() => {
            chunks.push(ShellOutputChunk::Stderr(text));
        }
        _ => return,
    }
    trim_live_output(chunks, limits);
}

fn trim_live_output(chunks: &mut Vec<ShellOutputChunk>, limits: &ToolLimits) {
    let max_lines = limits.shell_live_output_lines.get();
    let mut lines = chunks.iter().map(chunk_line_count).sum::<usize>();
    while lines > max_lines {
        let excess = lines - max_lines;
        let removed = trim_oldest_lines(chunks, excess);
        if removed == 0 {
            break;
        }
        lines = lines.saturating_sub(removed);
    }

    let max_bytes = limits.shell_live_output_bytes.get();
    let mut bytes = chunks.iter().map(chunk_text).map(str::len).sum::<usize>();
    while bytes > max_bytes {
        let removed = trim_oldest_bytes(chunks, bytes - max_bytes);
        if removed == 0 {
            break;
        }
        bytes = bytes.saturating_sub(removed);
    }
}

fn trim_oldest_lines(chunks: &mut Vec<ShellOutputChunk>, lines: usize) -> usize {
    let Some(chunk) = chunks.first_mut() else {
        return 0;
    };
    let text = chunk_text_mut(chunk);
    let available = text.lines().count().max(1);
    if lines >= available {
        chunks.remove(0);
        return available;
    }

    let mut removed = 0;
    let mut boundary = 0;
    for (index, character) in text.char_indices() {
        if character == '\n' {
            removed += 1;
            boundary = index + character.len_utf8();
            if removed == lines {
                break;
            }
        }
    }
    text.drain(..boundary);
    removed
}

fn trim_oldest_bytes(chunks: &mut Vec<ShellOutputChunk>, bytes: usize) -> usize {
    let Some(chunk) = chunks.first_mut() else {
        return 0;
    };
    let text = chunk_text_mut(chunk);
    if bytes >= text.len() {
        let removed = text.len();
        chunks.remove(0);
        return removed;
    }

    let mut boundary = bytes;
    while !text.is_char_boundary(boundary) {
        boundary += 1;
    }
    text.drain(..boundary);
    boundary
}

fn chunk_line_count(chunk: &ShellOutputChunk) -> usize {
    chunk_text(chunk).lines().count().max(1)
}

fn chunk_text(chunk: &ShellOutputChunk) -> &str {
    match chunk {
        ShellOutputChunk::Stdout(text) | ShellOutputChunk::Stderr(text) => text,
    }
}

fn chunk_text_mut(chunk: &mut ShellOutputChunk) -> &mut String {
    match chunk {
        ShellOutputChunk::Stdout(text) | ShellOutputChunk::Stderr(text) => text,
    }
}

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
    cleanup_pending: bool,
}

impl ShellProcess {
    fn new(child: Box<dyn ChildWrapper>) -> Self {
        Self {
            child,
            cleanup_pending: true,
        }
    }

    fn terminate_group(&mut self) {
        if !std::mem::take(&mut self.cleanup_pending) {
            return;
        }
        // The group may already be gone after a normal exit. Other cleanup
        // failures are diagnostic and must not replace the command's result.
        if let Err(error) = self.child.start_kill()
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

#[cfg(test)]
pub async fn execute_shell_with_cancellation(
    input: &ShellInput,
    workspace_root: &std::path::Path,
    shell: &std::path::Path,
    cancellation: tokio_util::sync::CancellationToken,
) -> ShellResult {
    execute_shell_with_cancellation_and_output(
        input,
        workspace_root,
        shell,
        &crate::project::ClientEnv::capture(),
        cancellation,
        None,
        &ToolLimits::default(),
    )
    .await
}

pub(crate) async fn execute_shell_with_cancellation_and_output(
    input: &ShellInput,
    workspace_root: &std::path::Path,
    shell: &std::path::Path,
    env: &crate::project::ClientEnv,
    cancellation: tokio_util::sync::CancellationToken,
    output: Option<ShellOutputSink>,
    limits: &ToolLimits,
) -> ShellResult {
    let process = match spawn_shell(shell, env, workspace_root, &input.command) {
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

fn spawn_shell(
    shell: &std::path::Path,
    env: &crate::project::ClientEnv,
    workspace_root: &std::path::Path,
    command: &str,
) -> io::Result<ShellProcess> {
    let mut process = Command::new(shell);
    process
        .arg("-c")
        .arg(command)
        .env_clear()
        .envs(env.iter())
        .current_dir(workspace_root)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    CommandWrap::from(process)
        .wrap(ProcessGroup::leader())
        .wrap(KillOnDrop)
        .spawn()
        .map(ShellProcess::new)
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
    let mut buffer = vec![0; max_bytes.saturating_mul(2).clamp(1, 8 * 1024)];
    loop {
        let read = stream.read(&mut buffer).await?;
        if read == 0 {
            return Ok(());
        }
        if let Some(output) = &output {
            output.append(chunk(String::from_utf8_lossy(&buffer[..read]).into_owned()));
        }
        capture
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .append(&buffer[..read]);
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

#[cfg(test)]
mod tool_contract_tests;
