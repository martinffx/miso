#[cfg(test)]
use crate::agent::shell::DEFAULT_TIMEOUT_MS;
use crate::agent::shell::{ShellErrorCode, ShellInput, ShellOutputChunk, ShellResult};
use crate::agent::shell::{
    authority_path_display, parse_shell_input_with_limits, shell_tool_definition_with_limits,
};
#[cfg(test)]
use crate::agent::shell::{parse_shell_input, shell_tool_definition};
use crate::config::ToolLimits;
use crate::tool::{
    GateRequest, Tool, ToolApproval, ToolContext, ToolDefinition, ToolEligibility, ToolError,
    ToolOutput, ToolScope,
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
    limits: ToolLimits,
}

impl ShellTool {
    pub fn new(workspace_root: PathBuf, shell: PathBuf) -> Self {
        Self::with_limits(workspace_root, shell, &ToolLimits::default())
    }

    pub fn with_limits(workspace_root: PathBuf, shell: PathBuf, limits: &ToolLimits) -> Self {
        let definition = shell_tool_definition_with_limits(&authority_path_display(&shell), limits);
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
            limits: limits.clone(),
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
            |result| match result {
                ShellResult::Error { code, message } => {
                    ToolError::failure(code.to_string(), message)
                }
                _ => unreachable!("parser returns only argument errors"),
            },
        )?;
        let mut gate = GateRequest::new(json!(input));
        gate.approval = Some(ToolApproval {
            title: "Run shell command".into(),
            details: json!({
                "command": input.command,
                "timeout_ms": input.timeout_ms,
                "workspace_root": authority_path_display(&self.workspace_root),
                "shell": authority_path_display(&self.shell),
            }),
        });
        context.permission(gate).await?;
        let notify = Arc::new(Notify::new());
        let (output, monitor) = shell_output_state_with_limits(Arc::clone(&notify), &self.limits);
        let run = execute_shell_with_cancellation_and_output(
            &input,
            &self.workspace_root,
            &self.shell,
            context.cancellation.token(),
            Some(output),
            &self.limits,
        );
        tokio::pin!(run);
        let result = loop {
            tokio::select! {
                result = &mut run => break result,
                _ = notify.notified() => if let Some(chunks) = monitor.take_update() {
                    context.report_progress_with_data(String::new(), Some(json!({"chunks": chunks})));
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
        ShellResult::Denied { message } => Err(ToolError::denied(message)),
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
        append_live_output_with_limits(&mut state.chunks, chunk, &self.limits);
        state.version = state.version.wrapping_add(1);
        drop(state);
        self.notify.notify_one();
    }
}

impl ShellOutputMonitor {
    pub(crate) fn take_update(&self) -> Option<Vec<ShellOutputChunk>> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.version == state.emitted_version {
            return None;
        }
        state.emitted_version = state.version;
        Some(state.chunks.clone())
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
    let mut lines = chunks.iter().map(chunk_line_count).sum::<usize>();
    while lines > limits.shell_live_output_lines {
        let excess = lines - limits.shell_live_output_lines;
        let removed = trim_oldest_lines(chunks, excess);
        if removed == 0 {
            break;
        }
        lines = lines.saturating_sub(removed);
    }

    let mut bytes = chunks.iter().map(chunk_text).map(str::len).sum::<usize>();
    while bytes > limits.shell_live_output_bytes {
        let removed = trim_oldest_bytes(chunks, bytes - limits.shell_live_output_bytes);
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
        Self::new(ToolLimits::default().shell_output_bytes)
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
    execute_shell_with_cancellation_and_output(
        input,
        workspace_root,
        shell,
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
    cancellation: tokio_util::sync::CancellationToken,
    output: Option<ShellOutputSink>,
    limits: &ToolLimits,
) -> ShellResult {
    let process = match spawn_shell(shell, workspace_root, &input.command) {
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
    let drain_timeout = Duration::from_millis(limits.shell_drain_timeout_ms as u64);
    let Some(stdout) = process.child.stdout().take() else {
        return ShellResult::error(ShellErrorCode::IoFailed, "shell stdout was not captured");
    };
    let Some(stderr) = process.child.stderr().take() else {
        return ShellResult::error(ShellErrorCode::IoFailed, "shell stderr was not captured");
    };
    let stdout_capture = Arc::new(Mutex::new(StreamCapture::new(limits.shell_output_bytes)));
    let stderr_capture = Arc::new(Mutex::new(StreamCapture::new(limits.shell_output_bytes)));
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
    workspace_root: &std::path::Path,
    command: &str,
) -> io::Result<ShellProcess> {
    let mut process = Command::new(shell);
    process
        .arg("-c")
        .arg(command)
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
mod tests {
    use super::*;
    use std::path::Path;

    #[tokio::test]
    async fn configured_shell_limits_control_schema_gate_and_output() {
        let root = tempfile::tempdir().unwrap();
        let limits = crate::config::ToolLimits {
            shell_command_bytes: 32,
            shell_default_timeout_ms: 1000,
            shell_max_timeout_ms: 2000,
            shell_output_bytes: 7,
            shell_live_output_bytes: 3,
            shell_live_output_lines: 1,
            shell_drain_timeout_ms: 500,
            ..Default::default()
        };
        let tool = ShellTool::with_limits(root.path().to_path_buf(), "/bin/sh".into(), &limits);
        assert_eq!(
            tool.definition().parameters["properties"]["timeout_ms"]["maximum"],
            2000
        );
        for args in [
            json!({"command":"x".repeat(33)}),
            json!({"command":"pwd", "timeout_ms":2001}),
        ] {
            let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
            let result = tool.execute(args, context).await;
            assert!(
                matches!(result, Err(ToolError::Failure { code, .. }) if code == "invalid_arguments")
            );
            assert!(runtime.requests.recv().await.is_none());
        }
        let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
        let task = tokio::spawn(async move {
            tool.execute(json!({"command":"printf abcdefghijklmnop"}), context)
                .await
        });
        let gate = runtime.requests.recv().await.unwrap();
        assert_eq!(gate.request.arguments["timeout_ms"], 1000);
        gate.decision.send(Ok(())).unwrap();
        let output = task.await.unwrap().unwrap();
        let data = output.data.unwrap();
        assert!(
            data["stdout"].as_str().unwrap().len() + data["stderr"].as_str().unwrap().len() <= 7
        );
        assert_eq!(data["stdout_truncated"], true);
    }

    #[tokio::test]
    async fn configured_shell_default_timeout_terminates_the_command() {
        let root = tempfile::tempdir().unwrap();
        let limits = ToolLimits {
            shell_default_timeout_ms: 10,
            shell_drain_timeout_ms: 500,
            ..Default::default()
        };
        let tool = ShellTool::with_limits(root.path().to_path_buf(), "/bin/sh".into(), &limits);
        let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
        let task =
            tokio::spawn(async move { tool.execute(json!({"command":"sleep 10"}), context).await });
        runtime
            .requests
            .recv()
            .await
            .unwrap()
            .decision
            .send(Ok(()))
            .unwrap();
        let output = tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(output.data.unwrap()["timed_out"], true);
    }

    #[tokio::test]
    async fn configured_drain_timeout_bounds_a_stalled_reader() {
        let stdout = tokio::spawn(std::future::pending::<io::Result<()>>());
        let stderr = tokio::spawn(std::future::pending::<io::Result<()>>());
        let capture = Arc::new(Mutex::new(StreamCapture::default()));
        let result = tokio::time::timeout(
            Duration::from_secs(1),
            join_streams(stdout, stderr, &capture, &capture, Duration::from_millis(1)),
        )
        .await
        .unwrap();
        assert!(matches!(
            result,
            Err(ShellResult::Error {
                code: ShellErrorCode::IoFailed,
                ..
            })
        ));
    }

    #[test]
    fn configured_retained_output_supports_tiny_odd_and_lossy_budgets() {
        for budget in [1, 3, 7, 64, 101] {
            let mut stdout = StreamCapture::new(budget);
            let mut stderr = StreamCapture::new(budget);
            stdout.append(&[0xff; 200]);
            stderr.append(&[b'b'; 200]);
            let output = bounded_stream_capture(&stdout, &stderr);
            assert!(output.stdout.len() + output.stderr.len() <= budget);
            assert!(output.stdout_truncated && output.stderr_truncated);
        }
    }

    #[test]
    fn configured_live_output_bounds_utf8_and_lines() {
        let limits = crate::config::ToolLimits {
            shell_live_output_bytes: 7,
            shell_live_output_lines: 1,
            ..Default::default()
        };
        let (sink, monitor) = shell_output_state_with_limits(Arc::new(Notify::new()), &limits);
        sink.append(ShellOutputChunk::Stdout("first\nééétail\n".into()));
        let chunks = monitor.take_update().unwrap();
        assert!(chunks.iter().map(chunk_line_count).sum::<usize>() <= 1);
        assert!(chunks.iter().map(chunk_text).map(str::len).sum::<usize>() <= 7);
        assert!(
            chunks
                .iter()
                .map(chunk_text)
                .collect::<String>()
                .ends_with("tail\n")
        );
    }

    #[test]
    fn shell_input_requires_a_command_and_constrains_timeout() {
        assert_eq!(
            parse_shell_input("{}"),
            Err(ShellResult::error(
                ShellErrorCode::InvalidArguments,
                "missing required field: command"
            ))
        );
        assert_eq!(
            parse_shell_input(r#"{"command":"pwd","timeout_ms":0}"#),
            Err(ShellResult::error(
                ShellErrorCode::InvalidArguments,
                "timeout_ms must be between 1 and 600000"
            ))
        );
        assert_eq!(
            parse_shell_input(&format!(r#"{{"command":"{}"}}"#, "x".repeat(4097))),
            Err(ShellResult::error(
                ShellErrorCode::InvalidArguments,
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
                ShellErrorCode::InvalidArguments,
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
            serde_json::to_string(&ShellResult::error(
                ShellErrorCode::InvalidArguments,
                "bad input",
            ))
            .unwrap(),
            r#"{"status":"error","code":"invalid_arguments","message":"bad input"}"#
        );
        assert_eq!(
            serde_json::to_string(&ShellResult::interrupted("partial", "")).unwrap(),
            r#"{"status":"interrupted","stdout":"partial","stderr":""}"#
        );
    }

    #[test]
    fn shell_result_rejects_unknown_error_codes() {
        let result = serde_json::from_str::<ShellResult>(
            r#"{"status":"error","code":"surprise","message":"bad input"}"#,
        );

        assert!(result.is_err());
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
    async fn cleanup_failure_preserves_completed_output_and_logs_diagnostic() {
        #[derive(Debug)]
        struct FailingCleanup(Box<dyn ChildWrapper>);

        impl ChildWrapper for FailingCleanup {
            fn inner(&self) -> &dyn ChildWrapper {
                self.0.as_ref()
            }
            fn inner_mut(&mut self) -> &mut dyn ChildWrapper {
                self.0.as_mut()
            }
            fn into_inner(self: Box<Self>) -> Box<dyn ChildWrapper> {
                self.0
            }
            fn start_kill(&mut self) -> io::Result<()> {
                Err(io::Error::from_raw_os_error(libc::EPERM))
            }
        }

        #[derive(Clone)]
        struct LogWriter(Arc<Mutex<Vec<u8>>>);
        impl io::Write for LogWriter {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let logs = LogWriter(Arc::new(Mutex::new(Vec::new())));
        let writer = logs.clone();
        let subscriber = tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        let _subscriber = tracing::subscriber::set_default(subscriber);
        let workspace = tempfile::tempdir().unwrap();
        let child = CommandWrap::with_new("/bin/sh", |command| {
            command
                .arg("-c")
                .arg("printf output; printf failure >&2; exit 7")
                .current_dir(workspace.path())
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped());
        })
        .wrap(ProcessGroup::leader())
        .wrap(KillOnDrop)
        .spawn()
        .unwrap();

        let result = execute_spawned_shell(
            ShellProcess::new(Box::new(FailingCleanup(child))),
            DEFAULT_TIMEOUT_MS,
            tokio_util::sync::CancellationToken::new(),
            None,
            &ToolLimits::default(),
        )
        .await;

        assert_eq!(
            result,
            ShellResult::completed("output", "failure", Some(7), None, false, false, false)
        );
        let log = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
        assert!(log.contains("shell process-group cleanup failed"), "{log}");
        assert!(log.contains("Operation not permitted"), "{log}");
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

        assert!(
            matches!(
                &result,
                ShellResult::Completed {
                    exit_code: None,
                    signal: None,
                    timed_out: true,
                    ..
                }
            ),
            "{result:?}"
        );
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

        assert!(
            matches!(
                &result,
                ShellResult::Completed {
                    exit_code: None,
                    signal: None,
                    timed_out: true,
                    ..
                }
            ),
            "{result:?}"
        );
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
        let pid = wait_for_pid(&pid_file).await;
        wait_for_process_exit(pid, 300).await;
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

        let pid = wait_for_pid(&pid_file).await;
        let result = execution.await.unwrap();

        assert!(matches!(
            result,
            ShellResult::Completed {
                timed_out: true,
                ..
            }
        ));
        wait_for_process_exit(pid, 300).await;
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

        let pid = wait_for_pid(&pid_file).await;
        execution.abort();
        let _ = execution.await;
        wait_for_process_exit(pid, 100).await;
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
            ShellResult::error(
                ShellErrorCode::SpawnFailed,
                "Permission denied (os error 13)",
            )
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

        let pid = wait_for_pid(&pid_file).await;
        cancellation.cancel();

        assert!(matches!(
            execution.await.unwrap(),
            ShellResult::Interrupted { .. }
        ));
        wait_for_process_exit(pid, 300).await;
    }

    #[tokio::test]
    async fn cancelled_stream_drain_keeps_partial_capture_when_a_reader_fails() {
        let drain_timeout =
            Duration::from_millis(ToolLimits::default().shell_drain_timeout_ms as u64);
        let stdout_capture = Arc::new(Mutex::new(StreamCapture::default()));
        stdout_capture.lock().unwrap().append(b"partial stdout");
        let stderr_capture = Arc::new(Mutex::new(StreamCapture::default()));
        stderr_capture.lock().unwrap().append(b"partial stderr");
        let stdout_task = tokio::spawn(async { Err(io::Error::other("read failed")) });
        let stderr_task = tokio::spawn(async { Ok(()) });

        let (stdout, stderr) = drain_streams_best_effort(
            stdout_task,
            stderr_task,
            &stdout_capture,
            &stderr_capture,
            drain_timeout,
        )
        .await;
        let capture = bounded_stream_capture(&stdout, &stderr);

        assert_eq!(capture.stdout, "partial stdout");
        assert_eq!(capture.stderr, "partial stderr");
    }

    #[test]
    fn live_output_tail_retains_the_newest_ten_lines() {
        let mut chunks = Vec::new();
        let output = (0..12)
            .map(|index| format!("line {index}\n"))
            .collect::<String>();

        append_live_output(&mut chunks, ShellOutputChunk::Stdout(output));

        assert_eq!(chunks.len(), 1);
        assert!(
            matches!(&chunks[0], ShellOutputChunk::Stdout(text) if text.starts_with("line 2\n") && text.lines().count() == 10)
        );
    }

    #[test]
    fn live_output_tail_retains_a_utf8_safe_two_kib_suffix() {
        let mut chunks = Vec::new();
        let output = format!("{}tail", "é".repeat(1_500));

        append_live_output(&mut chunks, ShellOutputChunk::Stdout(output));

        assert_eq!(chunks.len(), 1);
        assert!(
            matches!(&chunks[0], ShellOutputChunk::Stdout(text) if text.len() <= MAX_LIVE_OUTPUT_BYTES && text.ends_with("tail"))
        );
    }

    #[test]
    fn live_output_tail_preserves_observed_stream_order() {
        let mut chunks = Vec::new();

        append_live_output(&mut chunks, ShellOutputChunk::Stdout("first\n".to_string()));
        append_live_output(
            &mut chunks,
            ShellOutputChunk::Stderr("second\n".to_string()),
        );
        append_live_output(&mut chunks, ShellOutputChunk::Stdout("third\n".to_string()));

        assert_eq!(
            chunks,
            vec![
                ShellOutputChunk::Stdout("first\n".to_string()),
                ShellOutputChunk::Stderr("second\n".to_string()),
                ShellOutputChunk::Stdout("third\n".to_string()),
            ]
        );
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
    fn process_exists(pid: i32) -> bool {
        unsafe {
            libc::kill(pid, 0) == 0
                || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
        }
    }

    #[cfg(unix)]
    async fn wait_for_pid(path: &Path) -> i32 {
        for _ in 0..100 {
            if let Ok(pid) = std::fs::read_to_string(path).and_then(|contents| {
                contents
                    .trim()
                    .parse()
                    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
            }) {
                return pid;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("shell did not write a pid to {}", path.display());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn wait_for_pid_waits_for_parseable_contents() {
        let workspace = tempfile::tempdir().unwrap();
        let pid_file = workspace.path().join("delayed.pid");
        std::fs::write(&pid_file, "").unwrap();
        let writer_path = pid_file.clone();
        let writer = tokio::spawn(async move {
            tokio::task::yield_now().await;
            std::fs::write(writer_path, "42").unwrap();
        });

        assert_eq!(wait_for_pid(&pid_file).await, 42);
        writer.await.unwrap();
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

#[cfg(test)]
mod tool_contract_tests {
    use super::*;
    use crate::tool::{Tool, ToolContext, ToolError, ToolResult, ToolStatus};
    use serde_json::json;
    use std::path::PathBuf;

    #[tokio::test]
    async fn reviewed_facts_are_retained_and_denial_never_spawns() {
        let root = tempfile::tempdir().unwrap();
        let tool = ShellTool::new(root.path().to_path_buf(), PathBuf::from("/bin/sh"));
        let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
        let task = tokio::spawn(async move {
            tool.execute(json!({"command":"touch denied","timeout_ms":1000}), context)
                .await
        });
        let gate = runtime.requests.recv().await.unwrap();
        assert_eq!(
            gate.request.arguments,
            json!({"command":"touch denied","timeout_ms":1000})
        );
        let details = gate.request.approval.unwrap().details;
        assert_eq!(details["workspace_root"], root.path().to_str().unwrap());
        assert_eq!(details["shell"], "/bin/sh");
        assert!(!root.path().join("denied").exists());
        gate.decision.send(Err(ToolError::denied("no"))).unwrap();
        assert!(matches!(task.await.unwrap(), Err(ToolError::Denied { .. })));
        assert!(!root.path().join("denied").exists());
    }

    #[tokio::test]
    async fn completed_nonzero_exit_keeps_structured_process_facts() {
        let root = tempfile::tempdir().unwrap();
        let tool = ShellTool::new(root.path().to_path_buf(), PathBuf::from("/bin/sh"));
        let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
        let task = tokio::spawn(async move {
            tool.execute(
                json!({"command":"printf out; printf err >&2; exit 7"}),
                context,
            )
            .await
        });
        let gate = runtime.requests.recv().await.unwrap();
        assert_eq!(gate.request.arguments["timeout_ms"], 120000);
        gate.decision.send(Ok(())).unwrap();
        let result = ToolResult::from_execution(task.await.unwrap(), true);
        assert_eq!(result.status, ToolStatus::Completed);
        let data = result.output.unwrap().data.unwrap();
        assert_eq!(data["exit_code"], 7);
        assert_eq!(data["stdout"], "out");
        assert_eq!(data["stderr"], "err");
        assert_eq!(data["timed_out"], false);
    }

    #[tokio::test]
    async fn cancellation_keeps_partial_output_and_structured_progress() {
        let root = tempfile::tempdir().unwrap();
        let tool = ShellTool::new(root.path().to_path_buf(), PathBuf::from("/bin/sh"));
        let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
        let task = tokio::spawn(async move {
            tool.execute(json!({"command":"printf partial; sleep 30"}), context)
                .await
        });
        runtime
            .requests
            .recv()
            .await
            .unwrap()
            .decision
            .send(Ok(()))
            .unwrap();
        let progress = tokio::time::timeout(Duration::from_secs(3), runtime.progress.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(progress.data.is_some());
        runtime.cancellation.cancel();
        let result = ToolResult::from_execution(task.await.unwrap(), true);
        assert_eq!(result.status, ToolStatus::Interrupted);
        assert_eq!(result.output.unwrap().data.unwrap()["stdout"], "partial");
    }
    #[cfg(unix)]
    #[tokio::test]
    async fn admission_executes_the_reviewed_command_root_and_interpreter() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let interpreter = root.path().join("interpreter");
        std::fs::write(
            &interpreter,
            "#!/bin/sh\nprintf 'chosen\\n'\nexec /bin/sh \"$@\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&interpreter, std::fs::Permissions::from_mode(0o700)).unwrap();
        let tool = ShellTool::new(root.path().to_path_buf(), interpreter.clone());
        let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
        let command = "printf original > executed; pwd";
        let task = tokio::spawn(async move {
            tool.execute(json!({"command":command,"timeout_ms":1000}), context)
                .await
        });
        let gate = runtime.requests.recv().await.unwrap();
        let details = gate.request.approval.as_ref().unwrap().details.clone();
        assert_eq!(details["command"], command);
        assert_eq!(details["timeout_ms"], 1000);
        assert_eq!(
            details["workspace_root"],
            authority_path_display(root.path())
        );
        assert_eq!(details["shell"], authority_path_display(&interpreter));
        assert!(!root.path().join("executed").exists());
        assert!(!task.is_finished());
        gate.decision.send(Ok(())).unwrap();
        let output = task.await.unwrap().unwrap();
        assert_eq!(
            std::fs::read_to_string(root.path().join("executed")).unwrap(),
            "original"
        );
        assert_eq!(
            output.data.unwrap()["stdout"],
            format!(
                "chosen\n{}\n",
                root.path().canonicalize().unwrap().display()
            )
        );
    }
    #[test]
    fn captured_streams_project_once_with_exit_metadata() {
        let process = ShellResult::completed(
            "stdout marker",
            "stderr marker",
            Some(7),
            None,
            false,
            false,
            false,
        );
        let expected = serde_json::to_value(&process).unwrap();
        let output = shell_execution_result(process).unwrap();
        assert_eq!(output.model_content(), expected.to_string());
        assert!(output.text.is_empty());
        assert_eq!(output.data.as_deref(), Some(&expected));
    }

    #[test]
    fn interrupted_result_retains_structured_partial_output() {
        let process = ShellResult::interrupted("partial stdout", "partial stderr");
        let expected = serde_json::to_value(&process).unwrap();
        let Err(ToolError::Cancelled {
            output: Some(output),
        }) = shell_execution_result(process)
        else {
            panic!("expected partial interruption")
        };
        assert!(output.text.is_empty());
        assert_eq!(output.data.as_deref(), Some(&expected));
    }
}
