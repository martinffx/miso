//! The Client's side of the socket: connect to the Daemon, starting it when it is not running,
//! read its messages on a thread, and write ours.
//!
//! The UI Runtime is a synchronous frame loop on a blocking thread, so the Client is blocking
//! `std` IO: one reader thread parses each line into a `ServerMessage` at the edge and feeds a
//! channel that the Runtime drains once per frame, which keeps the Agent Store a leaf. Writes go
//! straight to the socket from the caller. No tokio runtime is needed, and none is entered from
//! the frame loop.
//!
//! `Client::connect` is only the connection; `hello` adds the `hello` and what the versions mean,
//! and `open_session` adds the Session: the one path a Client takes to a Daemon, at startup and
//! again when the connection drops: the TUI tries once (`app::remote` connects it, under the
//! Agent Store), and `miso -p` and `miso acp` retry for 60 seconds (`reopen`).
//! `open_session_if_running` and `open_session_on_stream` are the same path without a launch, so a
//! caller can host a Server in process instead. `hello_if_running` greets a Daemon and stops
//! there, for a caller that only asks whether one is up; `start_daemon` starts one without opening
//! a Session. A Daemon is stopped, never launched, by `shutdown_daemon` and `stop_daemon` (any
//! version) and by `stop_if_too_old` (only one this build cannot talk to).

use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use uuid::Uuid;

use self::hello::{Standing, Started, StopOutcome, Target};
use crate::follow::{Assembling, Assembly, Gap};
use crate::protocol::{
    AttachParams, ClientCall, ClientMessage, Fault, HelloResult, Incoming, MAX_LINE_BYTES,
    OpenParams, OpenStart, Opened, RpcError, ServerError, ServerMessage, ServerResult,
    SessionEntry, SessionsParams, ShutdownParams, Snapshot, TurnRange, TurnsParams, Update,
};
use crate::window::{Attached, OPENING_TURNS};
use miso_core::fs_private::runtime_dir;
use miso_core::types::LiveChange;
use semver::Version;

/// The Daemon's socket, in the runtime directory.
pub const SOCKET_FILE: &str = "daemon.sock";
/// How long a connect attempt waits before the next, while the Daemon comes up.
const RETRY_INTERVAL: Duration = Duration::from_millis(25);
/// How long `Client::connect` waits for a Daemon it started.
pub(crate) const START_PATIENCE: Duration = Duration::from_secs(10);
/// How long the Daemon has to answer one call that is not the first `hello`.
const CALL_PATIENCE: Duration = Duration::from_secs(10);
/// How long one write to the socket may wait for the Daemon to read. The bound is on each write
/// syscall (`SO_SNDTIMEO`), not on the message. A send to a Daemon that stopped reading takes up
/// to twice this, about 5 s: one write fills the buffer and a second finds it still full. A
/// Daemon that reads very slowly can make a send take longer.
const WRITE_TIMEOUT: Duration = Duration::from_millis(2500);

/// Where the Daemon listens for the current user.
pub(crate) fn socket_path() -> PathBuf {
    runtime_dir().join(SOCKET_FILE)
}

/// Starts the Daemon. Replaced in tests.
pub trait Launcher {
    fn launch(&self) -> io::Result<()>;
}

/// Runs the `miso` at this path, the one recorded at startup (`miso_core::build::Build`), as
/// `miso daemon`, detached: its own session, so closing the Client's terminal does not hang it up,
/// no stdio, and from `/`, so it holds no Client's directory.
pub struct DetachedDaemon(pub PathBuf);

impl Launcher for DetachedDaemon {
    fn launch(&self) -> io::Result<()> {
        let mut command = Command::new(&self.0);
        command
            .arg("daemon")
            .current_dir("/")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // SAFETY: `setsid` takes no arguments, touches no memory and is async-signal-safe, which
        // is all `pre_exec` allows between fork and exec.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = command.spawn()?;
        // The Daemon outlives this wait only if it never exits first; reaping it keeps a zombie
        // from sitting in the process table while the Client runs. An exec ends the reaper, so
        // after a relaunch the Daemon may stay a zombie until the TUI quits.
        thread::spawn(move || child.wait());
        Ok(())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConnectError {
    #[error("could not connect to the daemon at {path}: {source}")]
    Io { path: PathBuf, source: io::Error },
    #[error("could not start the daemon: {0}")]
    Launch(io::Error),
    #[error("could not use the stream: {0}")]
    Stream(io::Error),
    #[error("the daemon did not start listening at {path} within {waited:?}; see its log at {log}")]
    NotStarted {
        path: PathBuf,
        waited: Duration,
        log: PathBuf,
    },
    /// The Daemon closed the connection or did not answer, as one that stops does: not a refusal,
    /// so asking again may work.
    #[error("{0}")]
    Lost(String),
    /// The Daemon said the user stopped it (`miso stop`), so this asks no other.
    #[error("the daemon was stopped")]
    Stopped,
    #[error("hello failed: {0}")]
    Hello(String),
    #[error("could not open the session: {0}")]
    Open(String),
    /// The Daemon holds no such Session: the `open` named one it cannot find.
    #[error("could not open the session: {0}")]
    NotFound(String),
    #[error("could not list the sessions: {0}")]
    Sessions(String),
    /// The Daemon answered `sessions` with `method not found`: it predates the call.
    #[error("run /restart in miso to update the daemon")]
    SessionsUnsupported,
    /// The Daemon could not read an `open` of an empty Session: it predates that start.
    #[error("run /restart in miso to update the daemon")]
    EmptyUnsupported,
    /// The Daemon is older than the oldest this build supports. `miso` in a terminal offers to
    /// restart it.
    #[error("the daemon is too old for this miso; run miso in a terminal to restart it")]
    DaemonTooOld,
    /// This build is older than the oldest the Daemon supports.
    #[error("this miso is too old for the running daemon; update miso")]
    ClientTooOld,
}

/// What the reader thread hands the Runtime.
#[derive(Debug)]
pub enum Inbound {
    Message(ServerMessage),
    /// A line that was not a valid message; the stream stays open.
    Malformed(Fault),
    /// The stream ended, with the error that ended it, if any. Nothing follows.
    Disconnected(Option<io::Error>),
}

/// The write end of the socket. Dropping it closes the connection: that ends the reader thread
/// and tells the Daemon this Client left.
struct Socket {
    stream: UnixStream,
    /// The longest line the Daemon reads.
    max_line: usize,
}

impl Socket {
    /// Writes `message` as one line. A failed write closes the connection, because a half-written
    /// line cannot be continued: the reader thread then reports `Disconnected`. A message that
    /// cannot be serialised, or is over the line limit, writes nothing and leaves the connection
    /// open.
    fn write_line(&mut self, message: &ClientMessage) -> io::Result<()> {
        let mut line = serde_json::to_vec(message).map_err(io::Error::other)?;
        if line.len() > self.max_line {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the message is over the line limit",
            ));
        }
        line.push(b'\n');
        let written = self.stream.write_all(&line);
        if written.is_err() {
            let _ = self.stream.shutdown(std::net::Shutdown::Both);
        }
        written
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }
}

/// A connection to the Daemon.
pub struct Client {
    writer: Socket,
    inbox: Receiver<Inbound>,
    /// What arrived while `attach` put the root together, and is still to be read.
    earlier: Mutex<VecDeque<Inbound>>,
}

/// Whether a failed connect means no Daemon is listening, as against a real error.
fn daemon_not_running(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
    )
}

impl Client {
    /// Connects to the Daemon at `socket`. When none is listening, starts one through `launcher`
    /// (once) and tries again until `patience` has passed.
    pub fn connect(
        socket: &Path,
        launcher: &dyn Launcher,
        patience: Duration,
    ) -> Result<Self, ConnectError> {
        let started = Instant::now();
        let mut launched = false;
        loop {
            match Self::dial(socket) {
                Ok(Some(client)) => return Ok(client),
                Ok(None) => {}
                Err(error) => return Err(error),
            }
            if !launched {
                launcher.launch().map_err(ConnectError::Launch)?;
                launched = true;
            }
            if started.elapsed() >= patience {
                return Err(ConnectError::NotStarted {
                    path: socket.to_path_buf(),
                    waited: patience,
                    log: miso_core::config::log_path(),
                });
            }
            thread::sleep(RETRY_INTERVAL);
        }
    }

    /// Connects to the Daemon at `socket` once, starting nothing: `None` when none is listening,
    /// because the socket is missing or refuses the connection. Any other failure is an error.
    fn dial(socket: &Path) -> Result<Option<Self>, ConnectError> {
        let at_socket = |source| ConnectError::Io {
            path: socket.to_path_buf(),
            source,
        };
        match UnixStream::connect(socket) {
            Ok(stream) => Self::from_stream(stream).map(Some).map_err(at_socket),
            Err(source) if daemon_not_running(&source) => Ok(None),
            Err(source) => Err(at_socket(source)),
        }
    }

    fn from_stream(stream: UnixStream) -> io::Result<Self> {
        Self::with_write_timeout(stream, WRITE_TIMEOUT)
    }

    fn with_write_timeout(stream: UnixStream, timeout: Duration) -> io::Result<Self> {
        Self::with_limits(stream, timeout, MAX_LINE_BYTES)
    }

    fn with_limits(stream: UnixStream, timeout: Duration, max_line: usize) -> io::Result<Self> {
        // macOS refuses options on a socket the Daemon has already closed. Nothing can block on
        // such a socket, and failing here would hide the close from the connect that retries it.
        match stream.set_write_timeout(Some(timeout)) {
            Err(error) if error.raw_os_error() != Some(libc::EINVAL) => return Err(error),
            _ => {}
        }
        let reader = stream.try_clone()?;
        let (inbox_tx, inbox) = mpsc::channel();
        thread::Builder::new()
            .name("miso-client-reader".into())
            .spawn(move || read_messages(reader, &inbox_tx))?;
        Ok(Self {
            writer: Socket { stream, max_line },
            inbox,
            earlier: Mutex::default(),
        })
    }

    /// Writes `message` as one line. A failed write closes the connection.
    pub fn send(&mut self, message: &ClientMessage) -> io::Result<()> {
        self.writer.write_line(message)
    }

    /// Splits the connection so one thread can wait for messages while others send. `drain` and
    /// the Drop-closes behaviour of an unsplit Client are unchanged.
    pub fn split(self) -> (Sending, Receiving) {
        (
            Sending(Arc::new(Mutex::new(self.writer))),
            Receiving {
                earlier: self
                    .earlier
                    .into_inner()
                    .unwrap_or_else(PoisonError::into_inner),
                inbox: self.inbox,
            },
        )
    }

    /// What has arrived since the last call, without waiting: the Runtime's per-frame drain.
    pub fn drain(&self) -> impl Iterator<Item = Inbound> + '_ {
        let earlier =
            std::mem::take(&mut *self.earlier.lock().unwrap_or_else(PoisonError::into_inner));
        earlier.into_iter().chain(self.inbox.try_iter())
    }
}

/// Refuses to start a Daemon: `shutdown_daemon` only ever talks to one that is running.
struct NoLaunch;

impl Launcher for NoLaunch {
    fn launch(&self) -> io::Result<()> {
        Err(io::ErrorKind::NotFound.into())
    }
}

/// Asks the running Daemon to shut down, as `/restart` does, and never starts one. It does so
/// whatever the Daemon's version: replacing one this build cannot talk to starts with stopping it.
pub fn shutdown_daemon(version: Version) -> Result<(), ConnectError> {
    shutdown_daemon_at(&Target::current(version, Arc::new(NoLaunch)))
}

fn shutdown_daemon_at(target: &Target) -> Result<(), ConnectError> {
    let (client, _) = Client::connect_hello(target)?;
    client.shut_down()
}

/// Stops the running Daemon deliberately, as `miso stop` does, and never starts one. It does so
/// whatever the Daemon's version and judges no version, and returns once the Daemon has closed the
/// connection. `NotRunning` when nothing answers.
pub fn stop_daemon(version: Version) -> Result<StopOutcome, ConnectError> {
    stop_daemon_at(&Target::current(version, Arc::new(NoLaunch)))
}

fn stop_daemon_at(target: &Target) -> Result<StopOutcome, ConnectError> {
    Client::stop_daemon(target)
}

/// Greets the running Daemon, and never starts one: `None` when nothing answers, which includes a
/// Daemon that holds the Instance Lock and has not bound its socket yet. It judges no version.
pub fn hello_if_running(version: Version) -> Result<Option<HelloResult>, ConnectError> {
    hello_if_running_at(&Target::current(version, Arc::new(NoLaunch)))
}

fn hello_if_running_at(target: &Target) -> Result<Option<HelloResult>, ConnectError> {
    Client::hello_if_running(target)
}

/// Connects to the Daemon, starting one when none is running, and greets it without opening a
/// Session or judging its version. It says whether this call launched it. `exe` is the recorded
/// path of this binary, which a Daemon is started from.
pub fn start_daemon(
    version: Version,
    exe: PathBuf,
) -> Result<(Started, HelloResult), ConnectError> {
    start_daemon_at(&Target::current(version, Arc::new(DetachedDaemon(exe))))
}

fn start_daemon_at(target: &Target) -> Result<(Started, HelloResult), ConnectError> {
    Client::start_daemon(target)
}

/// A Client with its Session open and attached: `S` is what it attached with, the whole root for
/// a Client that keeps whole Sessions and `Attached` for one that keeps Windows.
pub struct Seated<S = Box<Snapshot>> {
    pub client: Client,
    pub standing: Standing,
    /// The Daemon's own build version from its `hello`.
    pub daemon_version: Version,
    pub opened: Opened,
    /// The Session as the Daemon holds it now: what the Client folds updates onto.
    pub snapshot: S,
}

impl Client {
    /// Connects to the Daemon at `target` as at startup (starting one when none is listening),
    /// greets it, opens the Session `open` names and attaches to it.
    pub fn open_session(target: &Target, open: &OpenParams) -> Result<Seated, ConnectError> {
        let (client, standing, daemon_version) = Self::connect_greeted_with_version(target)?;
        Self::seat(client, standing, daemon_version, open, false)
    }

    /// `open_session` for a Client that holds a Window of each Session: it asks for the root's
    /// last turns only. It advertises review support, as it renders the complete plan.
    pub fn open_window(
        target: &Target,
        open: &OpenParams,
    ) -> Result<Seated<Attached>, ConnectError> {
        let (mut client, standing, daemon_version) = Self::connect_greeted_with_version(target)?;
        let opened = client.opened(open)?;
        let snapshot = client.attach_window(AttachParams {
            plan_reviews: true,
            session_id: opened.session_id,
        })?;
        Ok(Seated {
            client,
            standing,
            daemon_version,
            opened,
            snapshot,
        })
    }

    /// Attaches to `params.session_id` and asks for its last turns. Of what arrives meanwhile, the
    /// root's changes are in the reply; the rest is kept for `drain`.
    pub fn attach_window(&mut self, params: AttachParams) -> Result<Attached, ConnectError> {
        'attach: loop {
            let ServerResult::Snapshot(attached) = self.call(ClientCall::Attach(params.clone()))?
            else {
                return Err(ConnectError::Open(
                    "the daemon answered attach with something else".into(),
                ));
            };
            let root = attached.session.id();
            let id = Uuid::new_v4();
            let call = ClientCall::Turns(TurnsParams {
                session_id: root,
                range: TurnRange::Last { n: OPENING_TURNS },
            });
            self.send(&ClientMessage { id, call }).map_err(unsent)?;
            let deadline = Instant::now() + CALL_PATIENCE;
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                let arrived = match self.inbox.recv_timeout(left) {
                    Ok(Inbound::Message(ServerMessage::Result {
                        id: answered,
                        result: ServerResult::Turns(turns),
                    })) if answered == id => {
                        return Ok(Attached {
                            snapshot: attached,
                            turns: *turns,
                        });
                    }
                    Ok(Inbound::Message(ServerMessage::Error {
                        id: Some(answered),
                        error,
                    })) if answered == id => return Err(ConnectError::Open(error.to_string())),
                    Ok(Inbound::Malformed(fault)) if fault.id == Some(id) => {
                        return Err(ConnectError::Open(fault.to_string()));
                    }
                    // The user stopped it: connecting again would start it.
                    Ok(Inbound::Message(ServerMessage::DaemonStopped)) => {
                        return Err(ConnectError::Stopped);
                    }
                    Ok(Inbound::Disconnected(_)) | Err(RecvTimeoutError::Disconnected) => {
                        return Err(ConnectError::Lost("lost the daemon".into()));
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        return Err(ConnectError::Lost("the daemon did not answer".into()));
                    }
                    Ok(arrived) => arrived,
                };
                if let Inbound::Message(ServerMessage::SessionUpdate { session_id, update }) =
                    &arrived
                    && *session_id == root
                {
                    match update {
                        Update::Lagged => continue 'attach,
                        Update::Closed => {
                            return Err(ConnectError::Open(Gap::Closed.to_string()));
                        }
                        Update::Live {
                            change: LiveChange::ChildStarted { .. } | LiveChange::ChildEnded { .. },
                            ..
                        } => {}
                        Update::Committed { .. } | Update::Delta { .. } | Update::Live { .. } => {
                            continue;
                        }
                    }
                }
                self.earlier
                    .get_mut()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push_back(arrived);
            }
        }
    }

    /// The stored root Sessions of `cwd`, or of every Project without one, newest first: connects
    /// to the Daemon at `target` (starting one when none is listening), greets it, asks, and
    /// closes. No Session is opened.
    pub fn list_sessions(
        target: &Target,
        cwd: Option<PathBuf>,
    ) -> Result<Vec<SessionEntry>, ConnectError> {
        let (mut client, _) = Self::connect_greeted(target)?;
        // `ask` also fails for a Daemon that was lost or did not answer.
        let answer = client
            .ask(ClientCall::Sessions(SessionsParams { cwd }))
            .map_err(|error| match error {
                ConnectError::Open(reason) | ConnectError::Lost(reason) => {
                    ConnectError::Sessions(reason)
                }
                other => other,
            })?;
        match answer {
            Ok(ServerResult::Sessions(sessions)) => Ok(sessions),
            Ok(_) => Err(ConnectError::Sessions(
                "the daemon answered sessions with something else".into(),
            )),
            Err(RpcError::MethodNotFound(_)) => Err(ConnectError::SessionsUnsupported),
            Err(error) => Err(ConnectError::Sessions(error.to_string())),
        }
    }

    /// As `call` with an `open`, telling apart a Daemon that cannot read the start of one.
    fn call_open(&mut self, open: OpenParams) -> Result<ServerResult, ConnectError> {
        let empty = matches!(open.start, OpenStart::Empty { .. });
        self.ask(ClientCall::Open(open))?
            .map_err(|error| match error {
                RpcError::InvalidParams(_) if empty => ConnectError::EmptyUnsupported,
                other => refusal(other),
            })
    }

    /// Sends a setup call and waits for its answer. A refusal is `NotFound` for a missing Session
    /// and `Open` otherwise.
    ///
    /// Drops unrelated messages while waiting. If already attached, reattach and take the fresh
    /// Snapshot before reading updates again.
    pub fn call(&mut self, call: ClientCall) -> Result<ServerResult, ConnectError> {
        self.ask(call)?.map_err(refusal)
    }

    /// Asks a greeted Daemon to shut down and waits until it closes the connection, which it does
    /// by exiting: a connect after this does not reach it.
    fn shut_down(mut self) -> Result<(), ConnectError> {
        let ServerResult::Shutdown = self.call(ClientCall::Shutdown(ShutdownParams::default()))?
        else {
            return Err(ConnectError::Open(
                "the daemon answered shutdown with something else".into(),
            ));
        };
        self.wait_for_close(CALL_PATIENCE)
    }

    /// Asks a greeted Daemon to stop deliberately, whatever its version, and waits until it closes
    /// the connection. A Daemon that knows the deliberate stop answers `Stopping` with the count
    /// of unfinished work; an older one answers a plain `Shutdown`, and the count is unknown.
    /// `patience` is how long it has to close.
    pub(super) fn stop_deliberately(
        mut self,
        patience: Duration,
    ) -> Result<StopOutcome, ConnectError> {
        let call = ClientCall::Shutdown(ShutdownParams { deliberate: true });
        let unfinished = match self.call(call)? {
            ServerResult::Stopping { unfinished } => Some(unfinished),
            ServerResult::Shutdown => None,
            _ => {
                return Err(ConnectError::Open(
                    "the daemon answered shutdown with something else".into(),
                ));
            }
        };
        self.wait_for_close(patience)?;
        Ok(StopOutcome::Stopped { unfinished })
    }

    /// Waits until the Daemon closes the connection it stopped on, which it does by exiting, so a
    /// connect after this does not reach it. `patience` is how long it has to go.
    pub(super) fn wait_for_close(self, patience: Duration) -> Result<(), ConnectError> {
        let deadline = Instant::now() + patience;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.inbox.recv_timeout(left) {
                Ok(Inbound::Disconnected(_)) | Err(RecvTimeoutError::Disconnected) => return Ok(()),
                Err(RecvTimeoutError::Timeout) => {
                    return Err(ConnectError::Open("the daemon did not stop".into()));
                }
                Ok(_) => {}
            }
        }
    }

    /// Like `call`, but keeps a refusal as the inner error. An unreadable reply fails at once
    /// with `Open`, a Daemon that is gone or silent with `Lost`, and one that says the user
    /// stopped it with `Stopped`.
    fn ask(&mut self, call: ClientCall) -> Result<Result<ServerResult, RpcError>, ConnectError> {
        let id = Uuid::new_v4();
        self.send(&ClientMessage { id, call }).map_err(unsent)?;
        let deadline = Instant::now() + CALL_PATIENCE;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.inbox.recv_timeout(left) {
                Ok(Inbound::Message(ServerMessage::Result {
                    id: answered,
                    result,
                })) if answered == id => return Ok(Ok(result)),
                Ok(Inbound::Message(ServerMessage::Error {
                    id: Some(answered),
                    error,
                })) if answered == id => return Ok(Err(error)),
                Ok(Inbound::Malformed(fault)) if fault.id == Some(id) => {
                    return Err(ConnectError::Open(fault.to_string()));
                }
                Ok(Inbound::Message(ServerMessage::DaemonStopped)) => {
                    return Err(ConnectError::Stopped);
                }
                Ok(Inbound::Disconnected(_)) | Err(RecvTimeoutError::Disconnected) => {
                    return Err(ConnectError::Lost("lost the daemon".into()));
                }
                Err(RecvTimeoutError::Timeout) => {
                    return Err(ConnectError::Lost("the daemon did not answer".into()));
                }
                Ok(_) => {}
            }
        }
    }

    /// Attaches to `params.session_id` and asks for its turns until the root is whole. The
    /// Snapshot lists its Subagents without their Sessions. What arrived meanwhile and is not
    /// the root's turns is kept for `drain` and `split`.
    pub fn attach(&mut self, params: AttachParams) -> Result<Box<Snapshot>, ConnectError> {
        'attach: loop {
            let ServerResult::Snapshot(attached) = self.call(ClientCall::Attach(params.clone()))?
            else {
                return Err(ConnectError::Open(
                    "the daemon answered attach with something else".into(),
                ));
            };
            let (mut assembly, call) = Assembly::new(attached);
            let mut outgoing = Some(call);
            let mut deadline = Instant::now();
            loop {
                if let Some(call) = outgoing.take() {
                    self.send(&call).map_err(unsent)?;
                    deadline = Instant::now() + CALL_PATIENCE;
                }
                let left = deadline.saturating_duration_since(Instant::now());
                match self.inbox.recv_timeout(left) {
                    Ok(Inbound::Message(ServerMessage::SessionUpdate { session_id, update })) => {
                        match assembly.apply(session_id, update) {
                            Ok(()) => {}
                            Err(Gap::Closed) => {
                                return Err(ConnectError::Open(Gap::Closed.to_string()));
                            }
                            Err(Gap::Lagged | Gap::Fold(_)) => continue 'attach,
                        }
                    }
                    Ok(Inbound::Message(ServerMessage::Result {
                        id,
                        result: ServerResult::Turns(reply),
                    })) => match assembly.answered(id, *reply) {
                        Some(Assembling::Ask(call)) => outgoing = Some(call),
                        Some(Assembling::Done { snapshot, later }) => {
                            self.earlier
                                .get_mut()
                                .unwrap_or_else(PoisonError::into_inner)
                                .extend(later.into_iter().map(|(session_id, update)| {
                                    Inbound::Message(ServerMessage::SessionUpdate {
                                        session_id,
                                        update,
                                    })
                                }));
                            return Ok(snapshot);
                        }
                        None => {}
                    },
                    Ok(Inbound::Message(ServerMessage::Error {
                        id: Some(id),
                        error,
                    })) if id == assembly.asked() => match assembly.refused(&error) {
                        Some(call) => outgoing = Some(call),
                        None => return Err(ConnectError::Open(error.to_string())),
                    },
                    Ok(Inbound::Malformed(fault)) if fault.id == Some(assembly.asked()) => {
                        return Err(ConnectError::Open(fault.to_string()));
                    }
                    // The user stopped it: connecting again would start it.
                    Ok(Inbound::Message(ServerMessage::DaemonStopped)) => {
                        return Err(ConnectError::Stopped);
                    }
                    Ok(Inbound::Disconnected(_)) | Err(RecvTimeoutError::Disconnected) => {
                        return Err(ConnectError::Lost("lost the daemon".into()));
                    }
                    Err(RecvTimeoutError::Timeout) => {
                        return Err(ConnectError::Lost("the daemon did not answer".into()));
                    }
                    Ok(other) => self
                        .earlier
                        .get_mut()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push_back(other),
                }
            }
        }
    }
}

/// A call that could not be written.
fn unsent(error: io::Error) -> ConnectError {
    match error.kind() {
        // Nothing was written: the call itself cannot be sent.
        io::ErrorKind::InvalidInput => ConnectError::Open(error.to_string()),
        _ => ConnectError::Lost(error.to_string()),
    }
}

/// A setup call the Daemon refused.
fn refusal(error: RpcError) -> ConnectError {
    match error {
        RpcError::Server(ServerError::NotFound { message }) => ConnectError::NotFound(message),
        other => ConnectError::Open(other.to_string()),
    }
}

/// The sending half of a split `Client`. Clones share one connection and write whole lines: the
/// socket closes when the last clone drops, whether or not the `Receiving` half is still waiting.
#[derive(Clone)]
pub struct Sending(Arc<Mutex<Socket>>);

impl Sending {
    /// Writes `message` as one line. Sending after the `Receiving` half is gone still works. A
    /// failed write closes the connection.
    pub fn send(&self, message: &ClientMessage) -> io::Result<()> {
        let mut socket = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        socket.write_line(message)
    }
}

/// The receiving half of a split `Client`: one thread blocks on it while others send.
pub struct Receiving {
    earlier: VecDeque<Inbound>,
    inbox: Receiver<Inbound>,
}

impl Receiving {
    /// Waits for the next message. Messages that arrived before the connection ended come first, in
    /// order, then `Disconnected` once, then `None` for good. The connection ends when the Daemon
    /// closes it or the last `Sending` clone drops, which wakes a waiting caller.
    pub fn recv(&mut self) -> Option<Inbound> {
        self.earlier.pop_front().or_else(|| self.inbox.recv().ok())
    }
}

/// Parses each line of `stream` into `Inbound` until the stream ends or the Runtime drops its
/// side. A line over `MAX_LINE_BYTES` or not UTF-8 ends the stream, as on the server.
fn read_messages(stream: UnixStream, inbox: &Sender<Inbound>) {
    let mut lines = BufReader::new(stream);
    let ended = loop {
        let inbound = match read_line(&mut lines) {
            Ok(Some(line)) => match ServerMessage::parse(&line) {
                Ok(message) => Inbound::Message(message),
                Err(fault) => Inbound::Malformed(fault),
            },
            Ok(None) => break None,
            Err(error) => break Some(error),
        };
        if inbox.send(inbound).is_err() {
            return;
        }
    };
    let _ = inbox.send(Inbound::Disconnected(ended));
}

/// The next line without its terminator, or `None` at the end of the stream. A last line with no
/// newline was cut off, so it is dropped.
fn read_line(reader: &mut impl BufRead) -> io::Result<Option<String>> {
    let mut bytes = Vec::new();
    let read = reader
        .by_ref()
        .take(MAX_LINE_BYTES as u64 + 1)
        .read_until(b'\n', &mut bytes)?;
    if read == 0 || bytes.last() != Some(&b'\n') {
        return if bytes.len() > MAX_LINE_BYTES {
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "line over the length limit",
            ))
        } else {
            Ok(None)
        };
    }
    bytes.pop();
    if bytes.last() == Some(&b'\r') {
        bytes.pop();
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

pub(crate) mod hello;
pub(crate) mod reopen;
#[cfg(test)]
mod tests;
