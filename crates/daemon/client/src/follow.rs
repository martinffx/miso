//! What a Client does to follow a Session: the Sessions it folds (`Replicas`), the call and
//! question waiting on the user, and when a prompt has ended (`PromptCalls`), which `Follow`
//! holds together because their order is what settles a prompt at the right moment. Pure: no IO,
//! and the caller owns the connection.

use std::fmt;

use miso_core::types::{LiveChange, TurnId};
use uuid::Uuid;

use crate::protocol::{Snapshot, Update};

mod prompt;
mod replicas;
mod waiting;

pub use prompt::{Answer, PromptCalls, REASON_GRACE, running};
pub use replicas::{Gap, Replicas, Subagent, Work};
pub use waiting::Waiting;

#[cfg(test)]
mod tests;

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
    pub fn resnapshot(&mut self, snapshot: Snapshot) {
        let before = self.replicas.root().clone();
        self.replicas.reattach(snapshot);
        self.prompts
            .snapshotted(&before, self.replicas.root(), self.replicas.seq());
    }

    /// The Sessions followed: the root and its Subagents, as the updates left them.
    pub fn replicas(&self) -> &Replicas {
        &self.replicas
    }

    /// The prompts of a request or a reply, which need no Session to read.
    pub fn prompts(&mut self) -> &mut PromptCalls {
        &mut self.prompts
    }

    /// The Sessions and the prompts borrowed together, for a prompt that reads the root it stands
    /// in while it changes.
    pub fn split(&mut self) -> (&Replicas, &mut PromptCalls) {
        (&self.replicas, &mut self.prompts)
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
