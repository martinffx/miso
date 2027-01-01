//! A fake Daemon connection: a queue of what "arrives" and a record of what was sent.

use super::DaemonConnection;
use miso_client::Inbound;
use miso_client::{
    Attached, ChildSnapshot, ClientCall, ClientMessage, OpenParams, RpcError, ServerError,
    ServerMessage, ServerResult, Snapshot,
};
use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use uuid::Uuid;

#[derive(Default)]
struct Wire {
    arriving: VecDeque<Inbound>,
    sent: Vec<ClientMessage>,
    stopped: bool,
    /// What the next reconnects answer, and the opens they were asked for.
    reconnecting: VecDeque<Result<(Attached, Option<semver::Version>), String>>,
    reopened: Vec<OpenParams>,
    /// Each Subagent this fake Daemon holds, by id: a `subagent` call for one is answered at
    /// once, so a store that asks for the Subagents an attach listed never waits.
    subagents: std::collections::HashMap<Uuid, ChildSnapshot>,
    /// The Subagents a `subagent` call named that this fake Daemon has none for.
    unknown_subagents: Vec<Uuid>,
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

    /// Makes the next reconnect answer `answer`: the root and each Subagent it had loaded.
    pub fn reconnects_with(&self, answer: Result<Snapshot, String>) {
        self.wire()
            .reconnecting
            .push_back(answer.map(|snapshot| (Attached::of(snapshot), None)));
    }

    /// Makes the next reconnect answer `attached`, the root with its Subagents' Sessions.
    pub fn reconnects_attached(&self, attached: Attached) {
        self.wire().reconnecting.push_back(Ok((attached, None)));
    }

    /// Makes the next reconnect answer `answer` on a Daemon built as `version`.
    pub fn reconnects_with_version(
        &self,
        answer: Result<Snapshot, String>,
        version: semver::Version,
    ) {
        self.wire()
            .reconnecting
            .push_back(answer.map(|snapshot| (Attached::of(snapshot), Some(version))));
    }

    /// The opens each reconnect was asked for, oldest first.
    pub fn reopened(&self) -> Vec<OpenParams> {
        self.wire().reopened.clone()
    }

    /// The connection has dropped: every send fails.
    pub fn stop(&self) {
        self.wire().stopped = true;
    }

    /// Has this fake Daemon answer a `subagent` call for `child` with its Session.
    pub fn holding_subagent(&self, child: ChildSnapshot) {
        self.wire().subagents.insert(child.session_id, child);
    }

    /// The Subagents a `subagent` call named that this fake Daemon had none for, oldest first.
    pub fn unknown_subagents(&self) -> Vec<Uuid> {
        self.wire().unknown_subagents.clone()
    }
}

impl DaemonConnection for FakeConnection {
    fn send(&self, message: &ClientMessage) -> io::Result<()> {
        let mut wire = self.wire();
        if wire.stopped {
            return Err(io::ErrorKind::NotConnected.into());
        }
        wire.sent.push(message.clone());
        // A `subagent` call is answered at once, from what this fake Daemon holds.
        if let ClientCall::Subagent(params) = &message.call {
            let answer = match wire.subagents.get(&params.subagent_id).cloned() {
                Some(child) => {
                    ServerMessage::ok(message.id, ServerResult::Subagent(Box::new(child)))
                }
                None => {
                    wire.unknown_subagents.push(params.subagent_id);
                    ServerMessage::error(
                        Some(message.id),
                        RpcError::Server(ServerError::NotFound {
                            message: "no such Subagent".into(),
                        }),
                    )
                }
            };
            wire.arriving.push_back(Inbound::Message(answer));
        }
        Ok(())
    }

    fn drain(&self) -> Vec<Inbound> {
        self.wire().arriving.drain(..).collect()
    }

    fn reconnect(&self, open: &OpenParams) -> io::Result<(Attached, Option<semver::Version>)> {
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
