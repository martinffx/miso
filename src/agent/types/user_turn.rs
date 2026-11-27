use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use thiserror::Error;
use uuid::Uuid;

use super::TurnId;
use super::tool_item::ToolItem;

mod intake;
pub(super) use intake::UserTurnIntake;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserTurn {
    id: TurnId,
    started_at: DateTime<Utc>,
    ended_at: DateTime<Utc>,
    items: imbl::Vector<Arc<UserItem>>,
    #[serde(default)]
    tool_items: imbl::Vector<Arc<ToolItem>>,
    status: UserTurnStatus,
}

impl UserTurn {
    pub fn id(&self) -> TurnId {
        self.id
    }

    pub fn started_at(&self) -> DateTime<Utc> {
        self.started_at
    }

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
    text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    skill_request: Option<SkillRequest>,
}

/// The status rules. A transition checks its status first and changes nothing when it refuses,
/// so the Session can apply it to a copy and swap that in only on `Ok`.
impl UserTurn {
    /// A new Pending turn holding `message`.
    fn pending(message: UserMessage) -> Self {
        let now = Utc::now();
        Self {
            id: Uuid::new_v4(),
            started_at: now,
            ended_at: now,
            items: imbl::Vector::unit(Arc::new(UserItem::from(message))),
            tool_items: imbl::Vector::new(),
            status: UserTurnStatus::Pending,
        }
    }

    /// Adds `message` while the turn is still open to input: not yet submitted.
    fn append(&mut self, message: UserMessage) -> Result<(), UserTurnUpdateError> {
        self.require(|status| {
            matches!(
                status,
                UserTurnStatus::Pending | UserTurnStatus::Materializing | UserTurnStatus::Ready
            )
        })?;
        self.items.push_back(Arc::new(UserItem::from(message)));
        self.ended_at = super::end_time_after(self.started_at);
        Ok(())
    }

    fn start_materialization(&mut self) -> Result<(), UserTurnUpdateError> {
        self.transition(
            |status| matches!(status, UserTurnStatus::Pending | UserTurnStatus::Ready),
            UserTurnStatus::Materializing,
        )
    }

    /// Stores the prepared context and marks the turn Ready; only a Materializing turn takes it.
    fn attach_snapshots(&mut self, snapshots: Vec<ToolItem>) -> Result<(), UserTurnUpdateError> {
        self.require(|status| status == UserTurnStatus::Materializing)?;
        self.tool_items.extend(snapshots.into_iter().map(Arc::new));
        self.status = UserTurnStatus::Ready;
        Ok(())
    }

    fn mark_ready(&mut self) -> Result<(), UserTurnUpdateError> {
        self.transition(
            |status| {
                matches!(
                    status,
                    UserTurnStatus::Pending | UserTurnStatus::Materializing
                )
            },
            UserTurnStatus::Ready,
        )
    }

    /// The restoration that replaces this turn if it is rejected: a Pending or Materializing
    /// turn only.
    fn rejection(&self) -> Result<RestoredUserTurn, UserTurnUpdateError> {
        self.require(|status| {
            matches!(
                status,
                UserTurnStatus::Pending | UserTurnStatus::Materializing
            )
        })?;
        Ok(self.restoration())
    }

    /// The restoration that replaces this turn when activation finds it Materializing.
    fn interrupted_materialization(&self) -> Option<RestoredUserTurn> {
        (self.status == UserTurnStatus::Materializing).then(|| self.restoration())
    }

    fn into_items(self) -> Vec<UserItem> {
        self.items.into_iter().map(Arc::unwrap_or_clone).collect()
    }

    /// Ready to Submitting. Callers pick Ready turns only.
    fn submit(&mut self) {
        debug_assert_eq!(self.status, UserTurnStatus::Ready);
        self.status = UserTurnStatus::Submitting;
    }

    /// Submitting to Done. Callers pick Submitting turns only.
    fn finish_submission(&mut self) {
        debug_assert_eq!(self.status, UserTurnStatus::Submitting);
        self.status = UserTurnStatus::Done;
    }

    /// Submitting back to Ready: a rolled-back submission, or a Session found mid-submission.
    /// Callers pick Submitting turns only.
    fn revert_submission(&mut self) {
        debug_assert_eq!(self.status, UserTurnStatus::Submitting);
        self.status = UserTurnStatus::Ready;
    }

    pub(super) fn has_tool_call_id(&self, call_id: &str) -> bool {
        self.tool_items.iter().any(|tool| tool.call_id() == call_id)
    }

    fn restoration(&self) -> RestoredUserTurn {
        RestoredUserTurn {
            turn_id: self.id,
            items: self.items.iter().map(|item| item.text.clone()).collect(),
        }
    }

    fn require(
        &self,
        accepts: impl FnOnce(UserTurnStatus) -> bool,
    ) -> Result<(), UserTurnUpdateError> {
        accepts(self.status)
            .then_some(())
            .ok_or(UserTurnUpdateError::InvalidUserTurnStatus)
    }

    fn transition(
        &mut self,
        accepts: impl FnOnce(UserTurnStatus) -> bool,
        to: UserTurnStatus,
    ) -> Result<(), UserTurnUpdateError> {
        self.require(accepts)?;
        self.status = to;
        Ok(())
    }
}

/// The context a User Turn may carry: the results of a `read` or `skill` call.
pub(super) fn is_user_context_result(tool: &ToolItem) -> bool {
    matches!(tool.name.as_str(), "read" | "skill")
        && matches!(
            tool.result(),
            Some(crate::tool::ToolResult::Completed { .. })
        )
        && tool.origin.is_user_context()
}

impl From<UserMessage> for UserItem {
    fn from(message: UserMessage) -> Self {
        Self {
            text: message.content,
            skill_request: message.skill_request,
        }
    }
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

    pub(crate) fn set_started_at_for_test(&mut self, at: DateTime<Utc>) {
        self.started_at = at;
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
