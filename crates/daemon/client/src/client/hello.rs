//! The Client's `hello` and what the versions in it mean (US-4a).
//!
//! `hello` carries this build's version and the oldest it supports, and the Daemon answers with
//! its own and its pid; it never refuses. Only the package version is compared (the commit after
//! the `+` is for information): a Daemon older than this build's minimum is
//! `ConnectError::DaemonTooOld`, a build older than the Daemon's minimum is
//! `ConnectError::ClientTooOld`, and any other different version is `Standing::Other`, which the
//! caller shows as a notice. The one stop here is `stop_if_too_old`, which the caller asks for;
//! nothing stops or replaces a Daemon on its own. `shutdown_daemon` greets one without judging
//! its versions, so it can stop any. A Daemon that closes the
//! connection before it answers is one that was idling out as we connected, so the connect treats
//! it as not running and starts over.
//!
//! The two ways to open a Session without launching a Daemon live here too, beside the connect
//! they layer on: on a Daemon already running (`open_session_if_running`, `None` when none is) and
//! over a given stream (`open_session_on_stream`).

use std::cell::Cell;
use std::cmp::Ordering;
use std::io;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::RecvTimeoutError;
use std::thread;
use std::time::{Duration, Instant};

use semver::Version;
use uuid::Uuid;

use super::{Attached, Client, ConnectError, Inbound, Launcher, Seated};
use crate::protocol::{
    AttachParams, ClientCall, ClientMessage, HelloParams, HelloResult, OpenParams, ServerMessage,
    ServerResult,
};

/// How long the Daemon has to answer `hello`.
const HELLO_PATIENCE: Duration = Duration::from_secs(10);

/// Where the Daemon is and how to start it. Owned, because the Agent Store's connection keeps it
/// to connect again.
pub struct Target {
    pub socket: PathBuf,
    pub launcher: Arc<dyn Launcher + Send + Sync>,
    /// How long a Daemon this Client starts gets to listen.
    pub patience: Duration,
    /// This build's id, which `hello` carries.
    pub version: Version,
}

impl Target {
    /// The current user's Daemon, with the usual wait.
    pub fn current(version: Version, launcher: Arc<dyn Launcher + Send + Sync>) -> Self {
        Self {
            socket: super::socket_path(),
            launcher,
            patience: super::START_PATIENCE,
            version,
        }
    }
}

/// How a supported Daemon's version stands against this build's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Standing {
    /// The same package version.
    Same,
    /// Another package version, which this build still talks to: the user is told, and runs
    /// `/restart` to update.
    Other(Version),
}

impl Standing {
    /// What `daemon`'s answer means for this build, comparing package versions only.
    fn of(daemon: &HelloResult, version: &Version) -> Result<Self, ConnectError> {
        let ours = HelloParams::ours(version.clone());
        if daemon.version.cmp_precedence(&ours.min_supported) == Ordering::Less {
            return Err(ConnectError::DaemonTooOld);
        }
        if ours.version.cmp_precedence(&daemon.min_supported) == Ordering::Less {
            return Err(ConnectError::ClientTooOld);
        }
        Ok(match daemon.version.cmp_precedence(&ours.version) {
            Ordering::Equal => Self::Same,
            _ => Self::Other(daemon.version.clone()),
        })
    }
}

/// Passes on the first launch and ignores the rest.
struct LaunchOnce<'a> {
    launcher: &'a dyn Launcher,
    launched: Cell<bool>,
}

impl Launcher for LaunchOnce<'_> {
    fn launch(&self) -> io::Result<()> {
        if self.launched.replace(true) {
            return Ok(());
        }
        self.launcher.launch()
    }
}

/// How a `hello` ended.
#[derive(Debug)]
enum Greeting {
    /// The connection ended before the answer.
    Closed,
    Answered(HelloResult),
}

impl Client {
    /// Connects to the Daemon at `target`, starting it when none is running, and greets it. A
    /// Daemon too old for this build, or one this build is too old for, is an error; any other is
    /// served, with how its version stands.
    pub fn connect_greeted(target: &Target) -> Result<(Self, Standing), ConnectError> {
        let (client, standing, _) = Self::connect_greeted_with_version(target)?;
        Ok((client, standing))
    }

    /// As `connect_greeted`, also returning the Daemon's own build version as it announced it.
    pub(crate) fn connect_greeted_with_version(
        target: &Target,
    ) -> Result<(Self, Standing, Version), ConnectError> {
        let (client, daemon) = Self::connect_hello(target)?;
        let standing = Standing::of(&daemon, &target.version)?;
        Ok((client, standing, daemon.version))
    }

    /// As `open_session`, on a Daemon already running: `Ok(None)` when none is, starting nothing.
    /// One that closes before it answers `hello` was idling out, so this looks again: another may
    /// have taken its place.
    pub fn open_session_if_running(
        target: &Target,
        open: &OpenParams,
    ) -> Result<Option<Seated>, ConnectError> {
        let started = Instant::now();
        while let Some(mut client) = Self::dial(&target.socket)? {
            if let Greeting::Answered(daemon) = client.greet(&target.version, HELLO_PATIENCE)? {
                let standing = Standing::of(&daemon, &target.version)?;
                return Self::seat(client, standing, daemon.version, open, false, true).map(Some);
            }
            if started.elapsed() >= target.patience {
                return Err(ConnectError::Hello("the connection closed".into()));
            }
            thread::sleep(super::RETRY_INTERVAL);
        }
        Ok(None)
    }

    /// Stops the Daemon at `target` if it is too old for this build, and starts nothing. Any
    /// other is left running: another Client may have replaced the too-old one since the caller
    /// met it. `Ok` also when none is running.
    pub fn stop_if_too_old(target: &Target) -> Result<(), ConnectError> {
        let Some(mut client) = Self::dial(&target.socket)? else {
            return Ok(());
        };
        let Greeting::Answered(daemon) = client.greet(&target.version, HELLO_PATIENCE)? else {
            return Ok(());
        };
        match Standing::of(&daemon, &target.version) {
            Err(ConnectError::DaemonTooOld) => client.shut_down(),
            _ => Ok(()),
        }
    }

    /// As `open_session`, over `stream`: `version` is this build's and the caller serves the other
    /// end, in this process or elsewhere. Nothing is launched.
    pub fn open_session_on_stream(
        stream: UnixStream,
        version: &Version,
        open: &OpenParams,
    ) -> Result<Seated, ConnectError> {
        let mut client = Self::from_stream(stream).map_err(ConnectError::Stream)?;
        let Greeting::Answered(daemon) = client.greet(version, HELLO_PATIENCE)? else {
            return Err(ConnectError::Hello("the connection closed".into()));
        };
        let standing = Standing::of(&daemon, version)?;
        Self::seat(client, standing, daemon.version, open, false, true)
    }

    /// Opens the Session `open` names on a greeted `client` and attaches to it, loading every
    /// Subagent it lists when `load_subagents` is set.
    pub(super) fn seat(
        mut client: Self,
        standing: Standing,
        daemon_version: Version,
        open: &OpenParams,
        plan_reviews: bool,
        load_subagents: bool,
    ) -> Result<Seated, ConnectError> {
        let ServerResult::Opened(opened) = client.call(ClientCall::Open(open.clone()))? else {
            return Err(ConnectError::Open(
                "the daemon answered open with something else".into(),
            ));
        };
        let attach = AttachParams {
            plan_reviews,
            session_id: opened.session_id,
        };
        let Attached {
            snapshot,
            subagents,
        } = if load_subagents {
            client.attach(attach)?
        } else {
            Attached {
                snapshot: client.attach_listing(attach)?,
                subagents: Vec::new(),
            }
        };
        Ok(Seated {
            client,
            standing,
            daemon_version,
            opened,
            snapshot,
            subagents,
        })
    }

    /// Connects and greets as `connect_greeted` does, handing back the Daemon's `hello` answer
    /// without judging its versions.
    pub(super) fn connect_hello(target: &Target) -> Result<(Self, HelloResult), ConnectError> {
        let started = Instant::now();
        // One for every retry, so they start at most one Daemon between them.
        let launcher = LaunchOnce {
            launcher: &*target.launcher,
            launched: Cell::new(false),
        };
        loop {
            let patience = target.patience.saturating_sub(started.elapsed());
            let mut client = Self::connect(&target.socket, &launcher, patience)?;
            match client.greet(&target.version, HELLO_PATIENCE)? {
                Greeting::Answered(daemon) => return Ok((client, daemon)),
                Greeting::Closed if started.elapsed() < target.patience => {
                    thread::sleep(super::RETRY_INTERVAL);
                }
                Greeting::Closed => {
                    return Err(ConnectError::Hello("the connection closed".into()));
                }
            }
        }
    }

    /// Sends `hello` and reads its answer, waiting `patience` for it.
    fn greet(&mut self, version: &Version, patience: Duration) -> Result<Greeting, ConnectError> {
        let id = Uuid::new_v4();
        if self
            .send(&ClientMessage {
                id,
                call: ClientCall::Hello(HelloParams::ours(version.clone())),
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
                    result: ServerResult::Hello(daemon),
                }) if answered == id => return Ok(Greeting::Answered(daemon)),
                Inbound::Message(ServerMessage::Result {
                    id: answered,
                    result,
                }) if answered == id => {
                    return Err(ConnectError::Hello(format!("answered with {result:?}")));
                }
                Inbound::Message(ServerMessage::Error {
                    id: Some(answered),
                    error,
                }) if answered == id => return Err(ConnectError::Hello(error.to_string())),
                Inbound::Disconnected(_) => return Ok(Greeting::Closed),
                Inbound::Malformed(fault) if fault.id == Some(id) => {
                    return Err(ConnectError::Hello(fault.to_string()));
                }
                // Nothing else is due before the answer to the first call.
                Inbound::Message(_) | Inbound::Malformed(_) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests;
