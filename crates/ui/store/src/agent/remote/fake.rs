//! A fake Daemon connection: a queue of what "arrives" and a record of what was sent.

use super::{DaemonConnection, Reconnected};
use miso_client::Inbound;
use miso_client::{ClientMessage, OpenParams, Snapshot};
use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

#[derive(Default)]
struct Wire {
    arriving: VecDeque<Inbound>,
    sent: Vec<ClientMessage>,
    stopped: bool,
    /// What the next reconnects answer, and the opens they were asked for.
    reconnecting: VecDeque<Reconnected>,
    reopened: Vec<OpenParams>,
}

/// A handle the test keeps while the store owns a clone.
#[derive(Clone, Default)]
pub struct FakeConnection(Arc<Mutex<Wire>>);

impl FakeConnection {
    fn wire(&self) -> MutexGuard<'_, Wire> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Makes `inbound` arrive at the next drain.
    pub fn arrive(&self, inbound: Inbound) {
        self.wire().arriving.push_back(inbound);
    }

    /// Everything the store sent, oldest first.
    pub fn sent(&self) -> Vec<ClientMessage> {
        self.wire().sent.clone()
    }

    /// Makes the next reconnect answer `answer`, on a Daemon of no particular build.
    pub fn reconnects_with(&self, answer: Result<Snapshot, String>) {
        self.reconnects_with_version(answer, semver::Version::new(0, 0, 0));
    }

    /// Makes the next reconnect answer `answer` on a Daemon built as `version`.
    pub fn reconnects_with_version(
        &self,
        answer: Result<Snapshot, String>,
        version: semver::Version,
    ) {
        let answer = match answer {
            Ok(snapshot) => Reconnected::Attached {
                snapshot: Box::new(snapshot),
                daemon: version,
            },
            Err(error) => Reconnected::Failed(io::Error::other(error)),
        };
        self.wire().reconnecting.push_back(answer);
    }

    /// Makes the next reconnect be refused as too old.
    pub fn refuses_as_too_old(&self) {
        let refused = Reconnected::TooOld("this miso is too old".into());
        self.wire().reconnecting.push_back(refused);
    }

    /// The opens each reconnect was asked for, oldest first.
    pub fn reopened(&self) -> Vec<OpenParams> {
        self.wire().reopened.clone()
    }

    /// The connection has dropped: every send fails.
    pub fn stop(&self) {
        self.wire().stopped = true;
    }
}

impl DaemonConnection for FakeConnection {
    fn send(&self, message: &ClientMessage) -> io::Result<()> {
        let mut wire = self.wire();
        if wire.stopped {
            return Err(io::ErrorKind::NotConnected.into());
        }
        wire.sent.push(message.clone());
        Ok(())
    }

    fn drain(&self) -> Vec<Inbound> {
        self.wire().arriving.drain(..).collect()
    }

    fn reconnect(&self, open: &OpenParams) -> Reconnected {
        let mut wire = self.wire();
        wire.reopened.push(open.clone());
        match wire.reconnecting.pop_front() {
            Some(answer) => {
                wire.stopped = !matches!(answer, Reconnected::Attached { .. });
                answer
            }
            None => Reconnected::Failed(io::ErrorKind::NotConnected.into()),
        }
    }
}
