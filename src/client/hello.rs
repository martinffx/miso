//! The Client's `hello` and the version check that goes with it (US-4).
//!
//! `hello` carries the build id and the Daemon answers with its own, or refuses with the id and
//! pid of the Daemon it is. On a Client's first connect a refusal means the Daemon is older than
//! this Client: stop it, wait until it has let go of the instance lock, start our own and greet
//! that. A Daemon that closes the connection before it answers is one that was idling out as we
//! connected, so a first connect treats it as not running and starts over. On a reconnect the Daemon was replaced by a newer Miso's, and taking it back would start
//! two builds killing each other's Daemon, so the Client stops with `ConnectError::Upgraded`
//! instead.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::RecvTimeoutError;
use std::thread;
use std::time::{Duration, Instant};

use uuid::Uuid;

use super::{Client, ConnectError, Inbound, Launcher, START_PATIENCE};
use crate::fs_private::flock_exclusive;
use crate::protocol::{
    BUILD_ID, ClientCall, ClientMessage, HelloParams, HelloResult, RpcError, ServerError,
    ServerMessage, ServerResult,
};

/// How long a Daemon gets to exit on SIGTERM before it is killed.
pub const KILL_AFTER: Duration = Duration::from_secs(5);
/// How long the Daemon has to answer `hello`.
const HELLO_PATIENCE: Duration = Duration::from_secs(10);
/// How long the lock wait sleeps between tries.
const LOCK_POLL: Duration = Duration::from_millis(25);

/// Whether this connect is the Client's first, or a reconnect after the connection dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connecting {
    First,
    Reconnect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    Term,
    Kill,
}

/// Sends a signal to a Daemon by pid. Replaced in tests.
pub trait Signaller {
    fn signal(&self, pid: u32, signal: Signal) -> io::Result<()>;
}

/// Signals real processes.
pub struct OsSignals;

impl Signaller for OsSignals {
    fn signal(&self, pid: u32, signal: Signal) -> io::Result<()> {
        // The pid came off the wire. 0 and 1 would signal a whole group or init, and a value
        // past `i32::MAX` would wrap to a negative group.
        let pid = i32::try_from(pid)
            .ok()
            .filter(|pid| *pid > 1)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not a daemon pid"))?;
        let number = match signal {
            Signal::Term => libc::SIGTERM,
            Signal::Kill => libc::SIGKILL,
        };
        // SAFETY: `kill` takes two integers and touches no memory.
        if unsafe { libc::kill(pid, number) } == 0 {
            return Ok(());
        }
        match io::Error::last_os_error() {
            // Already gone; the lock wait that follows says whether it let go.
            error if error.raw_os_error() == Some(libc::ESRCH) => Ok(()),
            error => Err(error),
        }
    }
}

/// Where the Daemon is and how to start and stop it.
pub struct Target<'a> {
    pub socket: PathBuf,
    /// The Daemon's instance lock, free once no Daemon runs.
    pub lock: PathBuf,
    pub launcher: &'a dyn Launcher,
    pub signaller: &'a dyn Signaller,
    /// How long a Daemon this Client starts gets to listen, and how long a stopped one gets to
    /// let go of the lock after SIGKILL.
    pub patience: Duration,
    pub kill_after: Duration,
}

impl<'a> Target<'a> {
    /// The current user's Daemon, with the usual waits.
    pub fn current(launcher: &'a dyn Launcher, signaller: &'a dyn Signaller) -> Self {
        Self {
            socket: super::socket_path(),
            lock: crate::fs_private::runtime_dir().join(crate::daemon::LOCK_FILE),
            launcher,
            signaller,
            patience: START_PATIENCE,
            kill_after: KILL_AFTER,
        }
    }
}

/// How a `hello` ended.
#[derive(Debug)]
enum Greeting {
    /// The connection ended before the answer.
    Closed,
    Answered(Greeted),
}

/// What a Daemon answered `hello` with.
#[derive(Debug)]
enum Greeted {
    Match,
    Mismatch { daemon_version: String, pid: u32 },
}

impl Client {
    /// Connects to the Daemon at `target`, starting it when it is not running, and greets it with
    /// the build id. On `Connecting::First` a Daemon of another build is stopped and replaced; on
    /// `Connecting::Reconnect` it is `ConnectError::Upgraded`, and the caller does not retry.
    pub fn connect_greeted(target: &Target<'_>, kind: Connecting) -> Result<Self, ConnectError> {
        let (client, greeting) = Self::connect_and_greet(target, kind)?;
        let Greeted::Mismatch { pid, .. } = greeting else {
            return Ok(client);
        };
        if kind == Connecting::Reconnect {
            return Err(ConnectError::Upgraded);
        }
        drop(client);
        stop_daemon(target, pid)?;
        match Self::connect_and_greet(target, Connecting::First)? {
            (client, Greeted::Match) => Ok(client),
            (_, Greeted::Mismatch { daemon_version, .. }) => {
                Err(ConnectError::StillMismatched { daemon_version })
            }
        }
    }

    /// Connects and greets. A first connect that is closed before the answer starts over until
    /// `target.patience` has passed; a reconnect reports it.
    fn connect_and_greet(
        target: &Target<'_>,
        kind: Connecting,
    ) -> Result<(Self, Greeted), ConnectError> {
        let started = Instant::now();
        loop {
            let patience = target.patience.saturating_sub(started.elapsed());
            let mut client = Self::connect(&target.socket, target.launcher, patience)?;
            match client.greet(HELLO_PATIENCE)? {
                Greeting::Answered(greeted) => return Ok((client, greeted)),
                Greeting::Closed
                    if kind == Connecting::First && started.elapsed() < target.patience =>
                {
                    thread::sleep(super::RETRY_INTERVAL);
                }
                Greeting::Closed => {
                    return Err(ConnectError::Hello("the connection closed".into()));
                }
            }
        }
    }

    /// Sends `hello` and reads its answer, waiting `patience` for it.
    fn greet(&mut self, patience: Duration) -> Result<Greeting, ConnectError> {
        let id = Uuid::new_v4();
        if self
            .send(&ClientMessage {
                id,
                call: ClientCall::Hello(HelloParams {
                    version: BUILD_ID.into(),
                }),
            })
            .is_err()
        {
            // Nobody is reading: the Daemon closed the connection already.
            return Ok(Greeting::Closed);
        }
        let deadline = Instant::now() + patience;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let inbound = match self.inbox.recv_timeout(left) {
                Ok(inbound) => inbound,
                Err(RecvTimeoutError::Timeout) => {
                    return Err(ConnectError::Hello("no answer".into()));
                }
                Err(RecvTimeoutError::Disconnected) => return Ok(Greeting::Closed),
            };
            match inbound {
                Inbound::Message(ServerMessage::Result {
                    id: answered,
                    result: ServerResult::Hello(HelloResult { .. }),
                }) if answered == id => return Ok(Greeting::Answered(Greeted::Match)),
                Inbound::Message(ServerMessage::Result {
                    id: answered,
                    result,
                }) if answered == id => {
                    return Err(ConnectError::Hello(format!("answered with {result:?}")));
                }
                Inbound::Message(ServerMessage::Error {
                    id: Some(answered),
                    error:
                        RpcError::Server(ServerError::VersionMismatch {
                            daemon_version,
                            pid,
                        }),
                }) if answered == id => {
                    return Ok(Greeting::Answered(Greeted::Mismatch {
                        daemon_version,
                        pid,
                    }));
                }
                Inbound::Message(ServerMessage::Error {
                    id: Some(answered),
                    error,
                }) if answered == id => return Err(ConnectError::Hello(error.to_string())),
                Inbound::Disconnected(_) => return Ok(Greeting::Closed),
                // Nothing else is due before the answer to the first call.
                Inbound::Message(_)
                | Inbound::Malformed(_)
                | Inbound::Reconnecting
                | Inbound::Reconnected(_)
                | Inbound::Upgraded
                | Inbound::Lost(_) => {}
            }
        }
    }
}

/// SIGTERMs the Daemon at `pid` and returns once the lock is free. If it still holds the lock
/// after `target.kill_after`, greets whatever answers the socket first: a Daemon of this build
/// means another Client replaced it, so it is left alone; another Daemon of another build is an
/// error, not a second stop; the same `pid` (or nobody answering) is SIGKILLed.
fn stop_daemon(target: &Target<'_>, pid: u32) -> Result<(), ConnectError> {
    let signal = |signal| {
        target
            .signaller
            .signal(pid, signal)
            .map_err(|source| ConnectError::Stop { pid, source })
    };
    signal(Signal::Term)?;
    if wait_for_lock(&target.lock, target.kill_after).is_ok() {
        return Ok(());
    }
    match greet_without_starting(target) {
        Some(Greeted::Match) => return Ok(()),
        Some(Greeted::Mismatch {
            daemon_version,
            pid: other,
        }) if other != pid => return Err(ConnectError::StillMismatched { daemon_version }),
        _ => {}
    }
    signal(Signal::Kill)?;
    wait_for_lock(&target.lock, target.patience).map_err(|_| ConnectError::NotStopped { pid })
}

/// Greets the Daemon on the socket, or `None` when none answers. Starts nothing.
fn greet_without_starting(target: &Target<'_>) -> Option<Greeted> {
    struct Never;
    impl Launcher for Never {
        fn launch(&self) -> io::Result<()> {
            Err(io::Error::other("not starting a daemon"))
        }
    }
    let mut client = Client::connect(&target.socket, &Never, Duration::ZERO).ok()?;
    match client.greet(target.kill_after).ok()? {
        Greeting::Answered(greeted) => Some(greeted),
        Greeting::Closed => None,
    }
}

/// Waits until nothing holds the exclusive lock on `lock`, up to `patience`. A lock file that does
/// not exist is free.
fn wait_for_lock(lock: &Path, patience: Duration) -> io::Result<()> {
    let deadline = Instant::now() + patience;
    loop {
        match File::open(lock) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
            // Dropping the file lets the lock go again at once.
            Ok(file) => match flock_exclusive(&file) {
                Ok(()) => return Ok(()),
                Err(error) if error.kind() != io::ErrorKind::WouldBlock => return Err(error),
                Err(error) if Instant::now() >= deadline => return Err(error),
                Err(_) => thread::sleep(LOCK_POLL),
            },
        }
    }
}

#[cfg(test)]
mod tests;
