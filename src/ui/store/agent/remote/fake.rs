//! A fake Daemon connection: a queue of what "arrives" and a record of what was sent.

use super::DaemonConnection;
use crate::client::Inbound;
use crate::protocol::ClientMessage;
use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

#[derive(Default)]
struct Wire {
    arriving: VecDeque<Inbound>,
    sent: Vec<ClientMessage>,
    stopped: bool,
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

    /// The Client has stopped for good: every send fails.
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
}
