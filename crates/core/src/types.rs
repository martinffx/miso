use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;

use super::mcp_permissions::McpRules;
use super::shell_permissions::ShellRules;
use crate::identity::{Same, same_vec, same_vec_by};

mod active_plan;
mod plan_review;
pub use plan_review::{ApprovedPlan, BuildContext, PlanDecision, PlanReview};
mod assistant_deciders;
mod assistant_turn;
mod context_breakdown;
mod continuation;
mod decider;
mod delegated_message;
mod delegation;
mod draft_turns;
mod durable;
mod error;
pub mod event;
mod excerpt;
pub use excerpt::Excerpt;
mod executing;
mod external_activity;
pub use external_activity::{ActivityUpdate, ExternalActivity, ExternalStatus};
mod live;
mod note;
mod part;
pub use part::PageTurn;
mod piped_text;
mod recovery_deciders;
mod rejection;
mod runtime;
mod session_deciders;
mod settings;
mod text;
mod title;
mod tool_deciders;
mod tool_item;
mod tool_lifecycle;
mod turn_header;
mod usage;
mod user_turn;

pub use active_plan::ActivePlan;
pub use context_breakdown::{ContextBreakdown, ContextItem, ContextKind, MessageKind};
pub use continuation::{Continuation, MAX_CUT_OFFS};
pub use delegated_message::{
    DelegatedMessageStatus, DelegatedMessageTurn, MessageContent, Recipient,
};
pub use delegation::SessionKind;
pub use delegation::{
    AgentColor, AssignmentProvenance, DelegatedAssignment, DelegatedResultTurn, DelegationMetadata,
    ResultAttribution, ResultDeliveryState, RunOutcome,
};
pub use delegation::{AssignmentStart, OpenError, SettleError};
pub use durable::RawSession;
pub use error::SessionValidationError;
pub use note::normalize_note;
pub use note::{ApprovalNote, NoteError};
pub use piped_text::{PipedText, PipedTextError};
pub use runtime::{
    AcpSessionId, ExternalChoice, ExternalOption, ExternalPermission, RuntimeCapabilities,
    SessionRuntime,
};

pub use decider::apply_decider;
#[cfg(any(test, feature = "test-support"))]
pub use decider::{Decided, apply_certain_decider, apply_settings};
#[cfg(any(test, feature = "test-support"))]
pub use decider::{apply_complete_reasoning, apply_model, apply_reasoning_summary};
#[cfg(test)]
pub(crate) use decider::{apply_reasoning_effort, apply_start_reasoning};
#[cfg(any(test, feature = "test-support"))]
pub use decider::{apply_response_text, apply_start_assistant_turn};
pub use live::LiveChange;
pub use live::{LiveState, McpServerState, McpState, McpStatus};
pub use settings::{CallSettings, Effort};
pub use text::Text;
pub use usage::{
    CallCost, CallUsage, ContextFill, ModelUsage, SessionUsage, TurnOutput, UnattributedUsage,
};
pub use user_turn::Accumulation;
pub use user_turn::{
    RestoredUserTurn, SkillRequest, UserItem, UserMessage, UserTurn, UserTurnStatus,
    UserTurnUpdateError,
};
use user_turn::{UserTurnIntake, is_user_context_result};

pub use assistant_turn::{
    AssistantTurn, AssistantTurnUpdateError, Item, ReasoningItem, ReasoningItemStatus,
    ResponseItem, TurnStatus,
};
pub use assistant_turn::{AssistantTurnStatus, InterruptCause};

pub use tool_item::ToolItemOrigin;
pub use tool_item::{
    Approver, GateReview, ReviewReason, ReviewReasonError, ToolItem, ToolItemStatus,
    ToolItemUpdateError, ToolKind,
};
pub use tool_lifecycle::ToolLifecycle;
pub use turn_header::TurnHeader;

/// Unique identifier for a session turn.
pub type TurnId = Uuid;

/// Unique identifier for a durable assistant item.
pub type ItemId = Uuid;

/// Turns in order, shared between the versions of what holds them.
pub type Turns = imbl::Vector<Arc<Turn>>;

pub type Todos = imbl::Vector<super::todo::TodoItem>;

pub type Restorations = imbl::Vector<RestoredUserTurn>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Session {
    kind: SessionKind,
    #[serde(skip_serializing_if = "SessionRuntime::is_native")]
    runtime: Arc<SessionRuntime>,
    id: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    active_plan: Option<ActivePlan>,
    todos: imbl::Vector<super::todo::TodoItem>,
    #[serde(skip_serializing_if = "SessionUsage::is_empty")]
    usage: SessionUsage,
    turns: imbl::Vector<Arc<Turn>>,
    /// The turns a Client holds only a marker of (`is_oversized`); never logged.
    #[serde(skip)]
    oversized: imbl::OrdSet<TurnId>,
    #[serde(skip_serializing_if = "Continuation::is_default")]
    continuation: Continuation,
    #[serde(skip_serializing_if = "Option::is_none")]
    mode: Option<Arc<str>>,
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
            runtime,
            id,
            active_plan,
            todos,
            usage,
            turns,
            oversized,
            continuation,
            mode,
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
            runtime: other_runtime,
            id: other_id,
            active_plan: other_active_plan,
            todos: other_todos,
            usage: other_usage,
            turns: other_turns,
            oversized: other_oversized,
            continuation: other_continuation,
            mode: other_mode,
            intake: other_intake,
            settings:
                CallSettings {
                    model: other_model,
                    reasoning_effort: other_reasoning_effort,
                },
            live: other_live,
        } = other;
        id == other_id
            && runtime.same(other_runtime)
            && reasoning_effort == other_reasoning_effort
            && model == other_model
            && kind.same(other_kind)
            && active_plan == other_active_plan
            && same_vec(todos, other_todos)
            && usage == other_usage
            && same_vec_by(turns, other_turns, |a, b| a.same(b))
            && oversized == other_oversized
            && continuation == other_continuation
            && mode == other_mode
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
    /// What the user sent a Subagent directly. It is not a User Turn: it never steers or starts a
    /// Provider Call.
    DelegatedMessage(DelegatedMessageTurn),
    Summary(SummaryTurn),
}

impl Turn {
    /// Thin accessor for the "give me the user turn, if this turn is one"
    /// check that used to be a repeated exhaustive match at every call site.
    pub fn as_user(&self) -> Option<&UserTurn> {
        match self {
            Turn::User(user) => Some(user),
            Turn::Assistant(_)
            | Turn::DelegatedResult(_)
            | Turn::DelegatedMessage(_)
            | Turn::Summary(_) => None,
        }
    }

    #[cfg(test)]
    pub fn as_user_mut(&mut self) -> Option<&mut UserTurn> {
        match self {
            Turn::User(user) => Some(user),
            Turn::Assistant(_)
            | Turn::DelegatedResult(_)
            | Turn::DelegatedMessage(_)
            | Turn::Summary(_) => None,
        }
    }

    /// Thin accessor for the "give me the assistant turn, if this turn is
    /// one" check that used to be a repeated exhaustive match at every call
    /// site.
    pub fn as_assistant(&self) -> Option<&AssistantTurn> {
        match self {
            Turn::Assistant(assistant) => Some(assistant),
            Turn::User(_)
            | Turn::DelegatedResult(_)
            | Turn::DelegatedMessage(_)
            | Turn::Summary(_) => None,
        }
    }

    pub fn id(&self) -> TurnId {
        match self {
            Turn::User(user) => user.id(),
            Turn::Assistant(assistant) => assistant.id,
            Turn::DelegatedResult(result) => result.id,
            Turn::DelegatedMessage(message) => message.id,
            Turn::Summary(summary) => summary.id,
        }
    }

    pub fn as_assistant_mut(&mut self) -> Option<&mut AssistantTurn> {
        match self {
            Turn::Assistant(assistant) => Some(assistant),
            Turn::User(_)
            | Turn::DelegatedResult(_)
            | Turn::DelegatedMessage(_)
            | Turn::Summary(_) => None,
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
            runtime: Arc::default(),
            id: Uuid::new_v4(),
            turns: imbl::Vector::new(),
            oversized: imbl::OrdSet::new(),
            active_plan: None,
            todos: imbl::Vector::new(),
            usage: SessionUsage::default(),
            continuation: Continuation::default(),
            mode: None,
            settings: CallSettings::default(),
            intake: UserTurnIntake::default(),
            live: LiveState::default(),
        }
    }
}

impl Session {
    /// A root Session with nothing in it under `id`: one that had no turns, and so no log, is
    /// made again under the id its Clients know.
    pub fn empty_root(id: Uuid) -> Self {
        Self {
            id,
            ..Self::default()
        }
    }

    /// The exhaustive form: `SessionKind::Root` vs `SessionKind::Delegated`.
    /// Prefer this over `delegation()`/`delegation_mut()` wherever the code
    /// needs to branch on root-vs-child, so an unhandled state is a compile
    /// error instead of a runtime `.expect()`/`.unwrap()`.
    pub fn kind(&self) -> &SessionKind {
        &self.kind
    }

    /// A delegated child session, born `Delegated`: there is no way to turn an
    /// existing session into a child afterwards.
    pub fn delegated(settings: CallSettings, metadata: DelegationMetadata) -> Self {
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
            mcp: Box::default(),
            model: Some(settings.model.clone()),
            auto_approval: false,
            yolo: false,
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

    /// This Session with no turns: its state, as a `turns` reply carries it.
    pub fn without_turns(&self) -> Self {
        Self {
            turns: imbl::Vector::new(),
            ..self.clone()
        }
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

    /// A root with no turns and no Pending Restorations has no Session Log, so it cannot be
    /// resumed.
    pub fn has_no_log(&self) -> bool {
        self.is_root_without_turns() && self.pending_restorations().is_empty()
    }

    pub fn live(&self) -> &LiveState {
        &self.live
    }

    pub fn live_mut(&mut self) -> &mut LiveState {
        &mut self.live
    }

    pub fn active_plan(&self) -> Option<&ActivePlan> {
        self.active_plan.as_ref()
    }

    pub fn todos(&self) -> &imbl::Vector<super::todo::TodoItem> {
        &self.todos
    }

    pub fn usage(&self) -> &SessionUsage {
        &self.usage
    }

    /// Whether Yolo Mode is on. Always false for a Delegated Session.
    pub fn yolo(&self) -> bool {
        matches!(self.kind, SessionKind::Root { yolo: true, .. })
    }

    /// The shell Permission Rules stored on this Session. Always empty for a Delegated Session.
    pub fn shell_rules(&self) -> &ShellRules {
        static NONE: std::sync::LazyLock<ShellRules> =
            std::sync::LazyLock::new(ShellRules::default);
        match &self.kind {
            SessionKind::Root { shell, .. } => shell,
            SessionKind::Delegated(_) => &NONE,
        }
    }

    /// The MCP Rules stored on this Session. Always empty for a Delegated Session.
    pub fn mcp_rules(&self) -> &McpRules {
        static NONE: std::sync::LazyLock<McpRules> = std::sync::LazyLock::new(McpRules::default);
        match &self.kind {
            SessionKind::Root { mcp, .. } => mcp,
            SessionKind::Delegated(_) => &NONE,
        }
    }

    /// Whether this root Session has auto-approval enabled. Always `false` for a Delegated Session.
    pub fn auto_approval(&self) -> bool {
        match &self.kind {
            SessionKind::Root { auto_approval, .. } => *auto_approval,
            SessionKind::Delegated(_) => false,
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

    /// All calls awaiting an approval decision (whether `Manual`, `Reviewing`, or `Escalated`), in
    /// call order. Empty until the response is complete and every call in it has been prepared.
    pub fn gated_calls(&self) -> Vec<&ToolItem> {
        self.answerable_tools()
            .into_iter()
            .filter(|tool| tool.status() == ToolItemStatus::AwaitingApproval)
            .collect()
    }

    /// The calls waiting on the user's approval (the Prompt), in call order. Excludes calls
    /// currently under automated Review (`GateReview::Reviewing`). Empty until the response is
    /// complete and every call in it has been prepared.
    pub fn awaiting_approvals(&self) -> Vec<&ToolItem> {
        self.gated_calls()
            .into_iter()
            .filter(|tool| !tool.is_reviewing())
            .collect()
    }

    /// Every question waiting for the user's answer, in call order, with its request. Empty until
    /// the response is complete. Whether other calls still wait does not matter: any listed
    /// question can be answered.
    pub fn asked_questions(&self) -> Vec<(ItemId, crate::question::ValidatedQuestionRequest)> {
        self.answerable_tools()
            .into_iter()
            .filter(|tool| tool.kind() == ToolKind::Question && tool.lifecycle.is_asked())
            .filter_map(|tool| Some((tool.id, tool.question_request()?)))
            .collect()
    }

    /// A review becomes answerable only after the provider finishes streaming.
    pub fn plan_review(&self) -> Option<&PlanReview> {
        self.answerable_tools()
            .into_iter()
            .find_map(|tool| tool.lifecycle.plan_review())
    }

    pub fn pending_plan_review(&self) -> Option<&PlanReview> {
        self.open_assistant_turn()?
            .items()
            .iter()
            .find_map(|item| match &**item {
                Item::Tool(tool) => tool.lifecycle.plan_review(),
                _ => None,
            })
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
                    Item::External(_) | Item::Response(_) | Item::Reasoning(_) | Item::Tool(_) => {
                        None
                    }
                })
        })
    }

    /// The status of Tool Item `tool_item_id`, whether an Assistant Turn or a User Turn holds it.
    pub fn tool_item_status(&self, tool_item_id: ItemId) -> Option<ToolItemStatus> {
        self.turns.iter().find_map(|turn| {
            let user = turn
                .as_user()
                .and_then(|user| {
                    user.tool_items()
                        .iter()
                        .find(|tool| tool.id == tool_item_id)
                })
                .map(|tool| tool.status());
            user.or_else(|| {
                turn.as_assistant()?
                    .items()
                    .iter()
                    .find_map(|item| match &**item {
                        Item::Tool(tool) if tool.id == tool_item_id => Some(tool.status()),
                        Item::External(_)
                        | Item::Response(_)
                        | Item::Reasoning(_)
                        | Item::Tool(_) => None,
                    })
            })
        })
    }

    pub fn is_in_flight(&self) -> bool {
        self.streaming_assistant_turn().is_some()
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
            Turn::DelegatedResult(_) | Turn::DelegatedMessage(_) | Turn::Summary(_) => false,
        })
    }
}

/// Wall-clock end time for a turn that started at `started_at`, clamped so
/// a clock step backwards can't put the end before the start.
fn end_time_after(started_at: DateTime<Utc>) -> DateTime<Utc> {
    Utc::now().max(started_at)
}

#[cfg(any(test, feature = "test-support"))]
mod test_support;

#[cfg(any(test, feature = "test-support"))]
pub use test_support::fixture_tool_result;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod common_tool_tests;

#[cfg(test)]
mod delegation_tests;

#[cfg(test)]
mod transition_guard_tests;

#[cfg(test)]
mod same_tests;

#[cfg(test)]
mod usage_tests;
