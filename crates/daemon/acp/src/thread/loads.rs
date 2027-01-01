//! Loading the Subagents a Snapshot lists. The running ones are asked for at once. The finished
//! ones are asked for one after another, each dropped once the editor was sent it, so at most one
//! finished Session is held.

use std::collections::VecDeque;

use uuid::Uuid;

use super::recover::Recovery;
use super::{Owner, Stop};
use miso_client::{ChildSnapshot, ClientCall, SubagentParams};
use miso_core::protocol::RequestId;

/// The finished Subagents still to load, and the one asked for.
#[derive(Default)]
pub(super) struct Finished {
    queue: VecDeque<Uuid>,
    asked: Option<RequestId>,
}

impl Owner {
    /// After attaching: asks for each running Subagent, and starts on the finished ones. An
    /// editor with no child threads is shown nothing of those, so they are left unloaded.
    pub(super) fn load_listed(&mut self) {
        for (ask, subagent_id) in self.follow.replicas_mut().ask_running() {
            self.ask_subagent(ask, subagent_id);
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
            if let Some(ask) = self.follow.replicas_mut().ask_finished(subagent_id) {
                self.finished.asked = Some(ask);
                self.ask_subagent(ask, subagent_id);
            }
        }
    }

    // A write that fails is followed by the drop, which reconnects and asks again.
    fn ask_subagent(&self, ask: RequestId, subagent_id: Uuid) {
        let call = ClientCall::Subagent(SubagentParams {
            session_id: self.session(),
            subagent_id,
        });
        self.send_call(ask, call);
    }

    /// The Daemon answered `ask` with a Subagent's Session: the editor is sent it, and then the
    /// next finished one is asked for.
    pub(super) fn subagent_answered(
        &mut self,
        ask: RequestId,
        child: ChildSnapshot,
    ) -> Result<(), Stop> {
        // One that answers before a Snapshot does is older than it.
        if self.recovery != Recovery::Following || !self.follow.replicas_mut().answered(ask, child)
        {
            return Ok(());
        }
        self.settle_updates()?;
        self.asked_and_answered(ask);
        Ok(())
    }

    /// The Daemon refused call `ask`; whether it asked for a Subagent, which is then left out.
    pub(super) fn subagent_refused(&mut self, ask: RequestId, reason: &str) -> bool {
        if self.recovery != Recovery::Following {
            return false;
        }
        let Some(subagent_id) = self.follow.replicas_mut().refused(ask) else {
            return false;
        };
        tracing::warn!(%subagent_id, reason, "leaving out a Subagent that did not load");
        self.asked_and_answered(ask);
        true
    }

    fn asked_and_answered(&mut self, ask: RequestId) {
        if self.finished.asked == Some(ask) {
            self.finished.asked = None;
            self.load_next();
        }
    }
}
