//! The Client's side of the socket: connect to the Daemon, starting it when it is not running,
//! read its messages on a thread, and write ours.
//!
//! The UI Runtime is a synchronous frame loop on a blocking thread, so the Client is blocking
//! `std` IO: one reader thread parses each line into a `ServerMessage` at the edge and feeds a
//! channel that the Runtime drains once per frame, which keeps the Agent Store a leaf. Writes go
//! straight to the socket from the caller. No tokio runtime is needed, and none is entered from
//! the frame loop.
//!
//! `Client::connect` is only the connection; `connect_greeted` adds the `hello` and the version
//! check. `ReconnectingClient` wraps a greeted `Client` and keeps the Client's Session across a
//! dropped socket (US-6); the Agent Store's use of it layers on top (`app::remote` connects it).

use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use crate::daemon::SOCKET_FILE;
use crate::fs_private::runtime_dir;
use crate::protocol::{ClientMessage, Fault, Incoming, MAX_LINE_BYTES, ServerMessage, Snapshot};

/// How long a connect attempt waits before the next, while the Daemon comes up.
const RETRY_INTERVAL: Duration = Duration::from_millis(25);
/// How long `Client::connect` waits for a Daemon it started.
pub const START_PATIENCE: Duration = Duration::from_secs(10);
/// How long the Daemon has to answer one call that is not the first `hello`.
pub(crate) const CALL_PATIENCE: Duration = Duration::from_secs(10);

/// Where the Daemon listens for the current user.
pub fn socket_path() -> PathBuf {
    runtime_dir().join(SOCKET_FILE)
}

/// Starts the Daemon. Replaced in tests.
pub trait Launcher {
    fn launch(&self) -> io::Result<()>;
}

/// Runs this executable as `miso daemon`, detached: its own session, so closing the Client's
/// terminal does not hang it up, no stdio, and from `/`, so it holds no Client's directory.
pub struct DetachedDaemon;

impl Launcher for DetachedDaemon {
    fn launch(&self) -> io::Result<()> {
        let mut command = Command::new(std::env::current_exe()?);
        command
            .arg("daemon")
            .current_dir("/")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = detach(&mut command).spawn()?;
        // The Daemon outlives this wait only if it never exits first; reaping it keeps a zombie
        // from sitting in the process table while the Client runs.
        thread::spawn(move || child.wait());
        Ok(())
    }
}

/// Makes `command` start in a session of its own, with no controlling terminal.
fn detach(command: &mut Command) -> &mut Command {
    // SAFETY: `setsid` takes no arguments, touches no memory and is async-signal-safe, which is
    // all `pre_exec` allows between fork and exec.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        })
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConnectError {
    #[error("could not connect to the daemon at {path}: {source}")]
    Io { path: PathBuf, source: io::Error },
    #[error("could not start the daemon: {0}")]
    Launch(io::Error),
    #[error("the daemon did not start listening at {path} within {waited:?}; see its log at {log}")]
    NotStarted {
        path: PathBuf,
        waited: Duration,
        log: PathBuf,
    },
    #[error("hello failed: {0}")]
    Hello(String),
    /// A reconnect found a Daemon of another build: a newer Miso replaced it. The caller stops
    /// retrying, so two builds never take turns killing each other's Daemon.
    #[error("Miso was upgraded; restart")]
    Upgraded,
    #[error("could not stop the daemon (pid {pid}): {source}")]
    Stop { pid: u32, source: io::Error },
    #[error("the daemon (pid {pid}) still holds its lock after SIGKILL")]
    NotStopped { pid: u32 },
    #[error("the daemon started in place of the old one is still build {daemon_build}")]
    StillMismatched { daemon_build: String },
}

/// What the reader thread hands the Runtime.
#[derive(Debug)]
pub enum Inbound {
    Message(ServerMessage),
    /// A line that was not a valid message; the stream stays open.
    Malformed(Fault),
    /// The stream ended, with the error that ended it, if any. Nothing follows. A
    /// `ReconnectingClient` never reports it: it reports `Reconnecting` and goes on.
    Disconnected(Option<io::Error>),
    /// The socket dropped and a `ReconnectingClient` is dialling again. Requests sent meanwhile
    /// are held and sent once it is back.
    Reconnecting,
    /// The socket is back. The snapshot is the Client's root attached again (`None` when it had
    /// none), to fold in place of what it held. Every unanswered request has been sent again with
    /// its Request Id, and any other unanswered call is void: ask again.
    Reconnected(Option<Box<Snapshot>>),
    /// A reconnect found a Daemon of another build. The Client has stopped retrying and sends
    /// nothing more; the UI tells the user to restart.
    Upgraded,
    /// A reconnect found no Daemon listening, or reached one that would not seat the Client on
    /// its Session again (for example `NotFound` once a turnless Session is gone). The Client
    /// has stopped retrying.
    Lost(String),
}

/// A connection to the Daemon.
pub struct Client {
    writer: UnixStream,
    inbox: Receiver<Inbound>,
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
                Ok(client) => return Ok(client),
                Err(ConnectError::Io { source, .. }) if daemon_not_running(&source) => {}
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
                    log: crate::config::log_path(),
                });
            }
            thread::sleep(RETRY_INTERVAL);
        }
    }

    /// Connects to the Daemon at `socket` once, starting nothing.
    pub(crate) fn dial(socket: &Path) -> Result<Self, ConnectError> {
        UnixStream::connect(socket)
            .and_then(Self::from_stream)
            .map_err(|source| ConnectError::Io {
                path: socket.to_path_buf(),
                source,
            })
    }

    fn from_stream(stream: UnixStream) -> io::Result<Self> {
        let reader = stream.try_clone()?;
        let (inbox_tx, inbox) = mpsc::channel();
        thread::Builder::new()
            .name("miso-client-reader".into())
            .spawn(move || read_messages(reader, &inbox_tx))?;
        Ok(Self {
            writer: stream,
            inbox,
        })
    }

    /// Writes `message` as one line.
    pub fn send(&mut self, message: &ClientMessage) -> io::Result<()> {
        write_line(&mut self.writer, message)
    }

    /// What has arrived since the last call, without waiting: the Runtime's per-frame drain.
    #[cfg(test)]
    pub fn drain(&self) -> impl Iterator<Item = Inbound> + '_ {
        self.inbox.try_iter()
    }
}

impl Drop for Client {
    /// Closes the socket, which ends the reader thread and tells the Daemon this Client left.
    fn drop(&mut self) {
        let _ = self.writer.shutdown(std::net::Shutdown::Both);
    }
}

/// Writes `message` as one line.
fn write_line(writer: &mut impl Write, message: &ClientMessage) -> io::Result<()> {
    let mut line = serde_json::to_vec(message).map_err(io::Error::other)?;
    line.push(b'\n');
    writer.write_all(&line)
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

pub mod hello;
pub mod reconnect;
#[cfg(test)]
mod tests;
