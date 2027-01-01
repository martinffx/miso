//! The functional core of a Session: every durable change is a `SessionEvent` folded in by
//! `Session::update`; every streaming change is a `LiveDelta` folded in by `Session::stream`.
//!
//! Both copy on write, so an untouched turn keeps its `Arc` (ADR-0012), and both insert or
//! replace by id, never by position, so they work on a partial copy of a Session. Nothing here
//! performs IO, reads a clock or mints an id: the caller builds the event with its ids and
//! timestamps inside it.

use std::time::SystemTime;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use std::sync::Arc;
use thiserror::Error;
use uuid::Uuid;

use super::{
    Accumulation, AssistantTurn, CallSettings, CallUsage, Continuation, Item, ItemId, LiveChange,
    LiveState, OpenError, RawSession, ReasoningItem, ReasoningItemStatus, ResponseItem,
    RestoredUserTurn, RunOutcome, Session, SessionKind, SessionUsage, SettleError, Text, Turn,
    TurnHeader, TurnId,
};
use crate::config::{ModelId, ProviderId};
use crate::mcp_permissions::McpRules;
use crate::project::SessionOrigin;
use crate::shell_permissions::{RuleSetError, ShellRules};
use crate::todo::TodoItem;
use crate::tool::context::ToolProgress;

pub use super::rejection::Rejection;

/// A durable change to a Session: an upsert keyed by id, the only way a Session changes inside
/// the Agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum SessionEvent {
    /// A new Session, a child's first write, an import or a test seed: carries the whole Session.
    Created {
        id: Uuid,
        kind: SessionKind,
        origin: SessionOrigin,
        branch: Option<String>,
        created_at: DateTime<Utc>,
        #[serde(deserialize_with = "session_from_raw")]
        session: Box<Session>,
    },
    /// Inserts a new turn right after `after` (first when `None`), or replaces the turn with the
    /// same id where it stands, ignoring `after`. A header carries no items: a new assistant or
    /// user turn starts with none and a replaced one keeps the items it holds. `after` names the nearest turn already logged,
    /// since an assistant turn's header is logged late and a turn logged meanwhile must not
    /// replay ahead of it. A new turn goes past any turn that is not logged yet.
    TurnUpserted {
        turn: TurnHeader,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<TurnId>,
    },
    /// Inserts an item right after `after` (first when `None`), or replaces the item with the
    /// same id where it stands. The item is an assistant item, or a user turn's snapshot tool
    /// item.
    ItemUpserted {
        turn_id: TurnId,
        after: Option<ItemId>,
        item: Box<Item>,
    },
    /// Removes a turn. A move is a removal followed by an upsert.
    TurnRemoved {
        turn_id: TurnId,
    },
    SessionSet(SessionField),
    /// One Provider Call's usage, added to the Session's totals.
    UsageRecorded {
        usage: CallUsage,
        /// The model the call ran on; a log written before usage was kept by model has none.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<ModelId>,
    },
    /// What one Assignment used, added to the Delegating Session's totals. Its `last_call` is
    /// ignored.
    UsageAbsorbed {
        usage: SessionUsage,
    },
    /// A request that changed nothing.
    Rejected {
        reason: Rejection,
    },
}

/// The Session-level fields an event can set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionField {
    Runtime(super::SessionRuntime),
    ActivePlan(Option<super::ActivePlan>),
    Todos(imbl::Vector<TodoItem>),
    /// Root only.
    ShellRules(ShellRules),
    /// Root only.
    McpRules(McpRules),
    /// Root only.
    Model(Option<ModelId>),
    /// Root only.
    AutoApproval(bool),
    /// Root only.
    Yolo(bool),
    Restorations(imbl::Vector<RestoredUserTurn>),
    /// Delegated only, and forward-only.
    DelegationOutcome(RunOutcome),
    /// Delegated only: opens the next Assignment from the Session's usage at this point.
    AssignmentOpened,
    /// Where the Session now runs: replaces the origin `Created` logged, as when a resumed
    /// Session's Launch Directory no longer exists. A Session holds no origin, so folding it
    /// changes nothing in memory; the log's readers report the latest one.
    Origin(SessionOrigin),
    Continuation(Continuation),
    /// The Mode the Session's work runs in, so that cut-off work continues in it. A log without
    /// one does not say.
    Mode(Arc<str>),
}

/// A streaming change: applied and published, never logged.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum LiveDelta {
    AssistantTurnStarted {
        turn_id: TurnId,
        started_at: DateTime<Utc>,
    },
    /// Extends the response item `item_id`, creating it when it is new.
    TextChunk {
        item_id: ItemId,
        text: String,
    },
    /// Extends the running reasoning item `item_id`, creating it when it is new. `started_at` is
    /// the caller's clock, used only when the item is new; `provider_id` is adopted when the
    /// item has none.
    ReasoningChunk {
        item_id: ItemId,
        provider_id: Option<String>,
        text: String,
        started_at: SystemTime,
    },
    /// Completes the running reasoning item `item_id`, creating a completed one when it is new.
    /// Carries the provider tag (from the model) and the end time, which the caller reads.
    ReasoningCompleted {
        item_id: ItemId,
        provider_id: Option<String>,
        summaries: Vec<String>,
        content: Vec<String>,
        encrypted_content: Option<String>,
        provider: ProviderId,
        started_at: SystemTime,
        ended_at: SystemTime,
    },
    External(super::ExternalActivity),
    ToolProgress {
        item_id: ItemId,
        progress: ToolProgress,
    },
}

#[derive(Debug, Error)]
pub enum ApplyError {
    #[error("a Session can bind an ACP conversation only once, before its first turn")]
    RuntimeAlreadySet,
    #[error("unknown turn {0}")]
    UnknownTurn(TurnId),
    #[error("unknown item {0}")]
    UnknownItem(ItemId),
    #[error("turn {0} already exists")]
    TurnExists(TurnId),
    #[error("turn {0} cannot be replaced by a turn of another kind")]
    TurnKindChanged(TurnId),
    #[error("turn {0} holds no items")]
    TurnHasNoItems(TurnId),
    #[error("item {0} is not a tool item, the only kind a user turn holds")]
    NotAToolItem(ItemId),
    #[error("item {0} is not the kind of item, or not in the state, the change needs")]
    WrongItemKind(ItemId),
    #[error("no assistant turn is streaming")]
    NoStreamingTurn,
    #[error("the Created event does not match the Session it carries")]
    CreatedMismatch,
    #[error("a delegated session has no shell or MCP rules, stored model, or auto-approval")]
    NotRoot,
    #[error("invalid MCP rules: {0}")]
    InvalidMcpRules(#[source] RuleSetError),
    #[error(transparent)]
    Settle(#[from] SettleError),
    #[error(transparent)]
    Open(#[from] OpenError),
    #[error("the event would break a session rule: {0}")]
    Invalid(#[from] super::SessionValidationError),
}

fn session_from_raw<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Box<Session>, D::Error> {
    let raw = RawSession::deserialize(deserializer)?;
    Session::try_from(raw)
        .map(Box::new)
        .map_err(serde::de::Error::custom)
}

pub(super) fn item_id(item: &Item) -> ItemId {
    match item {
        Item::External(activity) => activity.id(),
        Item::Response(response) => response.id,
        Item::Reasoning(reasoning) => reasoning.id,
        Item::Tool(tool) => tool.id,
    }
}

/// Whether a turn's header is in the log. A Streaming assistant turn with no tool item is not:
/// its header is logged by its first tool call or when it leaves Streaming.
pub(super) fn is_logged(turn: &Turn) -> bool {
    match turn {
        Turn::Assistant(assistant) => {
            assistant.status != super::AssistantTurnStatus::Streaming
                || assistant.last_tool_position().is_some()
        }
        Turn::User(_) | Turn::DelegatedResult(_) | Turn::DelegatedMessage(_) | Turn::Summary(_) => {
            true
        }
    }
}

/// The position of the Running reasoning item `item_id` in `assistant`, `None` when the id is new.
fn running_reasoning(
    assistant: &AssistantTurn,
    item_id: ItemId,
) -> Result<Option<usize>, ApplyError> {
    let Some(position) = assistant
        .items
        .iter()
        .position(|item| self::item_id(item) == item_id)
    else {
        return Ok(None);
    };
    match &*assistant.items[position] {
        Item::Reasoning(reasoning) if reasoning.status == ReasoningItemStatus::Running => {
            Ok(Some(position))
        }
        Item::External(_) | Item::Response(_) | Item::Reasoning(_) | Item::Tool(_) => {
            Err(ApplyError::WrongItemKind(item_id))
        }
    }
}

fn adopt_provider_id(reasoning: &mut ReasoningItem, provider_id: &Option<String>) {
    if reasoning.provider_id.is_none() {
        reasoning.provider_id = provider_id.clone();
    }
}

/// Inserts `new` right after `after` (first when `None`), or replaces the item with its id where
/// it stands, comparing only the item with that id. `None` when that item is held and equal:
/// the caller then sets nothing, so the turn keeps its `Arc` and no other item is compared.
fn upsert_item<T: Clone + PartialEq>(
    held: &imbl::Vector<std::sync::Arc<T>>,
    after: Option<ItemId>,
    new: &T,
    id_of: impl Fn(&T) -> ItemId,
) -> Result<Option<imbl::Vector<std::sync::Arc<T>>>, ApplyError> {
    let id = id_of(new);
    if let Some(position) = held.iter().position(|item| id_of(item) == id) {
        if *held[position] == *new {
            return Ok(None);
        }
        let mut items = held.clone();
        items.set(position, std::sync::Arc::new(new.clone()));
        return Ok(Some(items));
    }
    let at = match after {
        None => 0,
        Some(after) => {
            held.iter()
                .position(|item| id_of(item) == after)
                .ok_or(ApplyError::UnknownItem(after))?
                + 1
        }
    };
    let mut items = held.clone();
    items.insert(at, std::sync::Arc::new(new.clone()));
    Ok(Some(items))
}

/// The turn an upsert leaves in place of `held`: the incoming header, with the items `held`
/// already has.
fn merge_turn(held: &Turn, incoming: &TurnHeader) -> Result<Turn, ApplyError> {
    incoming
        .replacing(held)
        .ok_or_else(|| ApplyError::TurnKindChanged(held.id()))
}

impl Session {
    /// Folds one event into a copy of this Session and validates the result. Untouched turns
    /// keep their `Arc`s. The Agent folds through `fold` (a draft or a replay validates once), and
    /// so does the Client, which folds each line of a batch and validates once per batch
    /// (`validate_folded`); this one-event form is what the tests use.
    #[cfg(any(test, feature = "test-support"))]
    pub fn update(&self, event: &SessionEvent) -> Result<Session, ApplyError> {
        let next = self.fold(event)?;
        next.validate()?;
        Ok(next)
    }

    /// `update` without the whole-Session validation: the event's own checks (ids, kinds,
    /// `after`) still run. Replay folds a whole log this way and validates once at the end.
    pub fn fold(&self, event: &SessionEvent) -> Result<Session, ApplyError> {
        let next = match event {
            SessionEvent::Created {
                id,
                kind,
                session,
                origin: _,
                branch: _,
                created_at: _,
            } => {
                if *id != session.id || *kind != session.kind {
                    return Err(ApplyError::CreatedMismatch);
                }
                Session {
                    settings: self.settings.clone(),
                    intake: super::UserTurnIntake {
                        pending_restorations: session.intake.pending_restorations.clone(),
                        accumulation: self.intake.accumulation,
                    },
                    live: self.live.clone(),
                    ..(**session).clone()
                }
            }
            SessionEvent::TurnUpserted { turn, after } => {
                let is_new = self.turn_index(turn.id()).is_none();
                let mut next = self.with_turn_upserted(turn, *after)?;
                next.continuation = next.continuation.after_upsert(turn, is_new);
                // The tally is dropped when its turn ends, so a replay (which has no deltas)
                // and the live Session agree.
                if let super::TurnHeader::Assistant(header) = turn
                    && matches!(
                        header.status(),
                        super::TurnStatus::Finalized | super::TurnStatus::Interrupted
                    )
                {
                    next.live.clear_turn_output();
                }
                next
            }
            SessionEvent::ItemUpserted {
                turn_id,
                after,
                item,
            } => self.with_item_upserted(*turn_id, *after, item)?,
            SessionEvent::TurnRemoved { turn_id } => self.with_turn_removed(*turn_id)?,
            SessionEvent::SessionSet(field) => self.with_field_set(field)?,
            SessionEvent::UsageRecorded { usage, model } => {
                let mut next = self.clone();
                next.usage.record(*usage, model.as_ref());
                // Followers can see the new usage before the matching live change.
                next.live.set_context_breakdown(None);
                next.live.record_output(usage.tokens.output);
                next
            }
            SessionEvent::UsageAbsorbed { usage } => {
                let mut next = self.clone();
                next.usage.absorb(usage.clone());
                next
            }
            SessionEvent::Rejected { reason: _ } => self.clone(),
        };
        Ok(next)
    }

    /// Validates a Session built by `fold`: the one whole-Session check a replay makes.
    pub fn validate_folded(&self) -> Result<(), ApplyError> {
        Ok(self.validate()?)
    }

    /// Folds one streaming change into a copy of this Session. Nothing here is logged.
    pub fn stream(&self, delta: &LiveDelta) -> Result<Session, ApplyError> {
        let mut next = self.clone();
        // What streams into a marker, or may be a call of one, is not held.
        let marked = match delta {
            LiveDelta::AssistantTurnStarted { .. } => false,
            LiveDelta::ToolProgress { item_id, .. } => {
                !self.oversized.is_empty() && !self.holds_tool_item(*item_id)
            }
            LiveDelta::TextChunk { .. }
            | LiveDelta::ReasoningChunk { .. }
            | LiveDelta::ReasoningCompleted { .. }
            | LiveDelta::External(_) => self
                .streaming_assistant_turn()
                .is_some_and(|turn| self.oversized.contains(&turn.id)),
        };
        if marked {
            return Ok(next);
        }
        match delta {
            LiveDelta::AssistantTurnStarted {
                turn_id,
                started_at,
            } => {
                if self.turn_index(*turn_id).is_some() {
                    return Err(ApplyError::TurnExists(*turn_id));
                }
                if self.has_active_assistant_turn() {
                    return Err(super::SessionValidationError::MultipleActiveAssistantTurns.into());
                }
                // A Delegated Result or message the call did not take arrived after it was made, so
                // the reply goes ahead of it: the call that takes it then finds it in its place.
                let at = self.unseen_turns_start();
                next.turns.insert(
                    at,
                    std::sync::Arc::new(Turn::Assistant(AssistantTurn {
                        id: *turn_id,
                        started_at: *started_at,
                        items: imbl::Vector::new(),
                        status: super::AssistantTurnStatus::Streaming,
                    })),
                );
                next.live.start_turn_output(*turn_id);
            }
            LiveDelta::External(activity) => {
                let assistant = next
                    .streaming_assistant_turn_mut()
                    .ok_or(ApplyError::NoStreamingTurn)?;
                let updated = Arc::new(Item::External(activity.clone()));
                if let Some(position) = assistant
                    .items
                    .iter()
                    .position(|item| item_id(item) == activity.id())
                {
                    if !matches!(&*assistant.items[position],Item::External(old) if old.call_id()==activity.call_id())
                    {
                        return Err(ApplyError::WrongItemKind(activity.id()));
                    }
                    assistant.items.set(position, updated);
                } else {
                    assistant.items.push_back(updated);
                }
            }
            LiveDelta::TextChunk { item_id, text } => {
                if text.is_empty() {
                    return Ok(next);
                }
                next.live.stream_output(text.len());
                let assistant = next
                    .streaming_assistant_turn_mut()
                    .ok_or(ApplyError::NoStreamingTurn)?;
                match assistant
                    .items
                    .iter()
                    .position(|item| self::item_id(item) == *item_id)
                {
                    Some(position) => {
                        if !matches!(&*assistant.items[position], Item::Response(_)) {
                            return Err(ApplyError::WrongItemKind(*item_id));
                        }
                        if let Item::Response(response) =
                            std::sync::Arc::make_mut(&mut assistant.items[position])
                        {
                            response.text.push_str(text);
                        }
                    }
                    None => assistant
                        .items
                        .push_back(std::sync::Arc::new(Item::Response(ResponseItem {
                            id: *item_id,
                            text: Text::from(text.as_str()),
                        }))),
                }
            }
            LiveDelta::ReasoningChunk {
                item_id,
                provider_id,
                text,
                started_at,
            } => {
                next.live.stream_output(text.len());
                let assistant = next
                    .streaming_assistant_turn_mut()
                    .ok_or(ApplyError::NoStreamingTurn)?;
                match running_reasoning(assistant, *item_id)? {
                    Some(position) => {
                        if let Item::Reasoning(reasoning) =
                            std::sync::Arc::make_mut(&mut assistant.items[position])
                        {
                            adopt_provider_id(reasoning, provider_id);
                            reasoning.summary.push_str(text);
                        }
                    }
                    None => assistant
                        .items
                        .push_back(std::sync::Arc::new(Item::Reasoning(ReasoningItem {
                            id: *item_id,
                            provider_id: provider_id.clone(),
                            summary: Text::from(text.as_str()),
                            content: Vec::new(),
                            encrypted_content: None,
                            provider: None,
                            status: ReasoningItemStatus::Running,
                            started_at: Some(*started_at),
                            ended_at: None,
                        }))),
                }
            }
            LiveDelta::ReasoningCompleted {
                item_id,
                provider_id,
                summaries,
                content,
                encrypted_content,
                provider,
                started_at,
                ended_at,
            } => {
                let assistant = next
                    .streaming_assistant_turn_mut()
                    .ok_or(ApplyError::NoStreamingTurn)?;
                match running_reasoning(assistant, *item_id)? {
                    Some(position) => {
                        if let Item::Reasoning(reasoning) =
                            std::sync::Arc::make_mut(&mut assistant.items[position])
                        {
                            adopt_provider_id(reasoning, provider_id);
                            if !summaries.is_empty() {
                                reasoning.summary = Text::from(summaries.join("\n\n"));
                            }
                            reasoning.content = content.clone();
                            reasoning.encrypted_content = encrypted_content.clone();
                            reasoning.provider = Some(provider.clone());
                            reasoning.status = ReasoningItemStatus::Completed;
                            reasoning.ended_at = Some(*ended_at);
                        }
                    }
                    None => assistant
                        .items
                        .push_back(std::sync::Arc::new(Item::Reasoning(ReasoningItem {
                            id: *item_id,
                            provider_id: provider_id.clone(),
                            summary: Text::from(summaries.join("\n\n")),
                            content: content.clone(),
                            encrypted_content: encrypted_content.clone(),
                            provider: Some(provider.clone()),
                            status: ReasoningItemStatus::Completed,
                            started_at: Some(*started_at),
                            ended_at: Some(*ended_at),
                        }))),
                }
            }
            LiveDelta::ToolProgress { item_id, progress } => {
                if !self.holds_tool_item(*item_id) {
                    return Err(ApplyError::UnknownItem(*item_id));
                }
                next.live.set_tool_progress(*item_id, progress.clone());
            }
        }
        Ok(next)
    }

    /// Applies one live change to a copy of this Session. Nothing here is logged; a value the
    /// Session already holds keeps its pointer.
    pub fn apply_live(&self, change: &LiveChange) -> Session {
        let mut next = self.clone();
        next.live.apply(change);
        next
    }

    /// The Session's durable fields as a JSON value, for comparing Sessions by value (a replayed
    /// Session shares no pointers with the live one).
    #[cfg(any(debug_assertions, test, feature = "test-support"))]
    pub fn durable_value(&self) -> Result<serde_json::Value, serde_json::Error> {
        serde_json::to_value(self.logged_snapshot())
    }

    fn turn_index(&self, id: TurnId) -> Option<usize> {
        self.turns.iter().position(|turn| turn.id() == id)
    }

    fn holds_tool_item(&self, id: ItemId) -> bool {
        self.turns.iter().any(|turn| match &**turn {
            Turn::Assistant(assistant) => assistant
                .items
                .iter()
                .any(|item| matches!(&**item, Item::Tool(tool) if tool.id == id)),
            Turn::User(user) => user.tool_items.iter().any(|tool| tool.id == id),
            Turn::DelegatedResult(_) | Turn::DelegatedMessage(_) | Turn::Summary(_) => false,
        })
    }

    /// The nearest turn before `id` that is already logged (the last logged turn when `id` is
    /// `None` or not held): the `after` of a turn's `TurnUpserted`.
    pub(super) fn logged_predecessor(&self, id: Option<TurnId>) -> Option<TurnId> {
        let end = id
            .and_then(|id| self.turn_index(id))
            .unwrap_or(self.turns.len());
        self.turns
            .iter()
            .take(end)
            .rev()
            .find(|turn| is_logged(turn))
            .map(|turn| turn.id())
    }

    fn with_turn_upserted(
        &self,
        turn: &TurnHeader,
        after: Option<TurnId>,
    ) -> Result<Session, ApplyError> {
        let mut next = self.clone();
        match self.turn_index(turn.id()) {
            None => {
                let mut at = match after {
                    None => 0,
                    Some(after) => {
                        self.turn_index(after)
                            .ok_or(ApplyError::UnknownTurn(after))?
                            + 1
                    }
                };
                // A turn whose header is not logged yet replays after this one, so this one
                // goes past it to keep the order the Session already has.
                while self.turns.get(at).is_some_and(|held| !is_logged(held)) {
                    at += 1;
                }
                next.turns
                    .insert(at, std::sync::Arc::new(turn.clone().into_new_turn()));
            }
            Some(index) if self.oversized.contains(&turn.id()) => {
                // A marker holds no content to keep, and takes the header for its status.
                next.turns
                    .set(index, std::sync::Arc::new(turn.clone().into_new_turn()));
            }
            Some(index) => {
                // Compare the incoming header with the held turn's own header, not the merged
                // turn with the held one: the merge keeps the held items, so comparing it would
                // also walk and compare every item the turn holds. Equal headers leave the turn
                // as it is, `Arc` and all.
                if TurnHeader::from(&*self.turns[index]) != *turn {
                    let merged = merge_turn(&self.turns[index], turn)?;
                    next.turns.set(index, std::sync::Arc::new(merged));
                }
            }
        }
        Ok(next)
    }

    fn with_item_upserted(
        &self,
        turn_id: TurnId,
        after: Option<ItemId>,
        item: &Item,
    ) -> Result<Session, ApplyError> {
        let index = self
            .turn_index(turn_id)
            .ok_or(ApplyError::UnknownTurn(turn_id))?;
        // The items an upsert leaves, or `None` when it changes nothing: the turn then keeps its
        // `Arc`. A marker takes none.
        let updated = match &*self.turns[index] {
            _ if self.oversized.contains(&turn_id) => None,
            Turn::Assistant(assistant) => {
                upsert_item(&assistant.items, after, item, item_id)?.map(|items| {
                    Turn::Assistant(AssistantTurn {
                        items,
                        ..assistant.clone()
                    })
                })
            }
            Turn::User(user) => {
                let Item::Tool(tool) = item else {
                    return Err(ApplyError::NotAToolItem(item_id(item)));
                };
                upsert_item(&user.tool_items, after, tool, |tool| tool.id)?.map(|items| {
                    Turn::User(super::UserTurn {
                        tool_items: items,
                        ..user.clone()
                    })
                })
            }
            Turn::DelegatedResult(_) | Turn::DelegatedMessage(_) | Turn::Summary(_) => {
                return Err(ApplyError::TurnHasNoItems(turn_id));
            }
        };
        let mut next = self.clone();
        if let Some(updated) = updated {
            next.turns.set(index, std::sync::Arc::new(updated));
        }
        // A tool that is no longer open has no live progress, here and in every follower.
        if let Item::Tool(tool) = item
            && !tool.status().is_open()
        {
            next.live.prune_tool_progress(tool.id());
        }
        Ok(next)
    }

    fn with_turn_removed(&self, turn_id: TurnId) -> Result<Session, ApplyError> {
        let index = self
            .turn_index(turn_id)
            .ok_or(ApplyError::UnknownTurn(turn_id))?;
        let mut next = self.clone();
        next.turns.remove(index);
        next.oversized.remove(&turn_id);
        next.intake.accumulation.close_if(turn_id);
        Ok(next)
    }

    fn with_field_set(&self, field: &SessionField) -> Result<Session, ApplyError> {
        let mut next = self.clone();
        match field {
            SessionField::Runtime(runtime) => {
                self.check_binding(runtime)?;
                next.runtime = Arc::new(runtime.clone());
            }
            SessionField::ActivePlan(plan) => next.active_plan = plan.clone(),
            SessionField::Todos(todos) => next.todos = todos.clone(),
            SessionField::Restorations(restorations) => {
                next.intake.pending_restorations = restorations.clone();
            }
            SessionField::ShellRules(rules) => match &mut next.kind {
                SessionKind::Root { shell, .. } => *shell = rules.clone(),
                SessionKind::Delegated(_) => return Err(ApplyError::NotRoot),
            },
            SessionField::McpRules(rules) => match &mut next.kind {
                SessionKind::Root { mcp, .. } => **mcp = rules.clone(),
                SessionKind::Delegated(_) => return Err(ApplyError::NotRoot),
            },
            SessionField::Model(stored) => match &mut next.kind {
                SessionKind::Root { model, .. } => *model = stored.clone(),
                SessionKind::Delegated(_) => return Err(ApplyError::NotRoot),
            },
            SessionField::AutoApproval(enabled) => match &mut next.kind {
                SessionKind::Root { auto_approval, .. } => *auto_approval = *enabled,
                SessionKind::Delegated(_) => return Err(ApplyError::NotRoot),
            },
            SessionField::Yolo(on) => match &mut next.kind {
                SessionKind::Root { yolo, .. } => *yolo = *on,
                SessionKind::Delegated(_) => return Err(ApplyError::NotRoot),
            },
            SessionField::DelegationOutcome(outcome) => {
                super::session_deciders::settle_kind(&mut next.kind, outcome.clone())?;
            }
            SessionField::AssignmentOpened => {
                let assistant_turns = next.assistant_turn_count();
                super::session_deciders::open_kind(
                    &mut next.kind,
                    next.usage.clone(),
                    assistant_turns,
                )?;
                next.continuation = Continuation::default();
            }
            SessionField::Origin(_) => {}
            SessionField::Continuation(continuation) => next.continuation = *continuation,
            SessionField::Mode(mode) => next.mode = Some(Arc::clone(mode)),
        }
        Ok(next)
    }
}

/// A working copy of a Session for one request: the Session, the events applied to it so far in
/// order, and the in-memory-only changes (accumulation, settings, `LiveState`) that are never
/// events. Chained steps apply one decider result at a time, so a later step reads the earlier
/// one's result.
#[derive(Debug)]
pub struct SessionDraft {
    /// The Session the draft was made from: a commit checks it is still the held one.
    base: Session,
    session: Session,
    events: Vec<SessionEvent>,
    /// The streaming changes applied, in order, each with how many events came before it.
    deltas: Vec<DraftDelta>,
}

/// A streaming or live change a draft applied: followers need it, in order among the draft's
/// events, since a commit publishes it with them but never logs it.
#[derive(Debug, Clone)]
pub struct DraftDelta {
    /// How many of the draft's events were applied before this change.
    pub after_events: usize,
    pub update: DraftUpdate,
}

/// What a draft applied in memory without logging it.
#[derive(Debug, Clone)]
pub enum DraftUpdate {
    Delta(LiveDelta),
    Live(LiveChange),
}

impl SessionDraft {
    pub fn new(session: Session) -> Self {
        Self {
            base: session.clone(),
            session,
            events: Vec::new(),
            deltas: Vec::new(),
        }
    }

    pub fn base(&self) -> &Session {
        &self.base
    }

    pub fn session(&self) -> &Session {
        &self.session
    }

    pub fn events(&self) -> &[SessionEvent] {
        &self.events
    }

    /// Applies one decider result. All of its events apply or none do; the Session is validated
    /// once the whole result is in, since a decider's events are one change (a turn's header may
    /// end it while its items settle in the events after).
    pub fn apply(
        &mut self,
        events: impl IntoIterator<Item = SessionEvent>,
    ) -> Result<(), ApplyError> {
        let events: Vec<SessionEvent> = events.into_iter().collect();
        if events.is_empty() {
            return Ok(());
        }
        let mut session = self.session.clone();
        for event in &events {
            session = session.fold(event)?;
        }
        session.validate_folded()?;
        self.session = session;
        self.events.extend(events);
        Ok(())
    }

    /// Applies a streaming change in memory: published with the commit, never logged.
    pub fn stream(&mut self, delta: &LiveDelta) -> Result<(), ApplyError> {
        self.session = self.session.stream(delta)?;
        self.deltas.push(DraftDelta {
            after_events: self.events.len(),
            update: DraftUpdate::Delta(delta.clone()),
        });
        Ok(())
    }

    /// Applies a live change in memory: published with the commit, never logged.
    pub fn emit(&mut self, change: LiveChange) {
        if let LiveChange::RuntimeCapabilities(capabilities) = &change
            && self.session.live().runtime_capabilities() == capabilities.as_ref()
        {
            return;
        }
        self.session.live.apply(&change);
        self.deltas.push(DraftDelta {
            after_events: self.events.len(),
            update: DraftUpdate::Live(change),
        });
    }

    pub fn live_mut(&mut self) -> &mut LiveState {
        &mut self.session.live
    }

    pub fn settings_mut(&mut self) -> &mut CallSettings {
        &mut self.session.settings
    }

    pub fn accumulation_mut(&mut self) -> &mut Accumulation {
        &mut self.session.intake.accumulation
    }

    pub fn into_parts(self) -> (Session, Vec<SessionEvent>, Vec<DraftDelta>) {
        (self.session, self.events, self.deltas)
    }
}

#[cfg(test)]
#[path = "event_tests.rs"]
mod tests;

#[cfg(test)]
mod wire_tests {
    use super::*;
    use std::time::Duration;

    fn round_trip(delta: LiveDelta) {
        let wire = serde_json::to_string(&delta).unwrap();
        assert_eq!(serde_json::from_str::<LiveDelta>(&wire).unwrap(), delta);
    }

    #[test]
    fn live_deltas_round_trip() {
        let started_at = SystemTime::UNIX_EPOCH + Duration::new(1_700_000_000, 123_456_789);
        round_trip(LiveDelta::AssistantTurnStarted {
            turn_id: Uuid::new_v4(),
            started_at: Utc::now(),
        });
        round_trip(LiveDelta::TextChunk {
            item_id: Uuid::new_v4(),
            text: "hi".into(),
        });
        round_trip(LiveDelta::ReasoningChunk {
            item_id: Uuid::new_v4(),
            provider_id: Some("rs_1".into()),
            text: "thinking".into(),
            started_at,
        });
        round_trip(LiveDelta::ReasoningCompleted {
            item_id: Uuid::new_v4(),
            provider_id: None,
            summaries: vec!["s".into()],
            content: Vec::new(),
            encrypted_content: Some("x".into()),
            provider: crate::config::ProviderId::new("openai").unwrap(),
            started_at,
            ended_at: started_at + Duration::from_secs(2),
        });
        round_trip(LiveDelta::ToolProgress {
            item_id: Uuid::new_v4(),
            progress: ToolProgress {
                started_at: None,
                text: "50%".into(),
                data: Some(Box::new(serde_json::json!({"done": 1}))),
            },
        });
        round_trip(LiveDelta::ToolProgress {
            item_id: Uuid::new_v4(),
            progress: ToolProgress {
                started_at: chrono::DateTime::from_timestamp(1_700_000_000, 0),
                text: String::new(),
                data: None,
            },
        });
    }

    #[test]
    fn times_travel_in_serdes_default_form() {
        let delta = LiveDelta::ReasoningChunk {
            item_id: Uuid::nil(),
            provider_id: None,
            text: String::new(),
            started_at: SystemTime::UNIX_EPOCH,
        };
        let wire = serde_json::to_value(&delta).unwrap();
        assert_eq!(
            wire["ReasoningChunk"]["started_at"],
            serde_json::json!({"secs_since_epoch": 0, "nanos_since_epoch": 0})
        );
    }

    #[test]
    fn an_unknown_delta_is_rejected() {
        assert!(serde_json::from_str::<LiveDelta>(r#"{"Teleport":{}}"#).is_err());
    }
}
