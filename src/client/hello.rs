//! The Client's `hello` and what the versions in it mean (US-4a).
//!
//! `hello` carries this build's version and the oldest it supports, and the Daemon answers with
//! its own and its pid; it never refuses. Only the package version is compared (the commit after
//! the `+` is for information): a Daemon older than this build's minimum is
//! `ConnectError::DaemonTooOld`, a build older than the Daemon's minimum is
//! `ConnectError::ClientTooOld`, and any other different version is `Standing::Other`, which the
//! caller shows as a notice. Nothing here stops or replaces a Daemon. A Daemon that closes the
//! connection before it answers is one that was idling out as we connected, so a first connect
//! treats it as not running and starts over. A reconnect never starts a Daemon at all: with none
//! listening it is an `Io` error.

use std::cmp::Ordering;
use std::path::PathBuf;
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

/// Whether this connect is the Client's first, or a reconnect after the connection dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connecting {
    First,
    Reconnect,
}

/// Where the Daemon is and how to start it.
pub struct Target<'a> {
    pub socket: PathBuf,
    pub launcher: &'a dyn Launcher,
    /// How long a Daemon this Client starts gets to listen.
    pub patience: Duration,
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
    fn of(daemon: &HelloResult) -> Result<Self, ConnectError> {
        let ours = HelloParams::ours();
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

/// How a `hello` ended.
#[derive(Debug)]
enum Greeting {
    /// The connection ended before the answer.
    Closed,
    Answered(HelloResult),
}

impl Client {
    /// Connects to the Daemon at `target` and greets it. On `Connecting::First` it starts the
    /// Daemon when none is running; on `Connecting::Reconnect` none listening is
    /// `ConnectError::Io` and nothing is started. A Daemon too old for this build, or one this
    /// build is too old for, is an error; any other is served, with how its version stands.
    pub fn connect_greeted(
        target: &Target<'_>,
        kind: Connecting,
    ) -> Result<(Self, Standing), ConnectError> {
        let started = Instant::now();
        loop {
            let patience = target.patience.saturating_sub(started.elapsed());
            let mut client = match kind {
                Connecting::First => Self::connect(&target.socket, target.launcher, patience)?,
                Connecting::Reconnect => Self::dial(&target.socket)?,
            };
            match client.greet(HELLO_PATIENCE)? {
                Greeting::Answered(daemon) => return Ok((client, Standing::of(&daemon)?)),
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
                call: ClientCall::Hello(HelloParams::ours()),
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
                // Nothing else is due before the answer to the first call.
                Inbound::Message(_)
                | Inbound::Malformed(_)
                | Inbound::Reconnecting
                | Inbound::Reconnected(_)
                | Inbound::Lost(_) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests;
