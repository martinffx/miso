//! What a Client does to follow a Session: the Sessions it folds, the calls and questions that wait
//! on the user, and when a prompt has ended. Pure: no IO, and the caller owns the connection.

use std::fmt;

use miso_core::types::TurnId;

mod prompt;
mod replicas;
mod waiting;

pub use prompt::{Answer, PromptCalls, REASON_GRACE, running};
pub use replicas::{Gap, Replicas, Subagent, Work};
pub use waiting::Waiting;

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
