//! Loading the Subagents a Snapshot lists. The running ones are asked for at once. The finished
//! ones are asked for one after another, each dropped once the editor was sent it, so at most one
//! finished Session is held.

use std::collections::VecDeque;

use uuid::Uuid;

use super::recover::Recovery;
use super::{Owner, Stop};
use miso_client::{Answered, RpcError, TurnsReply};
use miso_core::protocol::RequestId;

/// The finished Subagents still to load, and the one that is on its way.
#[derive(Default)]
pub(super) struct Finished {
    queue: VecDeque<Uuid>,
    asked: Option<Uuid>,
}

impl Owner {
    /// After attaching: asks for each running Subagent, and starts on the finished ones. An
    /// editor with no child threads is shown nothing of those, so they are left unloaded.
    pub(super) fn load_listed(&mut self) {
        for (_, call) in self.follow.replicas_mut().ask_running() {
            // A write that fails is followed by the drop, which reconnects and asks again.
            self.send_call(call.id, call.call);
        }
        let queue = if self.children.shows() {
            self.follow.replicas().ended().into()
        } else {
            VecDeque::new()
        };
        self.finished = Finished { queue, asked: None };
        self.load_next();
    }

    fn load_next(&mut self) {
        while self.finished.asked.is_none()
            && let Some(subagent_id) = self.finished.queue.pop_front()
        {
            if let Some(call) = self.follow.replicas_mut().ask_finished(subagent_id) {
                self.finished.asked = Some(subagent_id);
                self.send_call(call.id, call.call);
            }
        }
    }

    /// The Daemon answered `ask` with turns of a Subagent's Session: once it is whole the editor
    /// is sent it, and then the next finished one is asked for.
    pub(super) fn subagent_answered(
        &mut self,
        ask: RequestId,
        reply: TurnsReply,
    ) -> Result<(), Stop> {
        // One that answers before a Snapshot does is older than it.
        if self.recovery != Recovery::Following {
            return Ok(());
        }
        match self.follow.replicas_mut().answered(ask, reply) {
            Answered::Not => {}
            Answered::Ask(call) => {
                self.send_call(call.id, call.call);
            }
            Answered::Loaded(subagent_id) => {
                self.settle_updates()?;
                self.asked_and_answered(subagent_id);
            }
        }
        Ok(())
    }

    /// The Daemon refused call `ask`; whether it asked for a Subagent, which is then left out
    /// unless it only has to be asked for again.
    pub(super) fn subagent_refused(&mut self, ask: RequestId, error: &RpcError) -> bool {
        if self.recovery != Recovery::Following {
            return false;
        }
        let Some((subagent_id, again)) = self.follow.replicas_mut().refused(ask, error) else {
            return false;
        };
        match again {
            Some(call) => {
                self.send_call(call.id, call.call);
            }
            None => {
                tracing::warn!(%subagent_id, %error, "leaving out a Subagent that did not load");
                self.asked_and_answered(subagent_id);
            }
        }
        true
    }

    fn asked_and_answered(&mut self, subagent_id: Uuid) {
        if self.finished.asked == Some(subagent_id) {
            self.finished.asked = None;
            self.load_next();
        }
    }
}
