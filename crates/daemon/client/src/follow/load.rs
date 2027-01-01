//! Loading the Subagents an attach Snapshot lists. Pure: no IO and no clock. The owner asks for
//! each Subagent (`next_request`), hands over what arrives (`receive`), and takes the result
//! (`into_parts`).
//!
//! Everything that is not the answer of a request this load sent is held, in the order it arrived,
//! and handed back once the load is done. When a Subagent's answer arrives, the updates held for
//! that Subagent are dropped: the answer's Snapshot is newer than they are, and replaying them
//! would double its text. Root announcements are kept, so the root's `ChildStarted` and
//! `ChildEnded` are never dropped, whichever Subagent they name.
//!
//! A refused load is logged and skipped: the Subagent stays listed in the root's Snapshot with no
//! Session of its own, which is what a Client showed for one whose log could not be read.

use std::collections::{HashMap, VecDeque};

use miso_core::protocol::RequestId;
use uuid::Uuid;

use crate::client::Inbound;
use crate::protocol::{ChildSnapshot, ServerMessage, ServerResult, Snapshot};

/// The Subagents loaded, and what was held while the load ran.
pub struct Load {
    /// The Subagents that answered, in the order the Snapshot listed them.
    pub subagents: Vec<ChildSnapshot>,
    /// Everything else that arrived while the load ran, in the order it arrived.
    pub held: Vec<Inbound>,
}

/// One attach's load of the Subagents its Snapshot listed.
pub struct Loader {
    /// The Subagents still to ask for, in the order they were listed.
    asking: VecDeque<Uuid>,
    /// The Subagents asked for and not answered yet, by the id of the request that asked.
    outstanding: HashMap<RequestId, Uuid>,
    /// Each answer, by Subagent.
    answers: HashMap<Uuid, ChildSnapshot>,
    /// The order the Subagents are given in.
    order: Vec<Uuid>,
    /// What arrived while the load ran, in order.
    held: Vec<Inbound>,
}

impl Loader {
    /// A load of the Subagents `snapshot` lists.
    pub fn new(snapshot: &Snapshot) -> Self {
        let order: Vec<Uuid> = snapshot
            .subagents
            .iter()
            .map(|listed| listed.session_id)
            .collect();
        Self {
            asking: order.iter().copied().collect(),
            outstanding: HashMap::new(),
            answers: HashMap::new(),
            order,
            held: Vec::new(),
        }
    }

    /// The next Subagent to ask for, and the request id to ask under: `None` once every listed
    /// Subagent has been asked for.
    pub fn next_request(&mut self) -> Option<(RequestId, Uuid)> {
        let subagent_id = self.asking.pop_front()?;
        let id = RequestId::new_v4();
        self.outstanding.insert(id, subagent_id);
        Some((id, subagent_id))
    }

    /// Whether every listed Subagent has been asked for.
    pub fn asked_all(&self) -> bool {
        self.asking.is_empty()
    }

    /// Whether every ask has been sent and answered.
    pub fn finished(&self) -> bool {
        self.asking.is_empty() && self.outstanding.is_empty()
    }

    /// Takes one message from the Daemon: the answer to a request this load sent, or something
    /// held until the load is done.
    pub fn receive(&mut self, inbound: Inbound) {
        let Inbound::Message(message) = &inbound else {
            self.held.push(inbound);
            return;
        };
        let answered = match message {
            ServerMessage::Result { id, .. } | ServerMessage::Error { id: Some(id), .. } => {
                self.outstanding.get(id).copied()
            }
            _ => None,
        };
        let Some(subagent_id) = answered else {
            self.held.push(inbound);
            return;
        };
        if let Inbound::Message(message) = inbound {
            self.answered(subagent_id, message);
        }
    }

    /// `subagent_id` answered with `message`.
    fn answered(&mut self, subagent_id: Uuid, message: ServerMessage) {
        self.outstanding.retain(|_, id| *id != subagent_id);
        match message {
            ServerMessage::Result {
                result: ServerResult::Subagent(snapshot),
                ..
            } => {
                self.drop_updates_of(subagent_id);
                self.answers.insert(subagent_id, *snapshot);
            }
            ServerMessage::Result { result, .. } => {
                tracing::warn!(%subagent_id, "the daemon answered subagent with {result:?}");
                self.drop_updates_of(subagent_id);
            }
            ServerMessage::Error { error, .. } => {
                tracing::warn!(%subagent_id, %error, "leaving out a Subagent that did not load");
                self.drop_updates_of(subagent_id);
            }
            other => tracing::warn!(%subagent_id, ?other, "an answer nobody asked for"),
        }
    }

    /// The Subagents loaded, and what was held.
    pub fn into_parts(self) -> Load {
        let subagents = self
            .order
            .iter()
            .filter_map(|id| self.answers.get(id).cloned())
            .collect();
        Load {
            subagents,
            held: self.held,
        }
    }

    /// `subagent` has answered: the updates held for it are older than its Snapshot. Root
    /// announcements are kept, so `ChildStarted` and `ChildEnded` are never dropped.
    fn drop_updates_of(&mut self, subagent: Uuid) {
        self.held.retain(|inbound| {
            !matches!(
                inbound,
                Inbound::Message(ServerMessage::SessionUpdate { session_id, .. })
                    if *session_id == subagent
            )
        });
    }
}

/// A re-attach's load of the Subagents its Snapshot listed, driven one message at a time by a
/// Client that reads its Daemon on a thread of its own (`miso acp`, `miso -p`).
pub struct Attaching {
    loader: Option<Loader>,
}

impl Attaching {
    /// Starts the load of the Subagents `snapshot` lists. Returns it with the `subagent` calls to
    /// send, in the order they should go out.
    pub fn start(snapshot: &Snapshot) -> (Self, Vec<(RequestId, Uuid)>) {
        let mut loader = Loader::new(snapshot);
        let mut asks = Vec::new();
        while let Some((id, subagent_id)) = loader.next_request() {
            asks.push((id, subagent_id));
        }
        (
            Self {
                loader: Some(loader),
            },
            asks,
        )
    }

    /// Takes a message from the Daemon. Returns the load once every ask is answered, and `None`
    /// while more messages are still owed. A message that is not an answer is held.
    pub fn receive(&mut self, inbound: Inbound) -> Option<Load> {
        let loader = self.loader.as_mut()?;
        loader.receive(inbound);
        if loader.finished() {
            self.loader.take().map(Loader::into_parts)
        } else {
            None
        }
    }

    /// Whether nothing is owed: the Snapshot listed no Subagent, so the load is done already.
    pub fn finished(&self) -> bool {
        self.loader.as_ref().is_none_or(Loader::finished)
    }

    /// The load, once there is nothing to wait for. `None` while a reply is still owed.
    pub fn take_if_finished(&mut self) -> Option<Load> {
        if self.finished() {
            self.loader.take().map(Loader::into_parts)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests;
