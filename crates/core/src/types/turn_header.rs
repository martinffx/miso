//! What a `TurnUpserted` event carries: a turn without the items that arrive on their own
//! `ItemUpserted` events, so "items only arrive via `ItemUpserted`" is a type rule.

use std::sync::Arc;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::{
    AssistantTurn, AssistantTurnStatus, DelegatedMessageTurn, DelegatedResultTurn, SummaryTurn,
    Turn, TurnId, TurnStatus, UserItem, UserTurn, UserTurnStatus,
};

/// A user turn's header: everything but its snapshot tool items.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserTurnHeader {
    pub(super) id: TurnId,
    pub(super) started_at: DateTime<Utc>,
    pub(super) ended_at: DateTime<Utc>,
    pub(super) items: imbl::Vector<Arc<UserItem>>,
    pub(super) status: UserTurnStatus,
}

impl UserTurnHeader {
    pub fn items(&self) -> &imbl::Vector<Arc<UserItem>> {
        &self.items
    }
}

/// An assistant turn's header: everything but its items.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssistantTurnHeader {
    pub(super) id: TurnId,
    pub(super) started_at: DateTime<Utc>,
    pub(super) status: AssistantTurnStatus,
}

impl AssistantTurnHeader {
    pub fn status(&self) -> TurnStatus {
        self.status.tag()
    }
}

/// A turn as `TurnUpserted` carries it. User and assistant turns come without their item
/// fields; delegated results, delegated messages and summaries have none and travel whole.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TurnHeader {
    User(UserTurnHeader),
    Assistant(AssistantTurnHeader),
    DelegatedResult(DelegatedResultTurn),
    DelegatedMessage(DelegatedMessageTurn),
    Summary(SummaryTurn),
}

impl TurnHeader {
    pub fn id(&self) -> TurnId {
        match self {
            Self::User(h) => h.id,
            Self::Assistant(h) => h.id,
            Self::DelegatedResult(result) => result.id,
            Self::DelegatedMessage(message) => message.id,
            Self::Summary(summary) => summary.id,
        }
    }

    /// The id of a User Turn header and the number of items it holds.
    pub fn user_items(&self) -> Option<(TurnId, usize)> {
        match self {
            Self::User(h) => Some((h.id, h.items.len())),
            Self::Assistant(_)
            | Self::DelegatedResult(_)
            | Self::DelegatedMessage(_)
            | Self::Summary(_) => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn as_assistant(&self) -> Option<&AssistantTurnHeader> {
        match self {
            Self::Assistant(header) => Some(header),
            Self::User(_)
            | Self::DelegatedResult(_)
            | Self::DelegatedMessage(_)
            | Self::Summary(_) => None,
        }
    }

    /// A new turn from this header: it holds no items, whatever kind it is.
    pub(super) fn into_new_turn(self) -> Turn {
        match self {
            Self::User(h) => Turn::User(UserTurn {
                id: h.id,
                started_at: h.started_at,
                ended_at: h.ended_at,
                items: h.items,
                tool_items: imbl::Vector::new(),
                status: h.status,
            }),
            Self::Assistant(h) => Turn::Assistant(AssistantTurn {
                id: h.id,
                started_at: h.started_at,
                items: imbl::Vector::new(),
                status: h.status,
            }),
            Self::DelegatedResult(result) => Turn::DelegatedResult(result),
            Self::DelegatedMessage(message) => Turn::DelegatedMessage(message),
            Self::Summary(summary) => Turn::Summary(summary),
        }
    }

    /// The turn this header leaves in place of `held` (same kind): the header's fields with the
    /// items `held` already has. `None` when the kinds differ.
    pub(super) fn replacing(&self, held: &Turn) -> Option<Turn> {
        match (held, self) {
            (Turn::Assistant(held), Self::Assistant(h)) => Some(Turn::Assistant(AssistantTurn {
                id: h.id,
                started_at: h.started_at,
                items: held.items.clone(),
                status: h.status,
            })),
            (Turn::User(held), Self::User(h)) => Some(Turn::User(UserTurn {
                id: h.id,
                started_at: h.started_at,
                ended_at: h.ended_at,
                items: h.items.clone(),
                tool_items: held.tool_items.clone(),
                status: h.status,
            })),
            (Turn::DelegatedResult(_), Self::DelegatedResult(result)) => {
                Some(Turn::DelegatedResult(result.clone()))
            }
            (Turn::DelegatedMessage(_), Self::DelegatedMessage(message)) => {
                Some(Turn::DelegatedMessage(message.clone()))
            }
            (Turn::Summary(_), Self::Summary(summary)) => Some(Turn::Summary(summary.clone())),
            (
                Turn::User(_)
                | Turn::Assistant(_)
                | Turn::DelegatedResult(_)
                | Turn::DelegatedMessage(_)
                | Turn::Summary(_),
                _,
            ) => None,
        }
    }
}

/// The header of `turn`: its item fields are left out.
impl From<&Turn> for TurnHeader {
    fn from(turn: &Turn) -> Self {
        match turn {
            Turn::User(user) => Self::from(user),
            Turn::Assistant(assistant) => Self::from(assistant),
            Turn::DelegatedResult(result) => Self::DelegatedResult(result.clone()),
            Turn::DelegatedMessage(message) => Self::DelegatedMessage(message.clone()),
            Turn::Summary(summary) => Self::Summary(summary.clone()),
        }
    }
}

impl From<&UserTurn> for TurnHeader {
    fn from(user: &UserTurn) -> Self {
        Self::User(UserTurnHeader {
            id: user.id,
            started_at: user.started_at,
            ended_at: user.ended_at,
            items: user.items.clone(),
            status: user.status,
        })
    }
}

impl From<&AssistantTurn> for TurnHeader {
    fn from(assistant: &AssistantTurn) -> Self {
        Self::Assistant(AssistantTurnHeader {
            id: assistant.id,
            started_at: assistant.started_at,
            status: assistant.status,
        })
    }
}
