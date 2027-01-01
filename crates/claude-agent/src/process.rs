//! One running `claude`: starts it, does the handshake, sends user text, reads messages.
//!
//! Prompts travel over stdin only. Three tasks own the pipes (one reads stdout lines, one
//! writes stdin lines, one drains stderr), so [`ClaudeProcess::next`] is cancel-safe and a
//! large write cannot deadlock against a child that is writing a lot. The reader task also
//! answers control requests (see [`crate::tools`]), so they never reach [`ClaudeProcess::next`].
//! Messages queue without a bound, so serving never waits on a caller that is not polling: a
//! long wait adds only a heartbeat every 30 s.

use crate::running;
use crate::tools::{ToolDef, Tools, tool_prefix};
use crate::wire::{Initialized, Login, Message, ParseError, TurnResult};
use process_wrap::tokio::{ChildWrapper, CommandWrap, KillOnDrop, ProcessSession};
use semver::Version;
use serde_json::{Value, json};
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

const MIN_VERSION: Version = Version::new(2, 1, 340);
const INIT_ID: &str = "init-1";
/// Removed from the given environment so they cannot change how `claude` runs.
const REMOVED: [&str; 5] = [
    "CLAUDECODE",
    "CLAUDE_CODE_SIMPLE",
    "MCP_TOOL_TIMEOUT",
    "CLAUDE_CODE_EFFORT_LEVEL",
    "CLAUDE_AGENT_SDK_MCP_NO_PREFIX",
];
/// Set after the removals: isolation, no git text, no auto compact, no tool backgrounding, no
/// non-streaming retry, whose reply comes only as an `assistant` message that Miso does not read,
/// and no switch to another model when Claude's safeguards flag a message.
const SET: [(&str, &str); 7] = [
    ("CLAUDE_CODE_DISABLE_CLAUDE_MDS", "1"),
    ("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1"),
    ("CLAUDE_CODE_DISABLE_GIT_INSTRUCTIONS", "1"),
    ("DISABLE_AUTO_COMPACT", "1"),
    ("CLAUDE_CODE_MCP_AUTO_BACKGROUND_MS", "0"),
    ("CLAUDE_CODE_DISABLE_NONSTREAMING_FALLBACK", "1"),
    ("CLAUDE_CODE_DISABLE_REFUSAL_FALLBACK", "1"),
];

/// The system prompt sent in `initialize`. No `Debug`: it would print the prompt.
#[derive(Clone, PartialEq)]
pub enum SystemPrompt {
    /// Added after Claude Code's own prompt.
    Append(String),
    /// Replaces Claude Code's prompt.
    Replace(String),
}

/// No `Debug`: it would print the environment, which can hold `ANTHROPIC_API_KEY`.
#[derive(Clone, PartialEq)]
pub struct StartOptions {
    /// The whole environment of the child, before the removals and settings of the launch recipe.
    pub env: Vec<(OsString, OsString)>,
    pub directory: PathBuf,
    pub model: String,
    /// `None` leaves it to Claude Code.
    pub effort: Option<String>,
    /// Names the in-process MCP server (`mcp__<name>__*`).
    pub mcp_server: String,
    /// The tools that server offers.
    pub tools: Vec<ToolDef>,
    pub system_prompt: SystemPrompt,
    pub handshake_timeout: Duration,
    /// How long a stopped `claude` may take to exit after a SIGTERM before its group is killed.
    pub stop_grace: Duration,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("`claude` not found on the PATH")]
    ExecutableNotFound,
    #[error("could not start claude: {0}")]
    Spawn(#[source] io::Error),
    #[error("claude did not answer the handshake in time")]
    HandshakeTimeout,
    #[error("claude is too old (version {}, need {MIN_VERSION})", found.as_deref().unwrap_or("unknown"))]
    TooOld { found: Option<String> },
    #[error("claude is not logged in")]
    LoggedOut,
    #[error("claude refused to start: {0}")]
    Rejected(String),
    /// `code` is `None` when a signal ended it.
    #[error("{}", exited(*.code))]
    Exited { code: Option<i32> },
    #[error(transparent)]
    Parse(#[from] ParseError),
    #[error("claude's input is closed")]
    Closed,
    /// Claude Code gave up on the call, so a result would go nowhere.
    #[error("claude gave up on tool call `{0}`")]
    CallCancelled(String),
}

fn exited(code: Option<i32>) -> String {
    match code {
        Some(code) => format!("claude exited with code {code}"),
        None => "claude was stopped by a signal".to_owned(),
    }
}

#[derive(Clone, Copy)]
struct Exit {
    code: Option<i32>,
    /// stderr said an option is unknown: an old `claude`.
    unknown_option: bool,
}

/// One conversation with `claude`. Dropping it stops `claude` at once and for good, without
/// blocking: a SIGTERM, then a kill of the whole process group after `stop_grace` (see [`Drop`]).
pub struct ClaudeProcess {
    /// `None` only once [`Drop`] has handed it to the thread that stops it.
    child: Option<Box<dyn ChildWrapper>>,
    /// Kept from the start: the child no longer gives it once reaped, which a dropped
    /// [`Self::next`] can leave it.
    pid: u32,
    stop_grace: Duration,
    lines: mpsc::UnboundedSender<String>,
    tools: Arc<Tools>,
    messages: mpsc::UnboundedReceiver<Result<Message, ParseError>>,
    stderr: JoinHandle<bool>,
    tasks: [JoinHandle<()>; 2],
    exit: Option<Exit>,
}

impl ClaudeProcess {
    /// Starts `claude` and completes the handshake. Fails when it is missing, too old,
    /// logged out, silent past the timeout, or gone.
    ///
    /// `spawn_lock` is held only while the child is spawned. Give every caller of the program's
    /// own spawns the same one: on macOS a child forked while another is being spawned can keep
    /// its pipes open.
    pub async fn start(options: StartOptions, spawn_lock: &Mutex<()>) -> Result<Self, Error> {
        let mut process = Self::spawn(&options, spawn_lock)?;
        let timeout = options.handshake_timeout;
        match tokio::time::timeout(timeout, process.handshake(&options)).await {
            Ok(result) => result.map(|()| process),
            Err(_) => Err(Error::HandshakeTimeout),
        }
    }

    /// Queues user text, exactly as written, and returns the uuid it was sent under: the `result`
    /// that answers it lists that uuid (see [`TurnResult::answers`]). Never blocks.
    pub fn send_user(&self, text: &str) -> Result<String, Error> {
        let uuid = uuid::Uuid::new_v4().to_string();
        let line = json!({
            "type": "user",
            "uuid": uuid,
            "message": {"role": "user", "content": [{"type": "text", "text": text}]},
            "parent_tool_use_id": null,
            "client_composed": true,
        });
        self.write(&line)?;
        Ok(uuid)
    }

    /// Gives the result of the tool call `tool_use_id`, whether or not the call has arrived.
    /// Never blocks. Text queued by [`Self::send_user`] before this goes out first. Fails with
    /// [`Error::CallCancelled`] when Claude Code gave up on the call.
    pub fn answer_tool(&self, tool_use_id: &str, output: &str) -> Result<(), Error> {
        self.tools.answer(tool_use_id, output)
    }

    /// The next message. Cancel-safe: a dropped call loses nothing. After the process ends
    /// it keeps returning [`Error::Exited`].
    pub async fn next(&mut self) -> Result<Message, Error> {
        match self.recv().await {
            Ok(Ok(message)) => Ok(message),
            Ok(Err(error)) => Err(error.into()),
            Err(exit) => Err(Error::Exited { code: exit.code }),
        }
    }

    fn spawn(options: &StartOptions, spawn_lock: &Mutex<()>) -> Result<Self, Error> {
        let program = find_claude(&options.env).ok_or(Error::ExecutableNotFound)?;
        let mut command = Command::new(program);
        command
            .args(arguments(options))
            .env_clear()
            .envs(
                options
                    .env
                    .iter()
                    .filter(|(key, _)| !REMOVED.iter().any(|r| key == r))
                    .map(|(key, value)| (key, value)),
            )
            .envs(SET)
            .current_dir(&options.directory)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // A session of its own has no terminal, so nothing it runs can write to or wait on the user's.
        let mut wrapped = CommandWrap::from(command);
        wrapped.wrap(ProcessSession).wrap(KillOnDrop);
        // It guards no data, so poison is ignored.
        let alone = spawn_lock.lock().unwrap_or_else(PoisonError::into_inner);
        let spawned = wrapped.spawn();
        drop(alone);
        let mut child = spawned.map_err(Error::Spawn)?;
        let (Some(stdin), Some(stdout), Some(stderr), Some(pid)) = (
            child.stdin().take(),
            child.stdout().take(),
            child.stderr().take(),
            child.id(),
        ) else {
            return Err(Error::Spawn(io::Error::other("missing pipe or pid")));
        };
        // Refused only when this process is exiting; dropping the child then kills it.
        running::add(pid).map_err(Error::Spawn)?;
        let (lines, queued) = mpsc::unbounded_channel();
        let (sender, messages) = mpsc::unbounded_channel();
        let tools = Arc::new(Tools::new(
            options.mcp_server.clone(),
            options.tools.clone(),
            lines.clone(),
        ));
        Ok(Self {
            child: Some(child),
            pid,
            stop_grace: options.stop_grace,
            lines,
            tools: tools.clone(),
            messages,
            stderr: tokio::spawn(drain(stderr)),
            tasks: [
                tokio::spawn(read_messages(stdout, sender, tools)),
                tokio::spawn(write_lines(stdin, queued)),
            ],
            exit: None,
        })
    }

    async fn handshake(&mut self, options: &StartOptions) -> Result<(), Error> {
        let prompt = match &options.system_prompt {
            SystemPrompt::Append(text) => json!({"appendSystemPrompt": text}),
            SystemPrompt::Replace(text) => json!({"systemPrompt": [text]}),
        };
        let mut request = json!({
            "subtype": "initialize",
            "skills": [],
            "sdkMcpServers": [options.mcp_server],
        });
        if let (Some(request), Some(prompt)) = (request.as_object_mut(), prompt.as_object()) {
            request.extend(prompt.clone());
        }
        self.write(&json!({"type": "control_request", "request_id": INIT_ID, "request": request}))?;
        loop {
            match self.recv().await {
                Err(exit) if exit.unknown_option => return Err(Error::TooOld { found: None }),
                Err(exit) => return Err(Error::Exited { code: exit.code }),
                Ok(Err(error)) => return Err(error.into()),
                Ok(Ok(Message::Initialized(init))) => return check(&init),
                // Claude Code's own failure, such as an invalid setting.
                Ok(Ok(Message::Result(TurnResult::Failure { message, .. }))) => {
                    return Err(Error::Rejected(
                        message.unwrap_or_else(|| "no reason given".into()),
                    ));
                }
                // The reply carries no account: a Claude Code from before the account.
                Ok(Ok(Message::ControlResponse(reply))) if reply.request_id == INIT_ID => {
                    return Err(match reply.result {
                        Ok(()) => Error::TooOld { found: None },
                        Err(text) => Error::Rejected(text),
                    });
                }
                Ok(Ok(_)) => {}
            }
        }
    }

    fn write(&self, line: &Value) -> Result<(), Error> {
        self.lines.send(line.to_string()).map_err(|_| Error::Closed)
    }

    /// A message, or the exit once stdout has closed.
    async fn recv(&mut self) -> Result<Result<Message, ParseError>, Exit> {
        if let Some(exit) = self.exit {
            return Err(exit);
        }
        match self.messages.recv().await {
            Some(message) => {
                if let Ok(Message::Unknown(unknown)) = &message {
                    tracing::debug!(kind = %unknown.kind, subtype = ?unknown.subtype, "unknown claude message");
                }
                Ok(message)
            }
            None => Err(self.wait_exit().await),
        }
    }

    async fn wait_exit(&mut self) -> Exit {
        let code = match self.child.as_mut() {
            Some(child) => child.wait().await.ok().and_then(|s: ExitStatus| s.code()),
            None => None,
        };
        // Reaped, so the id may be reused. Before the next wait, where this may be dropped.
        running::remove(self.pid);
        let unknown_option = tokio::time::timeout(Duration::from_secs(1), &mut self.stderr)
            .await
            .is_ok_and(|seen| seen.unwrap_or(false));
        let exit = Exit {
            code,
            unknown_option,
        };
        self.exit = Some(exit);
        exit
    }
}

impl Drop for ClaudeProcess {
    /// Never blocks. `claude` gets a SIGTERM, which lets it save a login it has just refreshed
    /// (a SIGKILL in that moment loses it), and its group is killed after `stop_grace` if it has
    /// not exited. Once the exit was seen the group is reaped and its id may be reused, so it is
    /// left alone. If Miso itself ends during the grace, nothing kills the group; a `claude` waiting
    /// on a tool call still ends a few seconds after its parent. An exit that drops nothing sends the
    /// SIGTERM with [`stop_all_claude_processes`](crate::stop_all_claude_processes).
    fn drop(&mut self) {
        self.stderr.abort();
        self.tasks.iter().for_each(JoinHandle::abort);
        if self.exit.is_none()
            && let Some(child) = self.child.take()
        {
            stop(child, self.pid, self.stop_grace);
        }
    }
}

const SIGTERM: i32 = 15;
const STOP_POLL: Duration = Duration::from_millis(10);

/// Ends `child`, a process group leader that has not been seen to exit, without blocking the caller.
fn stop(child: Box<dyn ChildWrapper>, pid: u32, grace: Duration) {
    let unsignalled = running::remove(pid);
    // Reaped already, so the group's id may be reused.
    if child.id().is_none() {
        return;
    }
    if unsignalled {
        // To `claude` alone: its own children are for it to stop, and the group follows below.
        let _ = child.inner().signal(SIGTERM);
    }
    let reaper = std::thread::Builder::new()
        .name("claude-stop".into())
        .spawn(move || reap(child, pid, grace));
    if let Err(error) = reaper {
        // Without a thread the group cannot wait out the grace. The child goes with `KillOnDrop`.
        tracing::debug!(%error, "claude stop thread not started");
    }
}

/// Waits for the leader to exit or the grace to pass, kills what is left of the group, reaps it.
fn reap(mut child: Box<dyn ChildWrapper>, pid: u32, grace: Duration) {
    let deadline = Instant::now() + grace;
    while Instant::now() < deadline && !has_exited(pid) {
        std::thread::sleep(STOP_POLL);
    }
    // The leader has not been reaped, so its pid is still the id of our group and nothing else
    // can have it: the kill cannot reach another group.
    let _ = child.start_kill();
    for _ in 0..500 {
        if matches!(child.try_wait(), Ok(Some(_)) | Err(_)) {
            return;
        }
        std::thread::sleep(STOP_POLL);
    }
}

/// Whether `pid` has exited, without reaping it.
fn has_exited(pid: u32) -> bool {
    // SAFETY: `siginfo_t` is plain data that an all-zero value fits; `waitid` writes it.
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    let id: libc::id_t = pid;
    let flags = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
    // SAFETY: `info` is a valid, writable `siginfo_t`.
    let rc = unsafe { libc::waitid(libc::P_PID, id, &mut info, flags) };
    // 0 with `si_signo` set is a child that can be waited for; an error is no such child.
    rc != 0 || info.si_signo == libc::SIGCHLD
}

fn check(init: &Initialized) -> Result<(), Error> {
    let too_old = || Error::TooOld {
        found: init.version.clone(),
    };
    let version = init.version.as_deref().ok_or_else(too_old)?;
    if Version::parse(version).map_err(|_| too_old())? < MIN_VERSION {
        return Err(too_old());
    }
    match init.login {
        Login::LoggedOut => Err(Error::LoggedOut),
        Login::LoggedIn => Ok(()),
    }
}

fn arguments(options: &StartOptions) -> Vec<String> {
    let mut args: Vec<String> = [
        "--output-format=stream-json",
        "--verbose",
        "--input-format=stream-json",
        "--include-partial-messages",
        "--no-session-persistence",
        "--setting-sources=",
        "--strict-mcp-config",
        "--tools=",
        "--permission-mode=dontAsk",
        "--settings",
        r#"{"disableAllHooks":true}"#,
        "--thinking=adaptive",
        "--thinking-display=summarized",
    ]
    .map(String::from)
    .into();
    args.push(format!(
        "--allowedTools={}*",
        tool_prefix(&options.mcp_server)
    ));
    args.push(format!("--model={}", options.model));
    args.extend(
        options
            .effort
            .iter()
            .map(|effort| format!("--effort={effort}")),
    );
    args
}

/// Looks `claude` up on the PATH in `env`, never the parent's. Only absolute entries count: an empty
/// or relative one would resolve against the parent's directory.
pub fn find_claude(env: &[(OsString, OsString)]) -> Option<PathBuf> {
    let path = env.iter().rev().find(|(key, _)| key == "PATH")?;
    std::env::split_paths(&path.1)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("claude"))
        .find(|candidate| is_executable(candidate))
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// Lines of any length; serves control requests; stops at EOF, a read error or when the receiver is gone.
async fn read_messages(
    stdout: tokio::process::ChildStdout,
    sender: mpsc::UnboundedSender<Result<Message, ParseError>>,
    tools: Arc<Tools>,
) {
    let mut reader = BufReader::new(stdout);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        if !matches!(reader.read_until(b'\n', &mut buf).await, Ok(n) if n > 0) {
            return;
        }
        let line = String::from_utf8_lossy(&buf);
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        // Control traffic is served here, so it works while nobody polls `next`.
        match Message::parse(line) {
            Ok(Message::ControlRequest(request)) => tools.serve(request),
            Ok(Message::ControlCancel { request_id }) => tools.cancel_request(&request_id),
            message => {
                if sender.send(message).is_err() {
                    return;
                }
            }
        }
    }
}

async fn write_lines(
    mut stdin: tokio::process::ChildStdin,
    mut lines: mpsc::UnboundedReceiver<String>,
) {
    while let Some(mut line) = lines.recv().await {
        line.push('\n');
        if stdin.write_all(line.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
            return;
        }
    }
}

/// Reads stderr to the end and keeps nothing but whether an option was unknown.
async fn drain(mut stderr: tokio::process::ChildStderr) -> bool {
    let mut seen = false;
    let mut buf = [0u8; 4096];
    let mut tail = Vec::new();
    while let Ok(n) = stderr.read(&mut buf).await {
        if n == 0 {
            break;
        }
        tail.extend_from_slice(&buf[..n]);
        seen |= String::from_utf8_lossy(&tail).contains("unknown option");
        // Keep only enough to match a phrase split across two reads.
        let keep = tail.len().saturating_sub(32);
        tail.drain(..keep);
    }
    seen
}
