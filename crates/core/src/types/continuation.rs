//! Whether work that a stop of Miso cuts off may continue, and the rules the fold applies.

use serde::{Deserialize, Serialize};

use super::{Session, TurnHeader, TurnStatus, UserTurnStatus};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Continuation {
    /// Cut-off work continues. `cut_offs` counts the times it was cut off since the last
    /// progress.
    Allowed { cut_offs: u32 },
    /// The user stopped the work, so nothing continues it.
    Stopped,
}

impl Default for Continuation {
    fn default() -> Self {
        Self::Allowed { cut_offs: 0 }
    }
}

impl Continuation {
    pub(super) fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Progress restarts the count. A stop stays: only sending a message lifts it.
    pub(super) fn progressed(self) -> Self {
        match self {
            Self::Allowed { .. } => Self::default(),
            Self::Stopped => Self::Stopped,
        }
    }

    /// What upserting `turn` leaves. `is_new` tells a new turn from a replaced one, so that
    /// sending a recovered User Turn again is not progress: a restart loop would never end.
    pub(super) fn after_upsert(self, turn: &TurnHeader, is_new: bool) -> Self {
        match turn {
            TurnHeader::Assistant(header) if header.status() == TurnStatus::Finalized => {
                self.progressed()
            }
            TurnHeader::User(user) => {
                let next = if is_new { self.progressed() } else { self };
                // Submitting is the message being sent to the model, which lifts a stop.
                if user.status == UserTurnStatus::Submitting && next == Self::Stopped {
                    Self::default()
                } else {
                    next
                }
            }
            TurnHeader::Assistant(_)
            | TurnHeader::DelegatedResult(_)
            | TurnHeader::DelegatedMessage(_)
            | TurnHeader::Summary(_) => self,
        }
    }
}

impl Session {
    pub fn continuation(&self) -> Continuation {
        self.continuation
    }
}
