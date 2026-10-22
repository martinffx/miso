use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use thiserror::Error;

use super::TurnId;
use super::tool_item::ToolItem;

/// Which user turn, if any, is still open to receive further
/// `append_to_user_turn` calls. At most one turn is open at a time: the
/// pointer moves when a new turn is created or an existing one is
/// reopened (`Session::create_pending_user_turn`,
/// `Session::reopen_accumulation`), and it closes as a side effect of the
/// transition methods below rather than via a hand-written `= None` at each
/// call site. Runtime-only (`serde(skip)`): a freshly loaded session always
/// starts closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Accumulation {
    #[default]
    Closed,
    Open(TurnId),
}

impl Accumulation {
    pub(super) fn turn_id(self) -> Option<TurnId> {
        match self {
            Accumulation::Closed => None,
            Accumulation::Open(id) => Some(id),
        }
    }

    pub(super) fn is_open_for(self, id: TurnId) -> bool {
        self == Accumulation::Open(id)
    }

    /// Closes the accumulation, unconditionally.
    pub(super) fn close(&mut self) {
        *self = Accumulation::Closed;
    }

    /// Closes the accumulation if it is currently open on `id`; a no-op
    /// otherwise.
    pub(super) fn close_if(&mut self, id: TurnId) {
        if self.is_open_for(id) {
            self.close();
        }
    }

    /// Closes the accumulation if it is currently open on one of `ids`; a
    /// no-op otherwise.
    pub(super) fn close_if_any(&mut self, ids: &[TurnId]) {
        if let Accumulation::Open(id) = *self
            && ids.contains(&id)
        {
            self.close();
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserTurn {
    pub(super) id: TurnId,
    pub(super) started_at: DateTime<Utc>,
    pub(super) ended_at: DateTime<Utc>,
    pub(super) items: imbl::Vector<Arc<UserItem>>,
    #[serde(default)]
    pub(super) tool_items: imbl::Vector<Arc<ToolItem>>,
    pub(super) status: UserTurnStatus,
}

impl UserTurn {
    pub fn id(&self) -> TurnId {
        self.id
    }

    #[cfg(test)]
    pub fn started_at(&self) -> DateTime<Utc> {
        self.started_at
    }

    #[cfg(test)]
    pub fn ended_at(&self) -> DateTime<Utc> {
        self.ended_at
    }

    pub fn text(&self) -> String {
        self.items
            .iter()
            .map(|item| item.text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    pub fn status(&self) -> UserTurnStatus {
        self.status
    }

    pub fn tool_items(&self) -> &imbl::Vector<Arc<ToolItem>> {
        &self.tool_items
    }

    pub fn items(&self) -> &imbl::Vector<Arc<UserItem>> {
        &self.items
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserItem {
    pub(super) text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) skill_request: Option<SkillRequest>,
}

#[cfg(test)]
impl UserTurn {
    /// A turn holding one plain (no skill request) item per entry of
    /// `texts`, started and ended at `at`.
    pub(crate) fn for_test(
        id: TurnId,
        at: DateTime<Utc>,
        texts: &[&str],
        status: UserTurnStatus,
    ) -> Self {
        Self {
            id,
            started_at: at,
            ended_at: at,
            items: texts
                .iter()
                .map(|text| {
                    Arc::new(UserItem {
                        text: (*text).to_string(),
                        skill_request: None,
                    })
                })
                .collect(),
            tool_items: imbl::Vector::new(),
            status,
        }
    }

    pub(crate) fn items_mut_for_test(&mut self) -> &mut imbl::Vector<Arc<UserItem>> {
        &mut self.items
    }

    pub(crate) fn tool_items_mut_for_test(&mut self) -> &mut imbl::Vector<Arc<ToolItem>> {
        &mut self.tool_items
    }

    pub(crate) fn set_status_for_test(&mut self, status: UserTurnStatus) {
        self.status = status;
    }

    /// Attaches `request` to every item already on the turn.
    pub(crate) fn with_skill_request(mut self, request: SkillRequest) -> Self {
        for item in &mut self.items {
            Arc::make_mut(item).skill_request = Some(request.clone());
        }
        self
    }

    pub(crate) fn with_tool_item(mut self, tool_item: ToolItem) -> Self {
        self.tool_items.push_back(Arc::new(tool_item));
        self
    }

    /// Appends a copy of the first item (skill request included).
    pub(crate) fn with_first_item_repeated(mut self) -> Self {
        let first = self.items[0].clone();
        self.items.push_back(first);
        self
    }

    /// Appends a plain item, as a later `append_to_user_turn` would.
    pub(crate) fn with_item(mut self, text: &str) -> Self {
        self.items.push_back(Arc::new(UserItem {
            text: text.to_string(),
            skill_request: None,
        }));
        self
    }
}

#[cfg(test)]
impl UserItem {
    pub(crate) fn set_text_for_test(&mut self, text: String) {
        self.text = text;
    }
}

impl UserItem {
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn skill_request(&self) -> Option<&SkillRequest> {
        self.skill_request.as_ref()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoredUserTurn {
    pub turn_id: TurnId,
    pub items: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum UserTurnStatus {
    #[default]
    Pending,
    Materializing,
    Ready,
    Submitting,
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillRequest {
    pub name: String,
    #[serde(default)]
    pub arguments: String,
}

/// A user message arriving at the agent command boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserMessage {
    pub content: String,
    pub skill_request: Option<SkillRequest>,
}

impl UserMessage {
    pub fn with_skill(content: impl Into<String>, skill_request: SkillRequest) -> Self {
        Self {
            content: content.into(),
            skill_request: Some(skill_request),
        }
    }

    pub fn new(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            skill_request: None,
        }
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum UserTurnUpdateError {
    #[error("user turn is unknown")]
    UnknownUserTurn,
    #[error("a pending user turn already exists")]
    PendingUserTurnExists,
    #[error("user turn status does not permit this operation")]
    InvalidUserTurnStatus,
    #[error("user turn is closed to further accumulation")]
    ClosedUserTurn,
    #[error("user snapshot batch is empty")]
    EmptySnapshotBatch,
    #[error("user snapshot is invalid")]
    InvalidUserSnapshot,
    #[error("user turn batch does not match the current submission")]
    InvalidUserTurnBatch,
}
