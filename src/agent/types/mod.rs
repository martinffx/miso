use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::SystemTime;
use thiserror::Error;
use uuid::Uuid;

use super::shell_permissions::{PermissionRule, ShellRules};
use crate::config::{Config, ModelId};
use crate::identity::{Same, same_vec, same_vec_by};

mod assistant_turn;
mod delegation;
mod live;
mod note;
mod text;
mod tool_item;
mod tool_lifecycle;
mod user_turn;

pub(crate) use delegation::SessionKind;
pub(crate) use delegation::SettleError;
pub use delegation::{
    AgentColor, AssignmentProvenance, DelegatedAssignment, DelegatedResultTurn, DelegationMetadata,
    ResultAttribution, ResultDeliveryState, RunOutcome,
};
pub(crate) use note::normalize_note;
pub use note::{ApprovalNote, NoteError};

pub use live::{LiveState, PromptFailure, PromptKey, SubmissionOutcome};
pub use text::Text;
pub(crate) use user_turn::Accumulation;
pub use user_turn::{
    RestoredUserTurn, SkillRequest, UserItem, UserMessage, UserTurn, UserTurnStatus,
    UserTurnUpdateError,
};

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

/// The input struct for a stored `Session`: mirrors its persisted shape
/// exactly (same field names, order and defaults; `settings`/`accumulation`
/// are runtime-only and never on disk). `Session` itself is not
/// `Deserialize`; the only way to get one from bytes is
/// `Session::try_from(raw)`, which enforces every cross-turn rule in
/// `Session::validate()`.
#[derive(Deserialize)]
pub(crate) struct RawSession {
    kind: SessionKind,
    id: Uuid,
    #[serde(default)]
    todos: imbl::Vector<super::todo::TodoItem>,
    turns: imbl::Vector<Arc<Turn>>,
    #[serde(default)]
    pending_restorations: imbl::Vector<RestoredUserTurn>,
}

impl TryFrom<RawSession> for Session {
    type Error = SessionValidationError;

    fn try_from(raw: RawSession) -> Result<Self, Self::Error> {
        let RawSession {
            kind,
            id,
            todos,
            turns,
            pending_restorations,
        } = raw;
        let session = Session {
            kind,
            id,
            todos,
            turns,
            pending_restorations,
            settings: CallSettings::default(),
            accumulation: Accumulation::default(),
            live: LiveState::default(),
        };
        session.validate()?;
        Ok(session)
    }
}

/// Borrowed durable fields of a `Session`. `streaming` is the Streaming assistant turn (there
/// is at most one) and its index in `turns`; only its Tool Items are durable.
struct DurableParts<'a> {
    kind: &'a SessionKind,
    id: Uuid,
    todos: &'a imbl::Vector<super::todo::TodoItem>,
    turns: &'a imbl::Vector<Arc<Turn>>,
    pending_restorations: &'a imbl::Vector<RestoredUserTurn>,
    streaming: Option<(usize, &'a AssistantTurn)>,
}

enum DurableTurn<'a> {
    Whole(&'a Arc<Turn>),
    /// A Streaming turn that has checkpointed Tool Items.
    Tools(&'a AssistantTurn),
}

/// The Tool Items of a Streaming turn: all of it that is durable.
fn durable_tools(turn: &AssistantTurn) -> impl Iterator<Item = &Arc<Item>> {
    turn.items()
        .iter()
        .filter(|item| matches!(&***item, Item::Tool(_)))
}

impl<'a> DurableParts<'a> {
    /// The turns as they are written: the Streaming turn reduced to its Tool Items, or absent.
    fn durable_turns(&self) -> impl Iterator<Item = DurableTurn<'a>> {
        let streaming = self.streaming.map(|(index, _)| index);
        self.turns
            .iter()
            .enumerate()
            .filter_map(move |(index, turn)| {
                if Some(index) != streaming {
                    return Some(DurableTurn::Whole(turn));
                }
                let assistant = turn.as_assistant()?;
                durable_tools(assistant)
                    .next()
                    .map(|_| DurableTurn::Tools(assistant))
            })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Session {
    kind: SessionKind,
    id: Uuid,
    todos: imbl::Vector<super::todo::TodoItem>,
    turns: imbl::Vector<Arc<Turn>>,
    #[serde(skip_serializing_if = "imbl::Vector::is_empty")]
    pending_restorations: imbl::Vector<RestoredUserTurn>,
    #[serde(skip)]
    settings: CallSettings,
    #[serde(skip)]
    accumulation: Accumulation,
    #[serde(skip)]
    live: LiveState,
}

/// Roots are the same when their rules and stored Model ID are equal; a Delegated Session when it
/// shares its metadata.
impl Same for SessionKind {
    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (
                SessionKind::Root { shell, model },
                SessionKind::Root {
                    shell: other_shell,
                    model: other_model,
                },
            ) => {
                // ShellRules has no pointer identity (it is a small imbl vector) and is bounded at
                // MAX_SESSION_PERMISSION_RULES, so comparing by value is cheap enough. A Model ID
                // is a provider and a short string.
                shell == other_shell && model == other_model
            }
            (SessionKind::Delegated(metadata), SessionKind::Delegated(other_metadata)) => {
                metadata.same(other_metadata)
            }
            (SessionKind::Root { .. }, SessionKind::Delegated(_))
            | (SessionKind::Delegated(_), SessionKind::Root { .. }) => false,
        }
    }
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
            pending_restorations,
            settings:
                CallSettings {
                    model,
                    reasoning_effort,
                },
            accumulation,
            live,
        } = self;
        let Session {
            kind: other_kind,
            id: other_id,
            todos: other_todos,
            turns: other_turns,
            pending_restorations: other_pending_restorations,
            settings:
                CallSettings {
                    model: other_model,
                    reasoning_effort: other_reasoning_effort,
                },
            accumulation: other_accumulation,
            live: other_live,
        } = other;
        id == other_id
            && accumulation == other_accumulation
            && reasoning_effort == other_reasoning_effort
            && model == other_model
            && kind.same(other_kind)
            && same_vec(todos, other_todos)
            && same_vec_by(turns, other_turns, |a, b| a.same(b))
            && same_vec(pending_restorations, other_pending_restorations)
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

#[cfg(test)]
impl SummaryTurn {
    pub(crate) fn for_test(at: DateTime<Utc>, summary: &str) -> Self {
        Self {
            id: Uuid::new_v4(),
            started_at: at,
            ended_at: at,
            summary: summary.to_string(),
        }
    }
}

/// Test-only view of a Session's turns that takes and yields plain `Turn`s, so staging a history
/// does not have to wrap every turn in an `Arc`.
#[cfg(test)]
pub(crate) struct TurnsMutForTest<'a>(&'a mut imbl::Vector<Arc<Turn>>);

#[cfg(test)]
impl TurnsMutForTest<'_> {
    pub(crate) fn push(&mut self, turn: Turn) {
        self.0.push_back(Arc::new(turn));
    }

    pub(crate) fn pop(&mut self) -> Option<Turn> {
        self.0.pop_back().map(Arc::unwrap_or_clone)
    }

    pub(crate) fn last_mut(&mut self) -> Option<&mut Turn> {
        self.0.back_mut().map(Arc::make_mut)
    }

    pub(crate) fn remove(&mut self, index: usize) -> Turn {
        Arc::unwrap_or_clone(self.0.remove(index))
    }

    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }
}

#[cfg(test)]
impl std::ops::Index<usize> for TurnsMutForTest<'_> {
    type Output = Turn;

    fn index(&self, index: usize) -> &Turn {
        &self.0[index]
    }
}

#[cfg(test)]
impl std::ops::IndexMut<usize> for TurnsMutForTest<'_> {
    fn index_mut(&mut self, index: usize) -> &mut Turn {
        Arc::make_mut(&mut self.0[index])
    }
}

/// Per-call settings that can change mid-session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallSettings {
    pub model: ModelId,
    pub reasoning_effort: Option<Effort>,
}

impl Default for CallSettings {
    fn default() -> Self {
        Self {
            model: Config::default().model,
            reasoning_effort: None,
        }
    }
}

impl CallSettings {
    pub fn with_model(model: ModelId) -> Self {
        Self {
            model,
            ..Self::default()
        }
    }
}

/// Reasoning effort level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    Low,
    #[default]
    Medium,
    High,
}

impl Effort {
    pub const ALL: [Effort; 3] = [Effort::Low, Effort::Medium, Effort::High];

    /// The lowercase name used in `miso.toml` and `MISO_REASONING_EFFORT`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Effort::Low => "low",
            Effort::Medium => "medium",
            Effort::High => "high",
        }
    }
}

impl Default for Session {
    fn default() -> Self {
        Self {
            kind: SessionKind::root(),
            id: Uuid::new_v4(),
            turns: imbl::Vector::new(),
            todos: imbl::Vector::new(),
            settings: CallSettings::default(),
            accumulation: Accumulation::Closed,
            pending_restorations: imbl::Vector::new(),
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

    /// A root session holding exactly `turns`. Deliberately unvalidated:
    /// tests use it both for well-formed histories and for the rule-violating
    /// ones that exercise `validate()` at the storage boundary.
    #[cfg(test)]
    pub(crate) fn with_turns_for_test(turns: Vec<Turn>) -> Self {
        Self {
            turns: turns.into_iter().map(Arc::new).collect(),
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub(crate) fn with_todos_for_test(todos: Vec<super::todo::TodoItem>) -> Self {
        Self {
            todos: todos.into_iter().collect(),
            ..Self::default()
        }
    }

    /// Test-only escape hatch: tests stage histories that no transition
    /// sequence would produce (and rule-violating ones for `validate()`).
    #[cfg(test)]
    pub(crate) fn turns_mut_for_test(&mut self) -> TurnsMutForTest<'_> {
        TurnsMutForTest(&mut self.turns)
    }

    #[cfg(test)]
    pub(crate) fn set_id_for_test(&mut self, id: Uuid) {
        self.id = id;
    }

    #[cfg(test)]
    pub(crate) fn todos_mut_for_test(&mut self) -> &mut imbl::Vector<super::todo::TodoItem> {
        &mut self.todos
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

    /// Test fixture: a delegated session that keeps `base`'s id and history.
    #[cfg(test)]
    pub(crate) fn delegated_from(base: Session, metadata: DelegationMetadata) -> Self {
        Self {
            kind: SessionKind::Delegated(Arc::new(metadata)),
            ..base
        }
    }

    /// Test access to the delegated-result delivery transitions, which are
    /// otherwise driven only from the agent loop. UI tests use them to
    /// simulate a result being delivered (Pending -> Submitting -> Accepted, or
    /// reverted) without running a loop.
    #[cfg(test)]
    pub(crate) fn test_select_child_results(&mut self, explicit_prompt: bool) {
        self.select_child_results(explicit_prompt);
    }

    #[cfg(test)]
    pub(crate) fn test_accept_child_results(&mut self) -> bool {
        self.accept_child_results()
    }

    #[cfg(test)]
    pub(crate) fn test_revert_child_results(&mut self) {
        self.revert_child_results();
    }

    pub fn delegation(&self) -> Option<&DelegationMetadata> {
        match &self.kind {
            SessionKind::Root { .. } => None,
            SessionKind::Delegated(metadata) => Some(metadata),
        }
    }

    /// Record the terminal outcome of a delegated child run. Forward-only: a
    /// settled child keeps its first outcome, and a root has none to settle.
    pub(crate) fn settle_delegation(&mut self, outcome: RunOutcome) -> Result<(), SettleError> {
        match &mut self.kind {
            SessionKind::Root { .. } => Err(SettleError::NotDelegated),
            SessionKind::Delegated(metadata) if metadata.is_settled() => {
                Err(delegation::AlreadySettled.into())
            }
            SessionKind::Delegated(metadata) => Ok(Arc::make_mut(metadata).settle(outcome)?),
        }
    }

    /// Import a committed terminal child outcome once, only into its owner.
    pub fn import_child_result(&mut self, child: &Session) -> bool {
        let Some(delegation) = child.delegation() else {
            return false;
        };
        let Some(outcome) = delegation.outcome() else {
            return false;
        };
        if delegation.delegating_session_id != self.id || self.turns.iter().any(|turn| {
            matches!(&**turn, Turn::DelegatedResult(result) if result.attribution.child_session_id == child.id)
        }) {
            return false;
        }
        let now = Utc::now();
        self.turns
            .push_back(Arc::new(Turn::DelegatedResult(DelegatedResultTurn {
                id: Uuid::new_v4(),
                delivered_at: now,
                attribution: ResultAttribution {
                    child_session_id: child.id,
                    definition: delegation.definition.clone(),
                    color: delegation.color,
                    label: delegation.label.clone(),
                    outcome: outcome.clone(),
                    delivery: ResultDeliveryState::Pending,
                },
            })));
        true
    }

    pub(super) fn has_pending_child_results(&self) -> bool {
        self.has_child_delivery(ResultDeliveryState::Pending)
    }

    pub(super) fn has_submitting_child_results(&self) -> bool {
        self.has_child_delivery(ResultDeliveryState::Submitting)
    }

    fn has_child_delivery(&self, state: ResultDeliveryState) -> bool {
        self.turns.iter().any(|turn| {
            matches!(&**turn, Turn::DelegatedResult(result) if result.attribution.delivery == state)
        })
    }

    /// A Pending result (in particular a Cancelled outcome, which waits for
    /// `explicit_prompt`) may sit behind assistant turns that were appended, sent,
    /// and answered while it stayed invisible to the projection. Newly selected
    /// turns are moved to the end, in their relative order, so a result that only
    /// now becomes visible is presented as new rather than spliced into a past
    /// position the model has already replied past.
    pub(super) fn select_child_results(&mut self, explicit_prompt: bool) {
        let selectable = |turn: &Turn| {
            matches!(
                turn,
                Turn::DelegatedResult(result)
                    if result.attribution.delivery == ResultDeliveryState::Pending
                        && (explicit_prompt
                            || matches!(
                                result.attribution.outcome,
                                RunOutcome::Completed { .. } | RunOutcome::Failed { .. }
                            ))
            )
        };
        let mut selected = Vec::new();
        for index in self.turn_indices_where(selectable).into_iter().rev() {
            let mut turn = self.turns.remove(index);
            if let Turn::DelegatedResult(result) = Arc::make_mut(&mut turn) {
                result.attribution.delivery = ResultDeliveryState::Submitting;
            }
            selected.push(turn);
        }
        selected.reverse();
        self.turns.extend(selected);
    }

    pub(super) fn accept_child_results(&mut self) -> bool {
        self.update_child_delivery(
            ResultDeliveryState::Submitting,
            ResultDeliveryState::Accepted,
        )
    }

    pub(super) fn revert_child_results(&mut self) {
        self.update_child_delivery(
            ResultDeliveryState::Submitting,
            ResultDeliveryState::Pending,
        );
    }

    fn update_child_delivery(
        &mut self,
        from: ResultDeliveryState,
        to: ResultDeliveryState,
    ) -> bool {
        self.update_turns_where(
            |turn| matches!(turn, Turn::DelegatedResult(result) if result.attribution.delivery == from),
            |turn| {
                if let Turn::DelegatedResult(result) = turn {
                    result.attribution.delivery = to;
                }
            },
        )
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

    #[cfg(test)]
    pub fn new() -> Self {
        Self::default()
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

    /// The Session as it may be checkpointed: in-flight streamed text is not
    /// a durable state, so a Streaming assistant turn keeps only its Tool
    /// Items (the checkpointed tool calls) and is dropped entirely when it
    /// has none. Every other turn is unchanged.
    pub fn durable_snapshot(&self) -> Session {
        let parts = self.durable_parts();
        let mut turns = parts.turns.clone();
        if let Some((index, streaming)) = parts.streaming {
            if durable_tools(streaming).next().is_some() {
                let mut durable = streaming.clone();
                durable
                    .items
                    .retain(|item| matches!(&**item, Item::Tool(_)));
                turns.set(index, Arc::new(Turn::Assistant(durable)));
            } else {
                turns.remove(index);
            }
        }
        Session {
            kind: parts.kind.clone(),
            id: parts.id,
            todos: parts.todos.clone(),
            turns,
            pending_restorations: parts.pending_restorations.clone(),
            settings: self.settings.clone(),
            accumulation: self.accumulation,
            live: LiveState::default(),
        }
    }

    /// True when both Sessions would be written as the same record: same durable
    /// fields, finished turns the same `Arc`s, and the same checkpointed Tool Items in the
    /// Streaming turn, wherever it sits (a queued User Turn can follow it). Streamed text,
    /// tool progress and other live state do not count. Compares turns by pointer, so a
    /// change that rebuilt an identical turn reads as a difference (a spurious save, never a
    /// missed one). The whole comparison is identity-based and conservative, not only the
    /// turns: kind, todos and pending_restorations compare with `Same`/`same_vec`, so
    /// equal-but-rebuilt values (for example a rebuilt vector longer than the inline limit)
    /// may read as different, which costs one extra save and never a missed one.
    pub fn durable_eq(&self, other: &Session) -> bool {
        let (a, b) = (self.durable_parts(), other.durable_parts());
        if a.id != b.id
            || !a.kind.same(b.kind)
            || !same_vec(a.todos, b.todos)
            || !same_vec(a.pending_restorations, b.pending_restorations)
        {
            return false;
        }
        let (mut x, mut y) = (a.durable_turns(), b.durable_turns());
        loop {
            match (x.next(), y.next()) {
                (None, None) => return true,
                (Some(DurableTurn::Whole(p)), Some(DurableTurn::Whole(q))) if Arc::ptr_eq(p, q) => {
                }
                (Some(DurableTurn::Tools(p)), Some(DurableTurn::Tools(q)))
                    if p.id == q.id
                        && p.started_at == q.started_at
                        && durable_tools(p).count() == durable_tools(q).count()
                        && durable_tools(p)
                            .zip(durable_tools(q))
                            .all(|(i, j)| Arc::ptr_eq(i, j)) => {}
                _ => return false,
            }
        }
    }

    /// A root Session with no turns is never written as a new record, so resuming never lands on
    /// an empty one. Its existing record may be overwritten to hold Pending Restorations until
    /// the UI acknowledges them.
    pub fn is_root_without_turns(&self) -> bool {
        matches!(self.kind, SessionKind::Root { .. }) && self.turns.is_empty()
    }

    /// The durable fields, the single definition shared by `durable_snapshot` and
    /// `durable_eq`. Destructures `Session` exhaustively: a new field does not compile
    /// until it is classified here as durable or not.
    fn durable_parts(&self) -> DurableParts<'_> {
        let Session {
            kind,
            id,
            todos,
            turns,
            pending_restorations,
            settings: _,
            accumulation: _,
            live: _,
        } = self;
        let streaming = turns.iter().enumerate().rev().find_map(|(index, turn)| {
            turn.as_assistant()
                .filter(|assistant| assistant.status() == TurnStatus::Streaming)
                .map(|assistant| (index, assistant))
        });
        DurableParts {
            kind,
            id: *id,
            todos,
            turns,
            pending_restorations,
            streaming,
        }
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

    pub fn pending_restorations(&self) -> &imbl::Vector<RestoredUserTurn> {
        &self.pending_restorations
    }

    pub(crate) fn acknowledge_restorations(&mut self, turn_ids: &[TurnId]) {
        if self
            .pending_restorations
            .iter()
            .any(|turn| turn_ids.contains(&turn.turn_id))
        {
            self.pending_restorations
                .retain(|turn| !turn_ids.contains(&turn.turn_id));
        }
    }

    pub fn open_accumulation_turn_id(&self) -> Option<TurnId> {
        self.accumulation.turn_id()
    }

    /// Reopens accumulation on an existing turn (e.g. a `Pending` turn found
    /// again after session restore, where the runtime-only pointer was
    /// reset). Session-internal turn creation opens accumulation itself; use
    /// this only to reopen a turn that already exists.
    pub(super) fn reopen_accumulation(&mut self, turn_id: TurnId) {
        self.accumulation = Accumulation::Open(turn_id);
    }

    pub fn pending_user_turn_id(&self) -> Option<TurnId> {
        self.turns.iter().find_map(|turn| {
            turn.as_user()
                .filter(|user| user.status == UserTurnStatus::Pending)
                .map(|user| user.id)
        })
    }

    pub fn has_pending_user_turn(&self) -> bool {
        self.pending_user_turn_id().is_some()
    }

    pub fn has_ready_user_turn(&self) -> bool {
        self.turns.iter().any(|turn| {
            turn.as_user()
                .is_some_and(|user| user.status == UserTurnStatus::Ready)
        })
    }

    pub fn submitting_user_turn_id(&self) -> Option<TurnId> {
        self.turns.iter().find_map(|turn| {
            turn.as_user()
                .filter(|user| user.status == UserTurnStatus::Submitting)
                .map(|user| user.id)
        })
    }

    pub fn has_submitting_user_turn(&self) -> bool {
        self.submitting_user_turn_id().is_some()
    }

    pub fn submitting_user_turn_ids(&self) -> Vec<TurnId> {
        self.turns
            .iter()
            .filter_map(|turn| {
                turn.as_user()
                    .filter(|user| user.status == UserTurnStatus::Submitting)
                    .map(|user| user.id)
            })
            .collect()
    }

    pub fn has_active_assistant_turn(&self) -> bool {
        self.open_assistant_turn().is_some()
    }

    pub fn has_assistant_continuation_ready(&self) -> bool {
        self.awaiting_assistant_turn().is_some() && !self.has_open_tool_item()
    }

    /// The executable and question calls of a response that is complete (the open turn is
    /// `AwaitingToolResponse`) and fully prepared, so the user never decides on a partial picture.
    fn answerable_tools(&self) -> Vec<&ToolItem> {
        let Some(turn) = self.awaiting_assistant_turn() else {
            return Vec::new();
        };
        let tools: Vec<&ToolItem> = turn
            .items
            .iter()
            .filter_map(|item| match &**item {
                Item::Tool(tool) if tool.origin.is_provider() => Some(tool),
                Item::Response(_) | Item::Reasoning(_) | Item::Tool(_) => None,
            })
            .collect();
        if tools.iter().any(|tool| {
            tool.status() == ToolItemStatus::Pending && tool.canonical_arguments().is_none()
        }) {
            return Vec::new();
        }
        tools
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
        if !self.open_assistant_turn().is_some_and(|turn| {
            turn.items
                .iter()
                .any(|item| matches!(&**item, Item::Tool(tool) if tool.lifecycle.is_asked()))
        }) {
            return;
        }
        if let Some(turn) = self.open_assistant_turn_mut() {
            for index in 0..turn.items.len() {
                if matches!(&*turn.items[index], Item::Tool(tool) if tool.lifecycle.is_asked())
                    && let Item::Tool(tool) = Arc::make_mut(&mut turn.items[index])
                {
                    tool.cancel();
                }
            }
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
            .map(|assistant| {
                assistant
                    .items
                    .iter()
                    .any(|item| matches!(&**item, Item::Tool(tool) if tool.lifecycle.is_open()))
            })
            .unwrap_or(false)
    }

    #[cfg(test)]
    pub fn has_running_tool_item(&self) -> bool {
        self.open_assistant_turn()
            .map(|assistant| {
                assistant.items.iter().any(|item| {
                    matches!(
                        &**item,
                        Item::Tool(tool) if tool.lifecycle.status() == ToolItemStatus::Running
                    )
                })
            })
            .unwrap_or(false)
    }

    /// Queues a new Pending user turn. A session holds at most one; callers
    /// wanting to add to it use `append_to_user_turn`.
    pub fn create_pending_user_turn(
        &mut self,
        message: UserMessage,
    ) -> Result<TurnId, UserTurnUpdateError> {
        if self.has_pending_user_turn() {
            return Err(UserTurnUpdateError::PendingUserTurnExists);
        }
        let id = Uuid::new_v4();
        let now = Utc::now();
        self.turns.push_back(Arc::new(Turn::User(UserTurn {
            id,
            started_at: now,
            ended_at: now,
            items: imbl::Vector::unit(Arc::new(UserItem {
                skill_request: message.skill_request,
                text: message.content,
            })),
            tool_items: imbl::Vector::new(),
            status: UserTurnStatus::Pending,
        })));
        self.accumulation = Accumulation::Open(id);
        Ok(id)
    }

    pub fn append_to_user_turn(
        &mut self,
        turn_id: TurnId,
        message: UserMessage,
    ) -> Result<(), UserTurnUpdateError> {
        if !self.accumulation.is_open_for(turn_id) {
            return Err(UserTurnUpdateError::ClosedUserTurn);
        }
        let user = self.user_turn_mut(turn_id, |user| {
            matches!(
                user.status,
                UserTurnStatus::Pending | UserTurnStatus::Materializing | UserTurnStatus::Ready
            )
        })?;
        user.items.push_back(Arc::new(UserItem {
            skill_request: message.skill_request,
            text: message.content,
        }));
        user.ended_at = end_time_after(user.started_at);
        Ok(())
    }

    pub fn start_user_turn_materialization(
        &mut self,
        turn_id: TurnId,
    ) -> Result<(), UserTurnUpdateError> {
        let user = self.user_turn_mut(turn_id, |user| {
            matches!(user.status, UserTurnStatus::Pending | UserTurnStatus::Ready)
        })?;
        user.status = UserTurnStatus::Materializing;
        Ok(())
    }

    pub fn attach_user_turn_snapshots(
        &mut self,
        turn_id: TurnId,
        snapshots: Vec<ToolItem>,
    ) -> Result<(), UserTurnUpdateError> {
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
        let user =
            self.user_turn_mut(turn_id, |user| user.status == UserTurnStatus::Materializing)?;
        user.tool_items.extend(snapshots.into_iter().map(Arc::new));
        user.status = UserTurnStatus::Ready;
        Ok(())
    }

    pub fn mark_user_turn_ready(&mut self, turn_id: TurnId) -> Result<(), UserTurnUpdateError> {
        let user = self.user_turn_mut(turn_id, |user| {
            matches!(
                user.status,
                UserTurnStatus::Pending | UserTurnStatus::Materializing
            )
        })?;
        user.status = UserTurnStatus::Ready;
        Ok(())
    }

    pub fn reject_user_turn(
        &mut self,
        turn_id: TurnId,
    ) -> Result<Vec<UserItem>, UserTurnUpdateError> {
        let index = self.user_turn_index(turn_id)?;
        let Some(user) = self.turns[index].as_user() else {
            unreachable!("user turn index must point to a user turn");
        };
        if !matches!(
            user.status,
            UserTurnStatus::Pending | UserTurnStatus::Materializing
        ) {
            return Err(UserTurnUpdateError::InvalidUserTurnStatus);
        }
        let Turn::User(user) = Arc::unwrap_or_clone(self.turns.remove(index)) else {
            unreachable!("user turn index must point to a user turn");
        };
        self.accumulation.close_if(turn_id);
        self.pending_restorations.push_back(RestoredUserTurn {
            turn_id,
            items: user.items.iter().map(|item| item.text.clone()).collect(),
        });
        Ok(user.items.into_iter().map(Arc::unwrap_or_clone).collect())
    }

    pub fn select_ready_user_turns(&mut self) -> Vec<TurnId> {
        if self.has_submitting_user_turn() {
            return Vec::new();
        }
        let selected: Vec<_> = self
            .turns
            .iter()
            .filter_map(|turn| {
                turn.as_user()
                    .filter(|user| user.status == UserTurnStatus::Ready)
                    .map(|user| user.id)
            })
            .collect();
        self.update_turns_where(
            |turn| {
                turn.as_user()
                    .is_some_and(|user| selected.contains(&user.id))
            },
            |turn| {
                if let Some(user) = turn.as_user_mut() {
                    user.status = UserTurnStatus::Submitting;
                }
            },
        );
        self.accumulation.close_if_any(&selected);
        selected
    }

    pub fn mark_submitting_user_turns_done(
        &mut self,
        turn_ids: &[TurnId],
    ) -> Result<(), UserTurnUpdateError> {
        self.transition_submitting_batch(turn_ids, UserTurnStatus::Done)
    }

    pub fn revert_submitting_user_turns_to_ready(
        &mut self,
        turn_ids: &[TurnId],
    ) -> Result<(), UserTurnUpdateError> {
        self.transition_submitting_batch(turn_ids, UserTurnStatus::Ready)
    }

    pub fn recover_submitting_user_turns(&mut self) {
        self.update_turns_where(
            |turn| {
                turn.as_user()
                    .is_some_and(|user| user.status == UserTurnStatus::Submitting)
            },
            |turn| {
                if let Some(user) = turn.as_user_mut() {
                    user.status = UserTurnStatus::Ready;
                }
            },
        );
        self.accumulation.close();
    }

    pub(super) fn recover_materializing_user_turns(&mut self) -> Vec<RestoredUserTurn> {
        let mut restored = Vec::new();
        let materializing = self.turn_indices_where(|turn| {
            turn.as_user()
                .is_some_and(|user| user.status == UserTurnStatus::Materializing)
        });
        for index in materializing.into_iter().rev() {
            if let Some(user) = self.turns.remove(index).as_user() {
                restored.push(RestoredUserTurn {
                    turn_id: user.id,
                    items: user.items.iter().map(|item| item.text.clone()).collect(),
                });
            }
        }
        restored.reverse();
        if !restored.is_empty() {
            self.accumulation.close();
            self.pending_restorations.extend(restored.iter().cloned());
        }
        restored
    }

    /// Starts a Streaming assistant turn. A session holds at most one active
    /// assistant turn, so this refuses while one is Streaming or
    /// AwaitingToolResponse.
    pub fn start_assistant_turn(&mut self) -> Result<(), AssistantTurnUpdateError> {
        if self.has_active_assistant_turn() {
            return Err(AssistantTurnUpdateError::AssistantTurnActive);
        }
        self.turns
            .push_back(Arc::new(Turn::Assistant(AssistantTurn {
                id: Uuid::new_v4(),
                started_at: Utc::now(),
                items: imbl::Vector::new(),
                status: AssistantTurnStatus::Streaming,
            })));
        Ok(())
    }

    pub fn append_response_text(&mut self, delta: &str) {
        if delta.is_empty() {
            return;
        }
        if let Some(assistant) = self.streaming_assistant_turn_mut() {
            match assistant.last_item_mut() {
                Some(Item::Response(response)) => response.text.push_str(delta),
                Some(Item::Reasoning(_)) | Some(Item::Tool(_)) | None => {
                    assistant
                        .items
                        .push_back(Arc::new(Item::Response(ResponseItem {
                            id: Uuid::new_v4(),
                            text: Text::from(delta),
                        })));
                }
            }
        }
    }

    pub fn append_reasoning_summary_delta(&mut self, provider_id: Option<String>, delta: &str) {
        // An empty delta onto a Running item of this provider changes nothing; return before the
        // turn is copied on write. With no such item it still opens an empty Running item.
        if delta.is_empty()
            && self.streaming_assistant_turn().is_some_and(|assistant| {
                assistant.items.iter().any(|item| {
                    matches!(&**item, Item::Reasoning(reasoning)
                        if reasoning.status == ReasoningItemStatus::Running
                            && reasoning.provider_id == provider_id)
                })
            })
        {
            return;
        }
        let Some(assistant) = self.streaming_assistant_turn_mut() else {
            return;
        };

        if let Some(reasoning) = assistant.reasoning_mut_rev(|reasoning| {
            reasoning.status == ReasoningItemStatus::Running && reasoning.provider_id == provider_id
        }) {
            reasoning.summary.push_str(delta);
            return;
        }

        match assistant.last_item_mut() {
            Some(Item::Reasoning(reasoning))
                if reasoning.status == ReasoningItemStatus::Running =>
            {
                if reasoning.provider_id.is_none() {
                    reasoning.provider_id = provider_id;
                }
                reasoning.summary.push_str(delta);
            }
            Some(Item::Response(_)) | Some(Item::Tool(_)) | Some(Item::Reasoning(_)) | None => {
                let mut reasoning = ReasoningItem::new(delta, ReasoningItemStatus::Running);
                reasoning.provider_id = provider_id;
                assistant
                    .items
                    .push_back(Arc::new(Item::Reasoning(reasoning)));
            }
        }
    }

    pub fn start_reasoning_item(&mut self, provider_id: Option<String>) {
        let running = |assistant: &AssistantTurn| {
            assistant.items.iter().any(|item| {
                matches!(
                    &**item,
                    Item::Reasoning(reasoning)
                        if reasoning.status == ReasoningItemStatus::Running
                            && reasoning.provider_id == provider_id
                )
            })
        };
        if self.streaming_assistant_turn().is_none_or(running) {
            return;
        }
        let Some(assistant) = self.streaming_assistant_turn_mut() else {
            return;
        };

        let mut reasoning = ReasoningItem::new("", ReasoningItemStatus::Running);
        reasoning.provider_id = provider_id;
        assistant
            .items
            .push_back(Arc::new(Item::Reasoning(reasoning)));
    }

    pub fn complete_reasoning_item(
        &mut self,
        provider_id: Option<String>,
        summaries: Vec<String>,
        content: Vec<String>,
        encrypted_content: Option<String>,
    ) {
        let tag = self.settings.model.provider();
        let Some(assistant) = self.streaming_assistant_turn_mut() else {
            return;
        };

        if let Some(reasoning) = assistant.reasoning_mut_rev(|reasoning| {
            reasoning.status == ReasoningItemStatus::Running && reasoning.provider_id == provider_id
        }) {
            if !summaries.is_empty() {
                reasoning.summary = Text::from(summaries.join("\n\n"));
            }
            reasoning.content = content;
            reasoning.encrypted_content = encrypted_content;
            reasoning.provider = Some(tag);
            reasoning.status = ReasoningItemStatus::Completed;
            reasoning.ended_at = Some(SystemTime::now());
            return;
        }

        if let Some(reasoning) = assistant
            .reasoning_mut_rev(|reasoning| reasoning.status == ReasoningItemStatus::Running)
        {
            if reasoning.provider_id.is_none() {
                reasoning.provider_id = provider_id;
            }
            if !summaries.is_empty() {
                reasoning.summary = Text::from(summaries.join("\n\n"));
            }
            reasoning.content = content;
            reasoning.encrypted_content = encrypted_content;
            reasoning.provider = Some(tag);
            reasoning.status = ReasoningItemStatus::Completed;
            reasoning.ended_at = Some(SystemTime::now());
            return;
        }

        let mut reasoning =
            ReasoningItem::new(summaries.join("\n\n"), ReasoningItemStatus::Completed);
        reasoning.provider_id = provider_id;
        reasoning.provider = Some(tag);
        reasoning.content = content;
        reasoning.encrypted_content = encrypted_content;
        reasoning.ended_at = Some(SystemTime::now());
        assistant
            .items
            .push_back(Arc::new(Item::Reasoning(reasoning)));
    }

    /// Appends a provider-origin tool item (with synthetic ids) in a
    /// non-terminal status that needs no approval facts: `Pending`, or
    /// `Running` with empty canonical arguments. `AwaitingApproval`/`Approved`
    /// need a gate and a terminal status needs a `ToolResult`, so both are
    /// rejected with `InvalidToolCall`. Only tests call this today.
    #[doc(hidden)]
    pub fn append_tool_call(
        &mut self,
        name: impl Into<String>,
        input: impl Into<String>,
        status: ToolItemStatus,
    ) -> Result<ItemId, AssistantTurnUpdateError> {
        let lifecycle = match status {
            ToolItemStatus::Pending => ToolLifecycle::pending(),
            ToolItemStatus::Running => ToolLifecycle::running_without_gate(),
            _ => return Err(AssistantTurnUpdateError::InvalidToolCall),
        };
        let assistant = self
            .streaming_assistant_turn_mut()
            .ok_or(AssistantTurnUpdateError::NoStreamingAssistantTurn)?;
        let id = Uuid::new_v4();
        assistant.items.push_back(Arc::new(Item::Tool(ToolItem::new(
            id,
            ToolItemOrigin::provider(format!("fc_append_{id}"), format!("call_append_{id}")),
            name.into(),
            lifecycle,
            input.into(),
            None,
        ))));
        Ok(id)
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
            || streaming.items.iter().any(|item| {
                matches!(&**item, Item::Tool(tool) if tool.provider_item_id() == Some(provider_item_id.as_str()) || tool.call_id() == call_id.as_str())
            })
        {
            return Err(AssistantTurnUpdateError::InvalidToolCall);
        }
        let assistant = self
            .streaming_assistant_turn_mut()
            .ok_or(AssistantTurnUpdateError::NoStreamingAssistantTurn)?;
        let id = Uuid::new_v4();
        assistant.items.push_back(Arc::new(Item::Tool(ToolItem::new(
            id,
            ToolItemOrigin::provider(provider_item_id, call_id),
            name.into(),
            ToolLifecycle::pending(),
            input.into(),
            None,
        ))));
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
                .items
                .iter()
                .find_map(|item| match &**item {
                    Item::Tool(tool) if tool.id == tool_item_id && tool.origin.is_provider() => {
                        Some(tool)
                    }
                    Item::Response(_) | Item::Reasoning(_) | Item::Tool(_) => None,
                })
        })
    }

    #[cfg(test)]
    pub fn provider_tool_item_by_provider_item_id(
        &self,
        provider_item_id: &str,
    ) -> Option<&ToolItem> {
        self.open_assistant_turn()?
            .items
            .iter()
            .find_map(|item| match &**item {
                Item::Tool(tool) if tool.provider_item_id() == Some(provider_item_id) => Some(tool),
                Item::Response(_) | Item::Reasoning(_) | Item::Tool(_) => None,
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
        let Some(assistant) = self.streaming_assistant_turn_mut() else {
            return false;
        };
        assistant.status = AssistantTurnStatus::AwaitingToolResponse;
        true
    }

    pub fn resume_assistant_continuation(&mut self) -> bool {
        let Some(assistant) = self.awaiting_assistant_turn_mut() else {
            return false;
        };
        assistant.status = AssistantTurnStatus::Streaming;
        true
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

    pub fn interrupt_open_tool_items(&mut self) -> bool {
        self.cancel_running_tool_items()
    }

    pub fn tool_item_status(&self, tool_item_id: ItemId) -> Option<ToolItemStatus> {
        self.turns.iter().find_map(|turn| {
            turn.as_assistant()?
                .items
                .iter()
                .find_map(|item| match &**item {
                    Item::Tool(tool) if tool.id == tool_item_id => Some(tool.status()),
                    Item::Response(_) | Item::Reasoning(_) | Item::Tool(_) => None,
                })
        })
    }

    pub fn tool_item_output(&self, tool_item_id: ItemId) -> Option<&str> {
        self.turns.iter().find_map(|turn| {
            turn.as_assistant()?
                .items
                .iter()
                .find_map(|item| match &**item {
                    Item::Tool(tool) if tool.id == tool_item_id => tool.output(),
                    Item::Response(_) | Item::Reasoning(_) | Item::Tool(_) => None,
                })
        })
    }

    pub fn finalize_assistant_turn(&mut self) -> Result<(), AssistantTurnUpdateError> {
        let assistant = self
            .streaming_assistant_turn_mut()
            .ok_or(AssistantTurnUpdateError::NoStreamingAssistantTurn)?;
        assistant.settle_open_items();
        assistant.status = AssistantTurnStatus::Finalized {
            ended_at: end_time_after(assistant.started_at),
        };
        Ok(())
    }

    /// Interrupts the open assistant turn, settling every open tool and
    /// reasoning item so a terminal turn never holds one.
    pub fn interrupt_assistant_turn(&mut self) {
        if let Some(assistant) = self.open_assistant_turn_mut() {
            assistant.settle_open_items();
            assistant.status = AssistantTurnStatus::Interrupted {
                ended_at: end_time_after(assistant.started_at),
            };
        }
    }

    pub fn recover_open_tool_response_turns(&mut self) -> bool {
        self.update_turns_where(
            |turn| {
                turn.as_assistant().is_some_and(|assistant| {
                    matches!(
                        assistant.status,
                        AssistantTurnStatus::Streaming | AssistantTurnStatus::AwaitingToolResponse
                    )
                })
            },
            |turn| {
                if let Some(assistant) = turn.as_assistant_mut() {
                    assistant.settle_open_items();
                    assistant.status = AssistantTurnStatus::Interrupted {
                        ended_at: end_time_after(assistant.started_at),
                    };
                }
            },
        )
    }

    #[cfg(test)]
    pub fn recover_awaiting_tool_response_turns(&mut self) -> bool {
        self.recover_open_tool_response_turns()
    }

    pub fn is_in_flight(&self) -> bool {
        self.turns.iter().rev().any(|turn| {
            turn.as_assistant()
                .is_some_and(|assistant| assistant.status == AssistantTurnStatus::Streaming)
        })
    }

    pub fn last_turn_interrupted(&self) -> bool {
        self.turns
            .iter()
            .rev()
            .find_map(|turn| {
                turn.as_assistant().map(|assistant| {
                    matches!(assistant.status, AssistantTurnStatus::Interrupted { .. })
                })
            })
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
        self.last_assistant_index(|assistant| {
            assistant.status == AssistantTurnStatus::AwaitingToolResponse
        })
    }

    fn open_assistant_index(&self) -> Option<usize> {
        self.last_assistant_index(|assistant| {
            matches!(
                assistant.status,
                AssistantTurnStatus::Streaming | AssistantTurnStatus::AwaitingToolResponse
            )
        })
    }

    fn streaming_assistant_turn(&self) -> Option<&AssistantTurn> {
        self.last_assistant_turn(|assistant| assistant.status == AssistantTurnStatus::Streaming)
    }

    fn streaming_assistant_turn_mut(&mut self) -> Option<&mut AssistantTurn> {
        self.last_assistant_turn_mut(|assistant| assistant.status == AssistantTurnStatus::Streaming)
    }

    fn awaiting_assistant_turn_mut(&mut self) -> Option<&mut AssistantTurn> {
        self.last_assistant_turn_mut(|assistant| {
            assistant.status == AssistantTurnStatus::AwaitingToolResponse
        })
    }

    fn awaiting_assistant_turn(&self) -> Option<&AssistantTurn> {
        self.last_assistant_turn(|assistant| {
            assistant.status == AssistantTurnStatus::AwaitingToolResponse
        })
    }

    fn open_assistant_turn_mut(&mut self) -> Option<&mut AssistantTurn> {
        self.last_assistant_turn_mut(|assistant| {
            matches!(
                assistant.status,
                AssistantTurnStatus::Streaming | AssistantTurnStatus::AwaitingToolResponse
            )
        })
    }

    fn open_assistant_turn(&self) -> Option<&AssistantTurn> {
        self.last_assistant_turn(|assistant| {
            matches!(
                assistant.status,
                AssistantTurnStatus::Streaming | AssistantTurnStatus::AwaitingToolResponse
            )
        })
    }

    fn user_turn_index(&self, turn_id: TurnId) -> Result<usize, UserTurnUpdateError> {
        self.turns
            .iter()
            .position(|turn| turn.as_user().is_some_and(|user| user.id == turn_id))
            .ok_or(UserTurnUpdateError::UnknownUserTurn)
    }

    /// The user turn `turn_id`, copied on write only once `accepts` its status, so a refused
    /// update leaves the turn's `Arc` alone.
    fn user_turn_mut(
        &mut self,
        turn_id: TurnId,
        accepts: impl FnOnce(&UserTurn) -> bool,
    ) -> Result<&mut UserTurn, UserTurnUpdateError> {
        let index = self.user_turn_index(turn_id)?;
        if !self.turns[index].as_user().is_some_and(accepts) {
            return Err(UserTurnUpdateError::InvalidUserTurnStatus);
        }
        self.turns
            .get_mut(index)
            .and_then(|turn| Arc::make_mut(turn).as_user_mut())
            .ok_or(UserTurnUpdateError::UnknownUserTurn)
    }

    fn has_tool_call_id(&self, call_id: &str) -> bool {
        self.turns.iter().any(|turn| match &**turn {
            Turn::User(user) => user.tool_items.iter().any(|tool| tool.call_id() == call_id),
            Turn::Assistant(assistant) => assistant
                .items
                .iter()
                .any(|item| matches!(&**item, Item::Tool(tool) if tool.call_id() == call_id)),
            Turn::DelegatedResult(_) | Turn::Summary(_) => false,
        })
    }

    /// `turn_ids` must be exactly the caller's snapshot of
    /// `submitting_user_turn_ids()` at the moment `select_ready_user_turns`
    /// handed it out; that status is recomputed here from `self.turns`
    /// rather than cached, so a batch requested against stale state is
    /// rejected instead of silently transitioning the wrong turns.
    fn transition_submitting_batch(
        &mut self,
        turn_ids: &[TurnId],
        to: UserTurnStatus,
    ) -> Result<(), UserTurnUpdateError> {
        if self.submitting_user_turn_ids() != turn_ids
            || turn_ids.is_empty()
            || turn_ids.iter().any(|&id| {
                !self.turns.iter().any(|turn| {
                    turn.as_user().is_some_and(|user| {
                        user.id == id && user.status == UserTurnStatus::Submitting
                    })
                })
            })
        {
            return Err(UserTurnUpdateError::InvalidUserTurnBatch);
        }
        self.update_turns_where(
            |turn| {
                turn.as_user()
                    .is_some_and(|user| turn_ids.contains(&user.id))
            },
            |turn| {
                if let Some(user) = turn.as_user_mut() {
                    user.status = to;
                }
            },
        );
        Ok(())
    }

    /// Checks that `SessionStore::write` is only ever handed a session the
    /// transitions built. Sessions are valid by construction (transitions
    /// refuse invalid states; `TryFrom<RawSession>` validates input), so this
    /// is a debug-build regression tripwire, not a runtime check.
    pub(crate) fn is_valid(&self) -> bool {
        self.validate().is_ok()
    }

    pub(crate) fn debug_assert_valid(&self) {
        debug_assert!(
            self.validate().is_ok(),
            "session violates an invariant: {:?}",
            self.validate().err()
        );
    }

    /// Parses stored JSON the way the session store does: input struct first,
    /// then the validating conversion.
    #[cfg(test)]
    pub(crate) fn from_json_for_test(json: &str) -> Result<Session, String> {
        let raw = serde_json::from_str::<RawSession>(json).map_err(|error| error.to_string())?;
        Session::try_from(raw).map_err(|error| error.to_string())
    }

    #[cfg(test)]
    pub(crate) fn from_value_for_test(value: serde_json::Value) -> Result<Session, String> {
        Self::from_json_for_test(&value.to_string())
    }

    /// Asserts this session survives a serialize -> parse round trip, i.e.
    /// that it satisfies every rule a stored session is parsed against.
    #[cfg(test)]
    pub(crate) fn assert_round_trips_for_test(&self) {
        let json = serde_json::to_string(self).unwrap();
        Self::from_json_for_test(&json).unwrap();
    }

    /// The cross-turn rules a `Session` must satisfy. Private: the only
    /// caller is `TryFrom<RawSession>` (and `debug_assert_valid`).
    fn validate(&self) -> Result<(), SessionValidationError> {
        super::todo::validate_todos(self.todos.iter())
            .map_err(SessionValidationError::InvalidTodos)?;
        let mut pending_user_turns = 0;
        let mut active_assistant_turns = 0;
        let mut tool_call_ids = HashSet::new();
        for turn in &self.turns {
            match &**turn {
                Turn::User(user) => {
                    if user.started_at > user.ended_at {
                        return Err(SessionValidationError::InvalidTurnTimestamps);
                    }
                    match user.status {
                        UserTurnStatus::Pending => pending_user_turns += 1,
                        UserTurnStatus::Materializing
                        | UserTurnStatus::Ready
                        | UserTurnStatus::Submitting
                        | UserTurnStatus::Done => {}
                    }
                    let mut call_ids = HashSet::new();
                    for tool in &user.tool_items {
                        // `tool.origin` (miso-0ff.22) already guarantees a
                        // `UserContext` item's `call_id` is set and
                        // non-empty; a user turn's tool items must all be
                        // `UserContext`-origin, which is a cross-type
                        // placement rule (which turn kind an origin may
                        // appear in), not a fact `ToolItem` alone can
                        // enforce, so it stays here.
                        // `status == Completed` and `output.is_some()` used to
                        // be checked separately; `ToolItemLifecycle`
                        // (miso-0ff.27) now guarantees they agree, so a
                        // single match on the settled variant is enough.
                        if !matches!(tool.name.as_str(), "read" | "skill")
                            || !matches!(
                                tool.result(),
                                Some(crate::tool::ToolResult::Completed { .. })
                            )
                            || !tool.origin.is_user_context()
                        {
                            return Err(SessionValidationError::InvalidUserToolItem);
                        }
                        let call_id = tool.call_id();
                        if !call_ids.insert(call_id) {
                            return Err(SessionValidationError::InvalidUserToolItem);
                        }
                        if !tool_call_ids.insert(call_id) {
                            return Err(SessionValidationError::DuplicateToolCorrelation);
                        }
                    }
                }
                Turn::Assistant(assistant) => {
                    if matches!(
                        assistant.status,
                        AssistantTurnStatus::Streaming | AssistantTurnStatus::AwaitingToolResponse
                    ) {
                        active_assistant_turns += 1;
                    }
                    // "Status is terminal iff ended_at is set" is guaranteed
                    // structurally by `AssistantTurnStatus`.
                    if let Some(ended_at) = assistant.ended_at()
                        && assistant.started_at > ended_at
                    {
                        return Err(SessionValidationError::InvalidTurnTimestamps);
                    }
                    let mut provider_item_ids = HashSet::new();
                    let mut call_ids = HashSet::new();
                    for item in &assistant.items {
                        let Item::Tool(tool) = &**item else {
                            continue;
                        };
                        // `tool.origin` can't represent a `provider_item_id`
                        // without a `call_id`, or an empty id. A
                        // `UserContext`-origin item is a real
                        // `ToolItemOrigin`, just not a legal one inside an
                        // `AssistantTurn`; that placement rule is cross-type,
                        // so it stays here.
                        if tool.origin.is_user_context() {
                            return Err(SessionValidationError::UnpairedToolCorrelation);
                        }
                        if let ToolItemOrigin::Provider {
                            provider_item_id,
                            call_id,
                        } = &tool.origin
                            && (!provider_item_ids.insert(provider_item_id)
                                || !call_ids.insert(call_id)
                                || !tool_call_ids.insert(call_id.as_str()))
                        {
                            return Err(SessionValidationError::DuplicateToolCorrelation);
                        }
                        if !tool.lifecycle_agrees_with_origin() {
                            return Err(SessionValidationError::InvalidToolLifecycle);
                        }
                        if tool.lifecycle.is_open()
                            && matches!(
                                assistant.status,
                                AssistantTurnStatus::Finalized { .. }
                                    | AssistantTurnStatus::Interrupted { .. }
                            )
                        {
                            return Err(SessionValidationError::InvalidToolLifecycle);
                        }
                    }
                }
                Turn::DelegatedResult(_) => {}
                Turn::Summary(summary) => {
                    if summary.started_at > summary.ended_at {
                        return Err(SessionValidationError::InvalidTurnTimestamps);
                    }
                }
            }
        }

        if pending_user_turns > 1 {
            return Err(SessionValidationError::MultiplePendingUserTurns);
        }
        if active_assistant_turns > 1 {
            return Err(SessionValidationError::MultipleActiveAssistantTurns);
        }
        Ok(())
    }
}

/// Wall-clock end time for a turn that started at `started_at`, clamped so
/// a clock step backwards can't put the end before the start.
fn end_time_after(started_at: DateTime<Utc>) -> DateTime<Utc> {
    Utc::now().max(started_at)
}

fn is_user_context_result(tool: &ToolItem) -> bool {
    matches!(tool.name.as_str(), "read" | "skill")
        && matches!(
            tool.result(),
            Some(crate::tool::ToolResult::Completed { .. })
        )
        && tool.origin.is_user_context()
}

#[derive(Debug, Error)]
pub enum SessionValidationError {
    #[error("invalid checklist: {0}")]
    InvalidTodos(&'static str),
    #[error("turn timestamps are invalid")]
    InvalidTurnTimestamps,
    #[error("session contains multiple pending user turns")]
    MultiplePendingUserTurns,
    #[error("session contains multiple active assistant turns")]
    MultipleActiveAssistantTurns,
    #[error("provider tool correlation IDs must be paired")]
    UnpairedToolCorrelation,
    #[error("provider tool correlation IDs must be unique within an assistant turn")]
    DuplicateToolCorrelation,
    #[error(
        "tool item lifecycle is invalid: a provider call that ran needs canonical arguments, a \
         denied call needs an approval gate, a call that never left its approval prompt can only \
         be cancelled or failed, and no tool item may be open inside a terminal assistant turn"
    )]
    InvalidToolLifecycle,
    #[error("user-owned tool items must be completed read or skill results with a call ID")]
    InvalidUserToolItem,
    #[error("invalid shell permission rules: {0}")]
    InvalidShellRules(String),
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod common_tool_tests;

#[cfg(test)]
pub(crate) fn fixture_tool_result(status: ToolItemStatus, text: String) -> crate::tool::ToolResult {
    use crate::tool::{ToolError, ToolOutput, ToolResult};
    let execution = match status {
        ToolItemStatus::Failed => Err(ToolError::failure("test_failure", text)),
        ToolItemStatus::Denied => Err(ToolError::denied(text)),
        ToolItemStatus::Cancelled | ToolItemStatus::Interrupted => {
            Err(ToolError::interrupted(ToolOutput::from(text)))
        }
        _ => Ok(ToolOutput::from(text)),
    };
    ToolResult::from_execution(execution, status != ToolItemStatus::Cancelled)
}

#[cfg(test)]
mod delegation_tests;

#[cfg(test)]
mod transition_guard_tests;

#[cfg(test)]
mod baseline_tests;

#[cfg(test)]
mod same_tests;
