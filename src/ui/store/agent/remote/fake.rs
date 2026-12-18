//! A fake Daemon connection: a queue of what "arrives" and a record of what was sent.

use super::DaemonConnection;
use crate::client::Inbound;
use crate::protocol::{ClientMessage, OpenParams, Snapshot};
use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

#[derive(Default)]
struct Wire {
    arriving: VecDeque<Inbound>,
    sent: Vec<ClientMessage>,
    stopped: bool,
    /// What the next reconnects answer, and the opens they were asked for.
    reconnecting: VecDeque<Result<(Snapshot, Option<semver::Version>), String>>,
    reopened: Vec<OpenParams>,
}

/// A handle the test keeps while the store owns a clone.
#[derive(Clone, Default)]
pub(crate) struct FakeConnection(Arc<Mutex<Wire>>);

impl FakeConnection {
    fn wire(&self) -> MutexGuard<'_, Wire> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Makes `inbound` arrive at the next drain.
    pub(crate) fn arrive(&self, inbound: Inbound) {
        self.wire().arriving.push_back(inbound);
    }

    /// Everything the store sent, oldest first.
    pub(crate) fn sent(&self) -> Vec<ClientMessage> {
        self.wire().sent.clone()
    }

    /// Makes the next reconnect answer `answer`.
    pub(crate) fn reconnects_with(&self, answer: Result<Snapshot, String>) {
        self.wire()
            .reconnecting
            .push_back(answer.map(|snapshot| (snapshot, None)));
    }

    /// Makes the next reconnect answer `answer` on a Daemon built as `version`.
    pub(crate) fn reconnects_with_version(
        &self,
        answer: Result<Snapshot, String>,
        version: semver::Version,
    ) {
        self.wire()
            .reconnecting
            .push_back(answer.map(|snapshot| (snapshot, Some(version))));
    }

    /// The opens each reconnect was asked for, oldest first.
    pub(crate) fn reopened(&self) -> Vec<OpenParams> {
        self.wire().reopened.clone()
    }

    /// The connection has dropped: every send fails.
    pub(crate) fn stop(&self) {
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

    fn reconnect(&self, open: &OpenParams) -> io::Result<(Snapshot, Option<semver::Version>)> {
        let mut wire = self.wire();
        wire.reopened.push(open.clone());
        match wire.reconnecting.pop_front() {
            Some(answer) => {
                wire.stopped = false;
                answer.map_err(io::Error::other)
            }
            None => Err(io::ErrorKind::NotConnected.into()),
        }
    }
}
