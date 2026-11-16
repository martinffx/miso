use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;

use super::shell_permissions::{PermissionRule, ShellRules};
use crate::config::{ModelId, ProviderKind};
use crate::identity::{Same, same_vec, same_vec_by};

mod assistant_turn;
mod delegation;
mod durable;
mod error;
mod live;
mod note;
mod settings;
mod text;
mod tool_item;
mod tool_lifecycle;
mod user_turn;

pub(crate) use delegation::SessionKind;
pub use delegation::{
    AgentColor, AssignmentProvenance, DelegatedAssignment, DelegatedResultTurn, DelegationMetadata,
    ResultAttribution, ResultDeliveryState, RunOutcome,
};
pub(crate) use durable::RawSession;
pub use error::SessionValidationError;
pub(crate) use note::normalize_note;
pub use note::{ApprovalNote, NoteError};

pub use live::{LiveState, PromptFailure, PromptKey, SubmissionOutcome};
pub use settings::{CallSettings, Effort};
pub use text::Text;
pub use user_turn::{
    RestoredUserTurn, SkillRequest, UserItem, UserMessage, UserTurn, UserTurnStatus,
    UserTurnUpdateError,
};
use user_turn::{UserTurnIntake, is_user_context_result};

#[cfg(test)]
pub(crate) use assistant_turn::AssistantTurnStatus;
pub use assistant_turn::{
    AssistantTurn, AssistantTurnUpdateError, Item, ReasoningItem, ReasoningItemStatus,
    ResponseItem, TurnStatus,
};

pub(crate) use tool_item::ToolItemOrigin;
pub use tool_item::{Approver, ToolItem, ToolItemStatus, ToolItemUpdateError, ToolKind};
pub(crate) use tool_lifecycle::ToolLifecycle;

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

    /// The positions of the turns `matches` accepts, oldest first.
    fn turn_indices_where(&self, matches: impl Fn(&Turn) -> bool) -> Vec<usize> {
        self.turns
            .iter()
            .enumerate()
            .filter(|(_, turn)| matches(turn))
            .map(|(index, _)| index)
            .collect()
    }

    /// Applies `apply` to exactly the turns `matches` accepts and reports whether there were
    /// any. Untouched turns stay the same `Arc`, so a Session clone keeps sharing them.
    fn update_turns_where(
        &mut self,
        matches: impl Fn(&Turn) -> bool,
        mut apply: impl FnMut(&mut Turn),
    ) -> bool {
        let indices = self.turn_indices_where(matches);
        for &index in &indices {
            if let Some(turn) = self.turns.get_mut(index) {
                apply(Arc::make_mut(turn));
            }
        }
        !indices.is_empty()
    }

    pub fn with_settings(settings: CallSettings) -> Self {
        let mut session = Self {
            settings,
            ..Self::default()
        };
        session.record_settings_model();
        session
    }

    /// Makes a root Session's stored Model ID the settings' one, so the durable `kind` (which
    /// `durable_eq` compares and the saver writes) follows every model change. A Session loaded
    /// from disk keeps its stored ID until settings replace it.
    fn record_settings_model(&mut self) {
        if let SessionKind::Root { model, .. } = &mut self.kind {
            *model = Some(self.settings.model.clone());
        }
    }

    pub fn id(&self) -> Uuid {
        self.id
    }

    pub fn settings(&self) -> &CallSettings {
        &self.settings
    }

    pub fn replace_settings(&mut self, settings: CallSettings) {
        self.settings = settings;
        self.record_settings_model();
    }

    pub fn set_model(&mut self, model: ModelId) {
        self.settings.model = model;
        self.record_settings_model();
    }

    pub fn set_reasoning_effort(&mut self, effort: Option<Effort>) {
        self.settings.reasoning_effort = effort;
    }

    pub fn turns(&self) -> &imbl::Vector<Arc<Turn>> {
        &self.turns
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

    /// Replaces the checklist wholesale, refusing an invalid one (blank or
    /// oversized content, too many items, more than one `in_progress`) and
    /// leaving the current checklist untouched.
    pub(crate) fn replace_todos(
        &mut self,
        todos: Vec<super::todo::TodoItem>,
    ) -> Result<(), SessionValidationError> {
        super::todo::validate_todos(todos.iter()).map_err(SessionValidationError::InvalidTodos)?;
        if !self.todos.iter().eq(todos.iter()) {
            self.todos = todos.into_iter().collect();
        }
        Ok(())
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

    /// Adds shell rules, skipping ones already present. Refused on a Delegated Session, and when
    /// the result would exceed the bound; the stored rules are then untouched.
    pub(crate) fn add_shell_rules(
        &mut self,
        rules: &[PermissionRule],
    ) -> Result<(), SessionValidationError> {
        let SessionKind::Root { shell, .. } = &mut self.kind else {
            return Err(Self::delegated_has_no_rules());
        };
        let added = shell
            .with_added(rules)
            .map_err(|error| SessionValidationError::InvalidShellRules(error.to_string()))?;
        if *shell != added {
            *shell = added;
        }
        Ok(())
    }

    /// Removes exactly `rule`, returning whether it was stored. Refused on a Delegated Session.
    pub(crate) fn remove_shell_rule(
        &mut self,
        rule: &PermissionRule,
    ) -> Result<bool, SessionValidationError> {
        let SessionKind::Root { shell, .. } = &mut self.kind else {
            return Err(Self::delegated_has_no_rules());
        };
        let Some(remaining) = shell.without(rule) else {
            return Ok(false);
        };
        *shell = remaining;
        Ok(true)
    }

    fn delegated_has_no_rules() -> SessionValidationError {
        SessionValidationError::InvalidShellRules(
            "a delegated session reads its delegating session's rules".into(),
        )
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

    /// Withdraws every question still waiting in the open turn, as an interrupt would.
    pub fn withdraw_asked_questions(&mut self) {
        // Check before `make_mut`, so an unchanged turn keeps its `Arc` (the UI's turn cache).
        if !self
            .open_assistant_turn()
            .is_some_and(AssistantTurn::has_asked_question)
        {
            return;
        }
        if let Some(turn) = self.open_assistant_turn_mut() {
            turn.cancel_asked_questions();
        }
    }

    /// Records a completed `question` call as waiting for the user. A question never runs.
    pub fn ask_provider_question(&mut self, id: ItemId) -> Result<(), ToolItemUpdateError> {
        let (tool, asked) = self.provider_tool_item_mut(id, |tool| {
            if tool.kind() != ToolKind::Question {
                return Err(ToolItemUpdateError::InvalidToolStatus);
            }
            tool.lifecycle.asked()
        })?;
        tool.lifecycle = asked;
        Ok(())
    }

    pub fn has_open_tool_item(&self) -> bool {
        self.open_assistant_turn()
            .is_some_and(AssistantTurn::has_open_tool)
    }

    /// Starts a Streaming assistant turn. A session holds at most one active
    /// assistant turn, so this refuses while one is Streaming or
    /// AwaitingToolResponse.
    pub fn start_assistant_turn(&mut self) -> Result<(), AssistantTurnUpdateError> {
        if self.has_active_assistant_turn() {
            return Err(AssistantTurnUpdateError::AssistantTurnActive);
        }
        self.turns
            .push_back(Arc::new(Turn::Assistant(AssistantTurn::start())));
        Ok(())
    }

    pub fn append_response_text(&mut self, delta: &str) {
        if delta.is_empty() {
            return;
        }
        if let Some(assistant) = self.streaming_assistant_turn_mut() {
            assistant.append_response_text(delta);
        }
    }

    pub fn append_reasoning_summary_delta(&mut self, provider_id: Option<String>, delta: &str) {
        // Decide before the turn is copied on write, so a no-op leaves it shared.
        if !self
            .streaming_assistant_turn()
            .is_some_and(|assistant| assistant.accepts_reasoning_summary(&provider_id, delta))
        {
            return;
        }
        if let Some(assistant) = self.streaming_assistant_turn_mut() {
            assistant.append_reasoning_summary(provider_id, delta);
        }
    }

    pub fn start_reasoning_item(&mut self, provider_id: Option<String>) {
        if !self
            .streaming_assistant_turn()
            .is_some_and(|assistant| assistant.accepts_reasoning_start(&provider_id))
        {
            return;
        }
        if let Some(assistant) = self.streaming_assistant_turn_mut() {
            assistant.start_reasoning(provider_id);
        }
    }

    /// Completes the reasoning item the provider finished. `provider` tags the stored item.
    pub fn complete_reasoning_item(
        &mut self,
        provider: ProviderKind,
        provider_id: Option<String>,
        summaries: Vec<String>,
        content: Vec<String>,
        encrypted_content: Option<String>,
    ) {
        if let Some(assistant) = self.streaming_assistant_turn_mut() {
            assistant.complete_reasoning(
                provider,
                provider_id,
                summaries,
                content,
                encrypted_content,
            );
        }
    }

    pub fn append_provider_tool_call(
        &mut self,
        provider_item_id: impl Into<String>,
        call_id: impl Into<String>,
        name: impl Into<String>,
        input: impl Into<String>,
    ) -> Result<ItemId, AssistantTurnUpdateError> {
        let provider_item_id = provider_item_id.into();
        let call_id = call_id.into();
        // A call_id names one tool interaction session-wide (including
        // user-snapshot `call_miso_*` ids); provider input that reuses one
        // is refused here so the session can never hold a duplicate.
        let call_id_in_use = self.has_tool_call_id(&call_id);
        let streaming = self
            .streaming_assistant_turn()
            .ok_or(AssistantTurnUpdateError::NoStreamingAssistantTurn)?;
        if provider_item_id.is_empty()
            || call_id.is_empty()
            || call_id_in_use
            || streaming.items().iter().any(|item| {
                matches!(&**item, Item::Tool(tool) if tool.provider_item_id() == Some(provider_item_id.as_str()) || tool.call_id() == call_id.as_str())
            })
        {
            return Err(AssistantTurnUpdateError::InvalidToolCall);
        }
        let assistant = self
            .streaming_assistant_turn_mut()
            .ok_or(AssistantTurnUpdateError::NoStreamingAssistantTurn)?;
        let id = Uuid::new_v4();
        assistant.append_tool(ToolItem::new(
            id,
            ToolItemOrigin::provider(provider_item_id, call_id),
            name.into(),
            ToolLifecycle::pending(),
            input.into(),
            None,
        ));
        Ok(id)
    }

    pub fn start_provider_tool_item(
        &mut self,
        tool_item_id: ItemId,
    ) -> Result<(), ToolItemUpdateError> {
        let (tool, started) =
            self.provider_tool_item_mut(tool_item_id, |tool| tool.lifecycle.started())?;
        tool.lifecycle = started;
        Ok(())
    }

    pub fn prepare_provider_tool(
        &mut self,
        id: ItemId,
        request: crate::tool::GateRequest,
    ) -> Result<(), ToolItemUpdateError> {
        let (tool, prepared) =
            self.provider_tool_item_mut(id, |tool| tool.lifecycle.prepared(request))?;
        tool.lifecycle = prepared;
        Ok(())
    }

    pub fn approve_provider_tool(
        &mut self,
        id: ItemId,
        by: Approver,
    ) -> Result<(), ToolItemUpdateError> {
        let (tool, approved) =
            self.provider_tool_item_mut(id, |tool| tool.lifecycle.approved(by))?;
        tool.lifecycle = approved;
        Ok(())
    }

    pub fn settle_provider_tool(
        &mut self,
        id: ItemId,
        result: crate::tool::ToolResult,
    ) -> Result<(), ToolItemUpdateError> {
        use crate::tool::ToolStatus;
        let (tool, lifecycle) = self.provider_tool_item_mut(id, |tool| {
            if !tool.lifecycle.is_open() {
                return Err(ToolItemUpdateError::TerminalToolItem);
            }
            let allowed = match result.status() {
                ToolStatus::Completed | ToolStatus::Interrupted => {
                    tool.status() == ToolItemStatus::Running
                }
                ToolStatus::Denied => tool.status() == ToolItemStatus::AwaitingApproval,
                ToolStatus::Cancelled => tool.status() != ToolItemStatus::Running,
                ToolStatus::Failed => true,
            };
            if !allowed {
                return Err(ToolItemUpdateError::InvalidToolStatus);
            }
            tool.lifecycle
                .settled(result)
                .map_err(|_| ToolItemUpdateError::InvalidToolStatus)
        })?;
        tool.source_sha256 = lifecycle
            .result()
            .and_then(|result| result.output())
            .and_then(|output| output.source_sha256.clone());
        tool.lifecycle = lifecycle;
        Ok(())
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

    pub fn set_provider_tool_item_input_by_provider_item_id(
        &mut self,
        provider_item_id: &str,
        input: impl Into<String>,
    ) -> Result<ItemId, ToolItemUpdateError> {
        let index = self
            .open_assistant_index()
            .ok_or(ToolItemUpdateError::NoActiveAssistantTurn)?;
        let (tool, ()) = self.tool_in_turn_mut(
            index,
            |tool| tool.provider_item_id() == Some(provider_item_id),
            |tool| match tool.status() {
                ToolItemStatus::Pending => Ok(()),
                _ => Err(ToolItemUpdateError::InvalidToolStatus),
            },
        )?;
        tool.set_input(input.into());
        Ok(tool.id)
    }

    /// The open turn's provider tool `tool_item_id`, copied on write only once `plan` accepts
    /// it; `plan`'s value comes back with the tool. A refused update leaves every `Arc` alone.
    fn provider_tool_item_mut<R>(
        &mut self,
        tool_item_id: ItemId,
        plan: impl FnOnce(&ToolItem) -> Result<R, ToolItemUpdateError>,
    ) -> Result<(&mut ToolItem, R), ToolItemUpdateError> {
        let index = self
            .open_assistant_index()
            .ok_or(ToolItemUpdateError::NoActiveAssistantTurn)?;
        self.tool_in_turn_mut(
            index,
            |tool| tool.id == tool_item_id && tool.origin.is_provider(),
            plan,
        )
    }

    /// The first tool of the assistant turn at `index` matching `pred`, copied on write only once
    /// `plan` accepts it.
    fn tool_in_turn_mut<R>(
        &mut self,
        index: usize,
        pred: impl Fn(&ToolItem) -> bool,
        plan: impl FnOnce(&ToolItem) -> Result<R, ToolItemUpdateError>,
    ) -> Result<(&mut ToolItem, R), ToolItemUpdateError> {
        let tool = self.turns[index]
            .as_assistant()
            .and_then(|assistant| assistant.tool(&pred))
            .ok_or(ToolItemUpdateError::UnknownToolItem)?;
        let planned = plan(tool)?;
        let tool = Arc::make_mut(&mut self.turns[index])
            .as_assistant_mut()
            .and_then(|assistant| assistant.tool_mut(&pred))
            .ok_or(ToolItemUpdateError::UnknownToolItem)?;
        Ok((tool, planned))
    }

    pub fn complete_tool_item(
        &mut self,
        tool_item_id: ItemId,
        message: UserMessage,
    ) -> Result<(), ToolItemUpdateError> {
        let index = self
            .awaiting_assistant_index()
            .ok_or(ToolItemUpdateError::NoActiveAssistantTurn)?;
        let (tool, lifecycle) = self.tool_in_turn_mut(
            index,
            |tool| tool.id == tool_item_id,
            |tool| {
                if tool.approval().is_some() {
                    return Err(ToolItemUpdateError::InvalidToolStatus);
                }
                // A provider call settles as `Completed` only after the scheduler has
                // resolved its canonical arguments; an unprepared one has none.
                if tool.origin.is_provider() && tool.canonical_arguments().is_none() {
                    return Err(ToolItemUpdateError::InvalidToolStatus);
                }

                match tool.status() {
                    ToolItemStatus::Completed
                    | ToolItemStatus::Failed
                    | ToolItemStatus::Cancelled
                    | ToolItemStatus::Denied
                    | ToolItemStatus::Interrupted => {
                        return Err(ToolItemUpdateError::TerminalToolItem);
                    }
                    ToolItemStatus::Running => return Err(ToolItemUpdateError::RunningToolItem),
                    ToolItemStatus::Pending | ToolItemStatus::AwaitingApproval => {}
                    ToolItemStatus::Approved => {
                        return Err(ToolItemUpdateError::InvalidToolStatus);
                    }
                }

                tool.lifecycle
                    .settled(crate::tool::ToolResult::from_execution(
                        Ok(message.content.into()),
                        false,
                    ))
                    .map_err(|_| ToolItemUpdateError::InvalidToolStatus)
            },
        )?;
        tool.lifecycle = lifecycle;
        Ok(())
    }

    pub fn await_tool_response(&mut self) -> bool {
        self.streaming_assistant_index().is_some_and(|index| {
            self.transition_assistant_turn(index, AssistantTurn::await_tool_response)
                .is_ok()
        })
    }

    pub fn resume_assistant_continuation(&mut self) -> bool {
        self.awaiting_assistant_index().is_some_and(|index| {
            self.transition_assistant_turn(index, AssistantTurn::resume)
                .is_ok()
        })
    }

    pub fn cancel_running_tool_items(&mut self) -> bool {
        // Check before `make_mut`, so an unchanged turn keeps its `Arc` (the UI's turn cache).
        if !self.has_open_tool_item() {
            return false;
        }
        let Some(assistant) = self.open_assistant_turn_mut() else {
            return false;
        };
        assistant.cancel_open_tools();
        true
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

    pub fn finalize_assistant_turn(&mut self) -> Result<(), AssistantTurnUpdateError> {
        let index = self
            .streaming_assistant_index()
            .ok_or(AssistantTurnUpdateError::NoStreamingAssistantTurn)?;
        self.transition_assistant_turn(index, AssistantTurn::finalize)
    }

    /// Interrupts the open assistant turn, settling every open tool and
    /// reasoning item so a terminal turn never holds one.
    pub fn interrupt_assistant_turn(&mut self) {
        if let Some(index) = self.open_assistant_index() {
            let _ = self.transition_assistant_turn(index, AssistantTurn::interrupt);
        }
    }

    pub fn recover_open_tool_response_turns(&mut self) -> bool {
        self.update_turns_where(
            |turn| turn.as_assistant().is_some_and(AssistantTurn::is_open),
            |turn| {
                if let Some(assistant) = turn.as_assistant_mut() {
                    let _ = assistant.interrupt();
                }
            },
        )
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

    fn awaiting_assistant_index(&self) -> Option<usize> {
        self.last_assistant_index(AssistantTurn::is_awaiting_tool_response)
    }

    fn open_assistant_index(&self) -> Option<usize> {
        self.last_assistant_index(AssistantTurn::is_open)
    }

    fn streaming_assistant_index(&self) -> Option<usize> {
        self.last_assistant_index(AssistantTurn::is_streaming)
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

    fn open_assistant_turn_mut(&mut self) -> Option<&mut AssistantTurn> {
        self.last_assistant_turn_mut(AssistantTurn::is_open)
    }

    fn open_assistant_turn(&self) -> Option<&AssistantTurn> {
        self.last_assistant_turn(AssistantTurn::is_open)
    }

    /// Applies `transition` to the Assistant Turn at `index` on a copy and swaps it in only
    /// once it accepts, so a refusal leaves the turn's `Arc` alone (ADR-0012).
    fn transition_assistant_turn(
        &mut self,
        index: usize,
        transition: impl FnOnce(&mut AssistantTurn) -> Result<(), AssistantTurnUpdateError>,
    ) -> Result<(), AssistantTurnUpdateError> {
        let mut next = self
            .turns
            .get(index)
            .and_then(|turn| turn.as_assistant())
            .cloned()
            .ok_or(AssistantTurnUpdateError::NoOpenAssistantTurn)?;
        transition(&mut next)?;
        self.turns[index] = Arc::new(Turn::Assistant(next));
        Ok(())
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
