use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;

use super::shell_permissions::ShellRules;
use crate::identity::{Same, same_vec, same_vec_by};

mod assistant_deciders;
mod assistant_turn;
mod decider;
mod delegation;
mod durable;
mod error;
pub(crate) mod event;
mod live;
mod note;
mod recovery_deciders;
mod rejection;
mod session_deciders;
mod settings;
mod text;
mod tool_deciders;
mod tool_item;
mod tool_lifecycle;
mod turn_header;
mod user_turn;

pub(crate) use delegation::SessionKind;
pub use delegation::SettleError;
pub use delegation::{
    AgentColor, AssignmentProvenance, DelegatedAssignment, DelegatedResultTurn, DelegationMetadata,
    ResultAttribution, ResultDeliveryState, RunOutcome,
};
pub(crate) use durable::RawSession;
pub use error::SessionValidationError;
pub(crate) use note::normalize_note;
pub use note::{ApprovalNote, NoteError};

pub use decider::{Decided, apply_certain_decider, apply_decider, apply_settings};
#[cfg(test)]
pub(crate) use decider::{
    apply_complete_reasoning, apply_model, apply_reasoning_effort, apply_reasoning_summary,
    apply_start_reasoning,
};
pub use decider::{apply_response_text, apply_start_assistant_turn};
pub(crate) use live::LiveChange;
pub use live::LiveState;
pub use settings::{CallSettings, Effort};
pub use text::Text;
pub(crate) use user_turn::Accumulation;
pub use user_turn::{
    RestoredUserTurn, SkillRequest, UserItem, UserMessage, UserTurn, UserTurnStatus,
    UserTurnUpdateError,
};
use user_turn::{UserTurnIntake, is_user_context_result};

pub(crate) use assistant_turn::AssistantTurnStatus;
pub use assistant_turn::{
    AssistantTurn, AssistantTurnUpdateError, Item, ReasoningItem, ReasoningItemStatus,
    ResponseItem, TurnStatus,
};

pub(crate) use tool_item::ToolItemOrigin;
pub use tool_item::{Approver, ToolItem, ToolItemStatus, ToolItemUpdateError, ToolKind};
pub(crate) use tool_lifecycle::ToolLifecycle;
pub(crate) use turn_header::TurnHeader;

/// Unique identifier for a session turn.
pub type TurnId = Uuid;

/// Unique identifier for a durable assistant item.
pub type ItemId = Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Session {
    kind: SessionKind,
    id: Uuid,
    todos: imbl::Vector<super::todo::TodoItem>,
    turns: imbl::Vector<Arc<Turn>>,
    #[serde(flatten)]
    intake: UserTurnIntake,
    #[serde(skip)]
    settings: CallSettings,
    #[serde(skip)]
    live: LiveState,
}

/// Two Sessions are the same when every field is: shared allocations by pointer, small values by
/// `==`. The destructuring is exhaustive, so a new field fails to compile until it is handled here.
impl Same for Session {
    fn same(&self, other: &Self) -> bool {
        let Session {
            kind,
            id,
            todos,
            turns,
            intake,
            settings:
                CallSettings {
                    model,
                    reasoning_effort,
                },
            live,
        } = self;
        let Session {
            kind: other_kind,
            id: other_id,
            todos: other_todos,
            turns: other_turns,
            intake: other_intake,
            settings:
                CallSettings {
                    model: other_model,
                    reasoning_effort: other_reasoning_effort,
                },
            live: other_live,
        } = other;
        id == other_id
            && reasoning_effort == other_reasoning_effort
            && model == other_model
            && kind.same(other_kind)
            && same_vec(todos, other_todos)
            && same_vec_by(turns, other_turns, |a, b| a.same(b))
            && intake.same(other_intake)
            && live.same(other_live)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Turn {
    User(UserTurn),
    Assistant(AssistantTurn),
    /// A Delegated Result is never root assistant speech: the compiler enforces
    /// that distinction by construction, where a Some(attribution) field on
    /// AssistantTurn previously relied on every reader remembering to check it.
    DelegatedResult(DelegatedResultTurn),
    Summary(SummaryTurn),
}

impl Turn {
    /// Thin accessor for the "give me the user turn, if this turn is one"
    /// check that used to be a repeated exhaustive match at every call site.
    pub fn as_user(&self) -> Option<&UserTurn> {
        match self {
            Turn::User(user) => Some(user),
            Turn::Assistant(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => None,
        }
    }

    #[cfg(test)]
    pub fn as_user_mut(&mut self) -> Option<&mut UserTurn> {
        match self {
            Turn::User(user) => Some(user),
            Turn::Assistant(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => None,
        }
    }

    /// Thin accessor for the "give me the assistant turn, if this turn is
    /// one" check that used to be a repeated exhaustive match at every call
    /// site.
    pub fn as_assistant(&self) -> Option<&AssistantTurn> {
        match self {
            Turn::Assistant(assistant) => Some(assistant),
            Turn::User(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => None,
        }
    }

    pub fn id(&self) -> TurnId {
        match self {
            Turn::User(user) => user.id(),
            Turn::Assistant(assistant) => assistant.id,
            Turn::DelegatedResult(result) => result.id,
            Turn::Summary(summary) => summary.id,
        }
    }

    pub fn as_assistant_mut(&mut self) -> Option<&mut AssistantTurn> {
        match self {
            Turn::Assistant(assistant) => Some(assistant),
            Turn::User(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SummaryTurn {
    id: TurnId,
    started_at: DateTime<Utc>,
    ended_at: DateTime<Utc>,
    summary: String,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            kind: SessionKind::root(),
            id: Uuid::new_v4(),
            turns: imbl::Vector::new(),
            todos: imbl::Vector::new(),
            settings: CallSettings::default(),
            intake: UserTurnIntake::default(),
            live: LiveState::default(),
        }
    }
}

impl Session {
    /// The exhaustive form: `SessionKind::Root` vs `SessionKind::Delegated`.
    /// Prefer this over `delegation()`/`delegation_mut()` wherever the code
    /// needs to branch on root-vs-child, so an unhandled state is a compile
    /// error instead of a runtime `.expect()`/`.unwrap()`.
    pub(crate) fn kind(&self) -> &SessionKind {
        &self.kind
    }

    /// A delegated child session, born `Delegated`: there is no way to turn an
    /// existing session into a child afterwards.
    pub(crate) fn delegated(settings: CallSettings, metadata: DelegationMetadata) -> Self {
        Self {
            kind: SessionKind::Delegated(Arc::new(metadata)),
            settings,
            ..Self::default()
        }
    }

    /// A root Session whose stored Model ID is the settings' one, so the durable `kind` (which
    /// the log records) follows the settings.
    pub fn with_settings(settings: CallSettings) -> Self {
        let kind = SessionKind::Root {
            shell: ShellRules::default(),
            model: Some(settings.model.clone()),
        };
        Self {
            kind,
            settings,
            ..Self::default()
        }
    }

    pub fn id(&self) -> Uuid {
        self.id
    }

    pub fn settings(&self) -> &CallSettings {
        &self.settings
    }

    pub fn turns(&self) -> &imbl::Vector<Arc<Turn>> {
        &self.turns
    }

    /// The latest turn's id, or the nil id (which no turn has) while the Session has no turns.
    pub fn current_turn_id(&self) -> TurnId {
        self.turns.back().map(|turn| turn.id()).unwrap_or_default()
    }

    /// A root Session with no turns is never written as a new record, so resuming never lands on
    /// an empty one. Its existing record may be overwritten to hold Pending Restorations until
    /// the UI acknowledges them.
    pub fn is_root_without_turns(&self) -> bool {
        matches!(self.kind, SessionKind::Root { .. }) && self.turns.is_empty()
    }

    pub fn live(&self) -> &LiveState {
        &self.live
    }

    pub(crate) fn live_mut(&mut self) -> &mut LiveState {
        &mut self.live
    }

    pub fn todos(&self) -> &imbl::Vector<super::todo::TodoItem> {
        &self.todos
    }

    /// The shell Permission Rules stored on this Session. Always empty for a Delegated Session.
    pub(crate) fn shell_rules(&self) -> &ShellRules {
        static NONE: std::sync::LazyLock<ShellRules> =
            std::sync::LazyLock::new(ShellRules::default);
        match &self.kind {
            SessionKind::Root { shell, .. } => shell,
            SessionKind::Delegated(_) => &NONE,
        }
    }

    pub fn has_active_assistant_turn(&self) -> bool {
        self.open_assistant_turn().is_some()
    }

    pub fn has_assistant_continuation_ready(&self) -> bool {
        self.awaiting_assistant_turn().is_some() && !self.has_open_tool_item()
    }

    /// The executable and question calls of a response that is complete (the open turn is
    /// `AwaitingToolResponse`) and fully prepared.
    fn answerable_tools(&self) -> Vec<&ToolItem> {
        self.awaiting_assistant_turn()
            .map(AssistantTurn::answerable_tools)
            .unwrap_or_default()
    }

    /// The calls waiting on the user's approval, in call order. Empty until the response is
    /// complete and every call in it has been prepared.
    pub fn awaiting_approvals(&self) -> Vec<&ToolItem> {
        self.answerable_tools()
            .into_iter()
            .filter(|tool| tool.status() == ToolItemStatus::AwaitingApproval)
            .collect()
    }

    /// Every question waiting for the user's answer, in call order, with its request. Empty until
    /// the response is complete. Whether other calls still wait does not matter: any listed
    /// question can be answered.
    pub fn asked_questions(
        &self,
    ) -> Vec<(ItemId, crate::agent::question::ValidatedQuestionRequest)> {
        self.answerable_tools()
            .into_iter()
            .filter(|tool| tool.lifecycle.is_asked())
            .filter_map(|tool| Some((tool.id, tool.question_request()?)))
            .collect()
    }

    pub fn has_open_tool_item(&self) -> bool {
        self.open_assistant_turn()
            .is_some_and(AssistantTurn::has_open_tool)
    }

    pub fn provider_tool_item(&self, tool_item_id: ItemId) -> Option<&ToolItem> {
        self.turns.iter().find_map(|turn| {
            turn.as_assistant()?
                .items()
                .iter()
                .find_map(|item| match &**item {
                    Item::Tool(tool) if tool.id == tool_item_id && tool.origin.is_provider() => {
                        Some(tool)
                    }
                    Item::Response(_) | Item::Reasoning(_) | Item::Tool(_) => None,
                })
        })
    }

    pub fn tool_item_status(&self, tool_item_id: ItemId) -> Option<ToolItemStatus> {
        self.turns.iter().find_map(|turn| {
            turn.as_assistant()?
                .items()
                .iter()
                .find_map(|item| match &**item {
                    Item::Tool(tool) if tool.id == tool_item_id => Some(tool.status()),
                    Item::Response(_) | Item::Reasoning(_) | Item::Tool(_) => None,
                })
        })
    }

    pub fn is_in_flight(&self) -> bool {
        self.streaming_assistant_turn().is_some()
    }

    /// Whether this Session has work in progress that should not be cut off, which is what holds
    /// a root live with no Client attached. The root's loop evaluates it together with its own
    /// state (the start latch, a child's Wake signal, the queued commands). Counted:
    /// - a User Turn that is Pending, Materializing or Submitting;
    /// - a Streaming Assistant Turn, or one awaiting its tool responses with no open call, or an
    ///   open call that is neither awaiting approval nor an asked question;
    /// - a Delegated Result whose delivery is Submitting;
    /// - a listed child whose run is unsettled, unless it is parked (it has an open assistant
    ///   turn and nothing in it is executing).
    ///
    /// Not counted: a Pending Delegated Result, because a delivery that fails before acceptance
    /// keeps it Pending with nothing to retry it; a Summary; a Ready User Turn, for the same
    /// reason; and a call parked on an approval or a question, since nothing proceeds until a
    /// Client answers.
    pub(crate) fn is_executing(&self) -> bool {
        let asked: std::collections::HashSet<ItemId> = self
            .asked_questions()
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        self.turns.iter().any(|turn| match &**turn {
            Turn::User(user) => matches!(
                user.status(),
                UserTurnStatus::Pending
                    | UserTurnStatus::Materializing
                    | UserTurnStatus::Submitting
            ),
            Turn::Assistant(assistant) => Self::assistant_executing(assistant, &asked),
            Turn::DelegatedResult(_) | Turn::Summary(_) => false,
        }) || self.has_submitting_child_results()
            || self.live.children().iter().any(|(_, child)| {
                child.delegation().is_some_and(|run| !run.is_settled())
                    && (!child.has_active_assistant_turn() || child.is_executing())
            })
    }

    fn assistant_executing(
        turn: &AssistantTurn,
        asked: &std::collections::HashSet<ItemId>,
    ) -> bool {
        match turn.status() {
            TurnStatus::Streaming => true,
            TurnStatus::AwaitingToolResponse => {
                let mut open = turn
                    .items()
                    .iter()
                    .filter_map(|item| match &**item {
                        Item::Tool(tool) if tool.status().is_open() => Some(tool),
                        Item::Tool(_) | Item::Response(_) | Item::Reasoning(_) => None,
                    })
                    .peekable();
                // No open call: every result is in and the continuation is next.
                open.peek().is_none()
                    || open.any(|tool| {
                        tool.status() != ToolItemStatus::AwaitingApproval
                            && !asked.contains(&tool.id())
                    })
            }
            TurnStatus::Finalized | TurnStatus::Interrupted => false,
        }
    }

    pub fn last_turn_interrupted(&self) -> bool {
        self.turns
            .iter()
            .rev()
            .find_map(|turn| turn.as_assistant().map(AssistantTurn::is_interrupted))
            .unwrap_or(false)
    }

    /// The single search the five near-identical "find the last/current
    /// assistant turn" helpers below share: scan from the newest turn for
    /// the last one that is an assistant turn matching `predicate`.
    fn last_assistant_turn(
        &self,
        predicate: impl Fn(&AssistantTurn) -> bool,
    ) -> Option<&AssistantTurn> {
        self.turns
            .iter()
            .rev()
            .find_map(|turn| turn.as_assistant().filter(|assistant| predicate(assistant)))
    }

    fn last_assistant_index(&self, predicate: impl Fn(&AssistantTurn) -> bool) -> Option<usize> {
        let last = self.turns.len().checked_sub(1)?;
        (0..=last)
            .rev()
            .find(|&index| self.turns[index].as_assistant().is_some_and(&predicate))
    }

    /// Copies the turn on write, so callers decide to change it first (see `tool_in_turn_mut`).
    fn last_assistant_turn_mut(
        &mut self,
        predicate: impl Fn(&AssistantTurn) -> bool,
    ) -> Option<&mut AssistantTurn> {
        let index = self.last_assistant_index(predicate)?;
        Arc::make_mut(self.turns.get_mut(index)?).as_assistant_mut()
    }

    fn streaming_assistant_turn(&self) -> Option<&AssistantTurn> {
        self.last_assistant_turn(AssistantTurn::is_streaming)
    }

    fn streaming_assistant_turn_mut(&mut self) -> Option<&mut AssistantTurn> {
        self.last_assistant_turn_mut(AssistantTurn::is_streaming)
    }

    fn awaiting_assistant_turn(&self) -> Option<&AssistantTurn> {
        self.last_assistant_turn(AssistantTurn::is_awaiting_tool_response)
    }

    fn open_assistant_turn(&self) -> Option<&AssistantTurn> {
        self.last_assistant_turn(AssistantTurn::is_open)
    }

    fn has_tool_call_id(&self, call_id: &str) -> bool {
        self.turns.iter().any(|turn| match &**turn {
            Turn::User(user) => user.has_tool_call_id(call_id),
            Turn::Assistant(assistant) => assistant.has_tool_call_id(call_id),
            Turn::DelegatedResult(_) | Turn::Summary(_) => false,
        })
    }
}

/// Wall-clock end time for a turn that started at `started_at`, clamped so
/// a clock step backwards can't put the end before the start.
fn end_time_after(started_at: DateTime<Utc>) -> DateTime<Utc> {
    Utc::now().max(started_at)
}

#[cfg(test)]
mod test_support;

#[cfg(test)]
pub(crate) use test_support::fixture_tool_result;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod common_tool_tests;

#[cfg(test)]
mod delegation_tests;

#[cfg(test)]
mod transition_guard_tests;

#[cfg(test)]
mod baseline_tests;

#[cfg(test)]
mod same_tests;
