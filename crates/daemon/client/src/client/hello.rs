//! The Client's `hello` and what the versions in it mean (US-4a).
//!
//! `hello` carries this build's version and the oldest it supports, and the Daemon answers with
//! its own and its pid; it never refuses. Only the package version is compared (the commit after
//! the `+` is for information): a Daemon older than this build's minimum is
//! `ConnectError::DaemonTooOld`, a build older than the Daemon's minimum is
//! `ConnectError::ClientTooOld`, and any other different version is `Standing::Other`, which the
//! caller shows as a notice. Nothing here stops or replaces a Daemon, though `shutdown_daemon`
//! greets one without judging its versions, so it can stop any. A Daemon that closes the
//! connection before it answers is one that was idling out as we connected, so the connect treats
//! it as not running and starts over.

use std::cell::Cell;
use std::cmp::Ordering;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::RecvTimeoutError;
use std::thread;
use std::time::{Duration, Instant};

use semver::Version;
use uuid::Uuid;

use super::{Client, ConnectError, Inbound, Launcher};
use crate::protocol::{
    ClientCall, ClientMessage, HelloParams, HelloResult, ServerMessage, ServerResult,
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
