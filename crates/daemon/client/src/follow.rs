//! What a Client does to follow a Session: the Sessions it folds (`Replicas`), the call and
//! question waiting on the user, and when a prompt has ended (`PromptCalls`), which `Follow`
//! holds together because their order is what settles a prompt at the right moment. Pure: no IO,
//! and the caller owns the connection.

use std::collections::HashSet;
use std::fmt;

use miso_core::protocol::RequestId;
use miso_core::types::{LiveChange, TurnId};
use uuid::Uuid;

use crate::protocol::{Snapshot, Update};

mod assemble;
mod prompt;
mod replicas;
mod waiting;

pub use assemble::{Assembling, Assembly, Paged, Pages};
pub use prompt::{Answer, PromptCalls, REASON_GRACE, RootLoop, running};
pub use replicas::{Answered, Gap, Replicas, Subagent, Work};
pub use waiting::Waiting;

#[cfg(test)]
pub(crate) mod assemble_tests;
#[cfg(test)]
mod loading_tests;
#[cfg(test)]
mod tests;

/// Why a prompt is refused for Session `id` while it has work: the command that finishes it is
/// last.
pub fn busy_session(id: Uuid) -> String {
    format!(
        "the session is still working or has a prompt waiting; finish that first with\n\
         miso --resume {id}"
    )
}

/// One Client's following of a Session: the Sessions it folds, and the prompts it sent.
///
/// The two are one thing because the order they are given to each other is what settles a prompt
/// at the right moment: an update is folded into the Sessions before the prompts read them, so the
/// lines of a commit reach them as the Session then holds them and a new error comes after the
/// lines that stopped the prompt; a fresh Snapshot is followed before the prompts are matched to
/// it, so a prompt whose lines never came finds its item by its text.
pub struct Follow {
    replicas: Replicas,
    prompts: PromptCalls,
}

impl Follow {
    /// A Client following `replicas`, with no prompt sent yet.
    pub fn new(replicas: Replicas) -> Self {
        Self {
            replicas,
            prompts: PromptCalls::default(),
        }
    }

    /// Folds `update`, an update of the feed of Session `session_id`, and whether anything the
    /// Client shows changed. The root's committed lines, then its new error, reach the prompts
    /// once it is folded. After a `Gap` the caller asks for a Snapshot and drops every update until
    /// it has called `resnapshot`: a later line can fold over the missing ones without an error.
    pub fn apply(&mut self, session_id: Uuid, update: Update) -> Result<bool, Gap> {
        let before = self.replicas.root().clone();
        let root = session_id == before.id();
        let lines = match &update {
            Update::Committed { lines } if root => Some(lines.clone()),
            _ => None,
        };
        let error = match &update {
            Update::Live {
                change: LiveChange::Error(Some(error)),
                ..
            } if root => Some(error.clone()),
            _ => None,
        };
        let changed = self.replicas.apply(session_id, update)?;
        if let Some(lines) = lines {
            self.prompts
                .committed(&lines, &before, self.replicas.root());
        }
        if let Some(error) = error {
            self.prompts.errored(&error, self.replicas.root());
        }
        Ok(changed)
    }

    /// Follows `snapshot` instead, which is as fresh as the Daemon has: the Sessions are replaced
    /// first, and the prompts are then matched to them, since the lines they missed never came.
    /// Returns true if an unclaimed prompt matched several User Turns by text. A Client cannot
    /// safely decide or cancel work on the strength of such a match.
    pub fn resnapshot(&mut self, snapshot: Snapshot) -> bool {
        self.resnapshot_of(snapshot, RootLoop::Same)
    }

    /// As `resnapshot`, saying whether the root was loaded again since it was last followed.
    pub fn resnapshot_of(&mut self, snapshot: Snapshot, root_loop: RootLoop) -> bool {
        let before = self.replicas.root().clone();
        self.replicas.reattach(snapshot);
        let ambiguous = self.prompts.snapshotted(
            &before,
            self.replicas.root(),
            self.replicas.seq(),
            root_loop,
        );
        // An error that came while the Session was put together was told to no prompt.
        let error = self.replicas.root().live().error();
        if root_loop == RootLoop::Same
            && error != before.live().error()
            && let Some(error) = error
        {
            self.prompts.errored(error, self.replicas.root());
        }
        ambiguous
    }

    /// The Sessions followed, to ask for a Subagent's or drop it. Loading one touches nothing the
    /// prompts read; the root's updates go through `apply`.
    pub fn replicas_mut(&mut self) -> &mut Replicas {
        &mut self.replicas
    }

    /// The Sessions followed: the root and its Subagents, as the updates left them.
    pub fn replicas(&self) -> &Replicas {
        &self.replicas
    }

    /// The prompts of a request or a reply, which need no Session to read.
    pub fn prompts(&mut self) -> &mut PromptCalls {
        &mut self.prompts
    }

    /// Whether the root or a Subagent has work left, a queued turn that nothing will start
    /// included, so a prompt sent now would not be alone.
    pub fn is_busy(&self) -> bool {
        prompt::busy(self.replicas.root()) || self.replicas.subagents_unfinished()
    }

    /// The user items this Client sent itself, which are never echoed back.
    pub fn ours(&self) -> &HashSet<UserKey> {
        self.prompts.ours()
    }

    /// A prompt sent under `id`, before the request leaves, so no line can come first.
    pub fn begin(&mut self, id: RequestId, text: &str) {
        self.prompts.begin(id, text, self.replicas.root());
    }

    /// Whether the loop is working on a prompt of this Client.
    pub fn running_ours(&self) -> bool {
        self.prompts.running_ours(self.replicas.root())
    }

    /// Our Cancel `id` is being sent; returns the turn to name (`PromptCalls::cancelling`).
    pub fn cancelling(&mut self, id: RequestId) -> TurnId {
        self.prompts.cancelling(id, self.replicas.root())
    }

    /// The turn to name in a refused Cancel sent again as `id`, once it can be
    /// (`PromptCalls::retry`).
    pub fn retry(&mut self, id: RequestId) -> Option<TurnId> {
        self.prompts.retry(id, self.replicas.root())
    }

    /// The Cancels to send again after a lost connection (`PromptCalls::resend_cancels`).
    pub fn resend_cancels(&mut self) -> Vec<(RequestId, TurnId)> {
        self.prompts.resend_cancels(self.replicas.root())
    }

    /// The Pending Restorations to acknowledge, each returned once: those that hold only this
    /// Client's items (`PromptCalls::acknowledgeable`).
    pub fn acknowledgeable(&mut self) -> Vec<TurnId> {
        self.prompts.acknowledgeable(self.replicas.root())
    }

    /// The prompts that have ended, in the order they were sent. `subagents_unfinished` is asked
    /// only of a prompt that is otherwise settled.
    pub fn settle(
        &mut self,
        subagents_unfinished: impl FnOnce(&Replicas) -> bool,
    ) -> Vec<(RequestId, Answer)> {
        let replicas = &self.replicas;
        self.prompts
            .settle(replicas.root(), || subagents_unfinished(replicas))
    }
}

/// One user item: a User Turn holds items from several Clients, and an item has no id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct UserKey {
    pub turn: TurnId,
    pub index: usize,
}

impl fmt::Display for UserKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.turn, self.index)
    }
}
