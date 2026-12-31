use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use thiserror::Error;
use uuid::Uuid;

use super::decider::Decided;
use super::event::{SessionEvent, SessionField};
use super::piped_text::PipedText;
use super::tool_item::ToolItem;
use super::{ApprovedPlan, Item, Session, TurnHeader, TurnId, end_time_after};
use std::collections::HashSet;

mod intake;
mod shell;
pub use intake::Accumulation;
pub(super) use intake::UserTurnIntake;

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

    pub(super) fn with_status(&self, status: UserTurnStatus) -> Self {
        Self {
            status,
            ..self.clone()
        }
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) piped: Option<PipedText>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) plan: Option<ApprovedPlan>,
}

/// The status rules. A transition checks its status first and changes nothing when it refuses,
/// so the Session can apply it to a copy and swap that in only on `Ok`.
impl UserTurn {
    pub(super) fn has_tool_call_id(&self, call_id: &str) -> bool {
        self.tool_items.iter().any(|tool| tool.call_id() == call_id)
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
            piped: message.piped,
            plan: message.plan,
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl UserTurn {
    /// A turn holding one plain (no skill request) item per entry of
    /// `texts`, started and ended at `at`.
    pub fn for_test(id: TurnId, at: DateTime<Utc>, texts: &[&str], status: UserTurnStatus) -> Self {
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
                        piped: None,
                        plan: None,
                    })
                })
                .collect(),
            tool_items: imbl::Vector::new(),
            status,
        }
    }

    pub fn items_mut_for_test(&mut self) -> &mut imbl::Vector<Arc<UserItem>> {
        &mut self.items
    }

    pub fn tool_items_mut_for_test(&mut self) -> &mut imbl::Vector<Arc<ToolItem>> {
        &mut self.tool_items
    }

    #[cfg(test)]
    pub(crate) fn set_started_at_for_test(&mut self, at: DateTime<Utc>) {
        self.started_at = at;
    }

    pub fn set_status_for_test(&mut self, status: UserTurnStatus) {
        self.status = status;
    }

    /// Attaches `request` to every item already on the turn.
    pub fn with_skill_request(mut self, request: SkillRequest) -> Self {
        for item in &mut self.items {
            Arc::make_mut(item).skill_request = Some(request.clone());
        }
        self
    }

    pub fn with_tool_item(mut self, tool_item: ToolItem) -> Self {
        self.tool_items.push_back(Arc::new(tool_item));
        self
    }

    /// Appends a copy of the first item (skill request included).
    pub fn with_first_item_repeated(mut self) -> Self {
        let first = self.items[0].clone();
        self.items.push_back(first);
        self
    }

    /// Appends a plain item, as a later `append_to_user_turn` would.
    pub fn with_item(mut self, text: &str) -> Self {
        self.items.push_back(Arc::new(UserItem {
            text: text.to_string(),
            skill_request: None,
            piped: None,
            plan: None,
        }));
        self
    }
}

#[cfg(any(test, feature = "test-support"))]
impl UserItem {
    pub fn set_text_for_test(&mut self, text: String) {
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

    /// The Piped Text sent with this item, which no title, restoration or review shows.
    pub fn piped(&self) -> Option<&PipedText> {
        self.piped.as_ref()
    }

    /// The approved plan this item asks the model to build, which the Transcript shows.
    pub fn plan(&self) -> Option<&ApprovedPlan> {
        self.plan.as_ref()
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
    /// A settled User Shell Call turn, or an approved plan's turn that did not reach the model:
    /// prepared like Ready, but it starts no Provider call of its own.
    Recorded,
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
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct UserMessage {
    pub content: String,
    pub skill_request: Option<SkillRequest>,
    /// Piped Text, in memory only: `UserMessage` is the payload of `Action::ToolResponse`, whose
    /// wire form does not carry it.
    #[serde(skip)]
    pub piped: Option<PipedText>,
    /// The approved plan a new Session builds, in memory only for the same reason.
    #[serde(skip)]
    pub plan: Option<ApprovedPlan>,
}

impl UserMessage {
    pub fn with_skill(content: impl Into<String>, skill_request: SkillRequest) -> Self {
        Self {
            content: content.into(),
            skill_request: Some(skill_request),
            piped: None,
            plan: None,
        }
    }

    pub fn new(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
            skill_request: None,
            piped: None,
            plan: None,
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

/// The deciders for user turns: each reads the Session and returns the Session Events that make
/// the change durable. A user turn is upserted as a header without its snapshot tool items, which
/// are upserted once each.
impl Session {
    /// Queues a new Pending user turn. A session holds at most one; callers
    /// wanting to add to it use `append_to_user_turn`.
    pub fn create_pending_user_turn(
        &self,
        message: UserMessage,
    ) -> Result<Decided<TurnId>, UserTurnUpdateError> {
        if self.has_pending_user_turn() {
            return Err(UserTurnUpdateError::PendingUserTurnExists);
        }
        let id = Uuid::new_v4();
        let now = chrono::Utc::now();
        // A plan turn takes no later message: nothing typed may make it restorable.
        let accumulation = match message.plan {
            Some(_) => Accumulation::Closed,
            None => Accumulation::Open(id),
        };
        let turn = UserTurn {
            id,
            started_at: now,
            ended_at: now,
            items: imbl::Vector::unit(Arc::new(UserItem::from(message))),
            tool_items: imbl::Vector::new(),
            status: UserTurnStatus::Pending,
        };
        Ok(Decided {
            value: id,
            events: vec![user_header(self, turn)],
            accumulation: Some(accumulation),
        })
    }

    pub fn append_to_user_turn(
        &self,
        turn_id: TurnId,
        message: UserMessage,
    ) -> Result<Decided<()>, UserTurnUpdateError> {
        if !self.intake.accumulation.is_open_for(turn_id) {
            return Err(UserTurnUpdateError::ClosedUserTurn);
        }
        let mut user = self
            .user_turn_where(turn_id, |user| {
                matches!(
                    user.status,
                    UserTurnStatus::Pending | UserTurnStatus::Materializing | UserTurnStatus::Ready
                )
            })?
            .clone();
        user.items.push_back(Arc::new(UserItem::from(message)));
        user.ended_at = end_time_after(user.started_at);
        Ok(Decided::new((), vec![user_header(self, user)]))
    }

    pub fn start_user_turn_materialization(
        &self,
        turn_id: TurnId,
    ) -> Result<Decided<()>, UserTurnUpdateError> {
        self.decide_user_status(turn_id, UserTurnStatus::Materializing, |user| {
            matches!(user.status, UserTurnStatus::Pending | UserTurnStatus::Ready)
        })
    }

    pub fn attach_user_turn_snapshots(
        &self,
        turn_id: TurnId,
        snapshots: Vec<ToolItem>,
    ) -> Result<Decided<()>, UserTurnUpdateError> {
        if snapshots.is_empty() {
            return Err(UserTurnUpdateError::EmptySnapshotBatch);
        }
        if snapshots.iter().any(|tool| !is_user_context_result(tool)) {
            return Err(UserTurnUpdateError::InvalidUserSnapshot);
        }
        let mut call_ids = HashSet::new();
        if snapshots
            .iter()
            .map(|tool| tool.call_id())
            .any(|call_id| !call_ids.insert(call_id) || self.has_tool_call_id(call_id))
        {
            return Err(UserTurnUpdateError::InvalidUserSnapshot);
        }
        let mut user = self
            .user_turn_where(turn_id, |user| user.status == UserTurnStatus::Materializing)?
            .clone();
        let mut after = user.tool_items.back().map(|tool| tool.id);
        let mut events = Vec::with_capacity(snapshots.len() + 1);
        for tool in snapshots {
            let id = tool.id;
            events.push(SessionEvent::ItemUpserted {
                turn_id,
                after,
                item: Box::new(Item::Tool(tool)),
            });
            after = Some(id);
        }
        user.status = UserTurnStatus::Ready;
        events.push(user_header(self, user));
        Ok(Decided::new((), events))
    }

    pub fn mark_user_turn_ready(
        &self,
        turn_id: TurnId,
    ) -> Result<Decided<()>, UserTurnUpdateError> {
        self.decide_user_status(turn_id, UserTurnStatus::Ready, |user| {
            matches!(
                user.status,
                UserTurnStatus::Pending | UserTurnStatus::Materializing
            )
        })
    }

    // review-decision: a rejected User Turn's text stays in the Session Log after its restoration is acknowledged — the log is append-only with no compaction, it stays private to the user (0600/0700, ADR-0002), and ADR-0011 records the retention. Reconsider if compaction is added or Session Logs leave the user's machine.
    /// Removes a Pending or Materializing turn and records its text for restoration.
    pub fn reject_user_turn(
        &self,
        turn_id: TurnId,
    ) -> Result<Decided<Vec<UserItem>>, UserTurnUpdateError> {
        let user = self.user_turn_where(turn_id, |user| {
            matches!(
                user.status,
                UserTurnStatus::Pending | UserTurnStatus::Materializing
            )
        })?;
        let mut restorations = self.intake.pending_restorations.clone();
        restorations.push_back(RestoredUserTurn {
            turn_id,
            items: user.items.iter().map(|item| item.text.clone()).collect(),
        });
        Ok(Decided {
            value: user.items.iter().map(|item| (**item).clone()).collect(),
            events: vec![
                SessionEvent::TurnRemoved { turn_id },
                SessionEvent::SessionSet(SessionField::Restorations(restorations)),
            ],
            // Folding `TurnRemoved` closes accumulation on the turn.
            accumulation: None,
        })
    }

    pub fn select_ready_user_turns(&self) -> Decided<Vec<TurnId>> {
        if self.has_submitting_user_turn() {
            return Decided::new(Vec::new(), Vec::new());
        }
        // A plan that did not reach the model goes only with the user's next message.
        let takes_ready = self.has_ready_user_turn();
        let ready: Vec<&UserTurn> = self
            .turns
            .iter()
            .filter_map(|turn| turn.as_user())
            .filter(|user| match user.status {
                UserTurnStatus::Ready => true,
                UserTurnStatus::Recorded => takes_ready || !user.holds_approved_plan(),
                _ => false,
            })
            .collect();
        let selected: Vec<TurnId> = ready.iter().map(|user| user.id).collect();
        let events = ready
            .into_iter()
            .map(|user| user_header(self, user.with_status(UserTurnStatus::Submitting)))
            .collect();
        let mut accumulation = self.intake.accumulation;
        accumulation.close_if_any(&selected);
        Decided {
            value: selected,
            events,
            accumulation: Some(accumulation),
        }
    }

    pub fn mark_submitting_user_turns_done(
        &self,
        turn_ids: &[TurnId],
    ) -> Result<Decided<()>, UserTurnUpdateError> {
        self.decide_submitting_batch(turn_ids, Some(UserTurnStatus::Done))
    }

    pub fn revert_submitting_user_turns_to_ready(
        &self,
        turn_ids: &[TurnId],
    ) -> Result<Decided<()>, UserTurnUpdateError> {
        self.decide_submitting_batch(turn_ids, None)
    }

    /// Puts every submitting User Turn back to Ready, after a call that never accepted them.
    pub fn revert_all_submitting_user_turns_to_ready(
        &self,
    ) -> Result<Decided<()>, UserTurnUpdateError> {
        self.revert_submitting_user_turns_to_ready(&self.submitting_user_turn_ids())
    }

    /// Reopens accumulation on an existing turn (e.g. a `Pending` turn found
    /// again after session restore, where the runtime-only pointer was
    /// reset). Creating a turn opens accumulation itself; use this only to
    /// reopen a turn that already exists.
    pub fn reopen_accumulation(&self, turn_id: TurnId) -> Decided<()> {
        Decided {
            value: (),
            events: Vec::new(),
            accumulation: Some(Accumulation::Open(turn_id)),
        }
    }

    /// The user turn `turn_id`, if its status is one `accepts`.
    fn user_turn_where(
        &self,
        turn_id: TurnId,
        accepts: impl FnOnce(&UserTurn) -> bool,
    ) -> Result<&UserTurn, UserTurnUpdateError> {
        let user = self
            .turns
            .iter()
            .filter_map(|turn| turn.as_user())
            .find(|user| user.id == turn_id)
            .ok_or(UserTurnUpdateError::UnknownUserTurn)?;
        if accepts(user) {
            Ok(user)
        } else {
            Err(UserTurnUpdateError::InvalidUserTurnStatus)
        }
    }

    fn decide_user_status(
        &self,
        turn_id: TurnId,
        to: UserTurnStatus,
        accepts: impl FnOnce(&UserTurn) -> bool,
    ) -> Result<Decided<()>, UserTurnUpdateError> {
        let user = self.user_turn_where(turn_id, accepts)?;
        Ok(Decided::new(
            (),
            vec![user_header(self, user.with_status(to))],
        ))
    }

    /// `turn_ids` must be exactly the caller's snapshot of
    /// `submitting_user_turn_ids()` at the moment `select_ready_user_turns`
    /// handed it out; that status is recomputed here from `self.turns`
    /// rather than cached, so a batch requested against stale state is
    /// rejected instead of silently transitioning the wrong turns.
    ///
    /// `to` is the status the batch moves to; `None` reverts each turn to the status it was
    /// selected from (`UserTurn::returned_status`).
    fn decide_submitting_batch(
        &self,
        turn_ids: &[TurnId],
        to: Option<UserTurnStatus>,
    ) -> Result<Decided<()>, UserTurnUpdateError> {
        if turn_ids.is_empty() || self.submitting_user_turn_ids() != turn_ids {
            return Err(UserTurnUpdateError::InvalidUserTurnBatch);
        }
        let events = self
            .turns
            .iter()
            .filter_map(|turn| turn.as_user())
            .filter(|user| turn_ids.contains(&user.id))
            .map(|user| {
                let status = to.unwrap_or_else(|| user.returned_status());
                user_header(self, user.with_status(status))
            })
            .collect();
        Ok(Decided::new((), events))
    }
}

/// The event for a user turn: its header, never its snapshot tool items, which are upserted once
/// each.
pub(super) fn user_header(session: &Session, turn: UserTurn) -> SessionEvent {
    let after = session.logged_predecessor(Some(turn.id));
    SessionEvent::TurnUpserted {
        turn: TurnHeader::from(&turn),
        after,
    }
}
