use serde::Deserialize;
use std::collections::HashSet;
use std::sync::Arc;
use thiserror::Error;
use uuid::Uuid;

use super::{
    Accumulation, AssistantTurn, AssistantTurnStatus, CallSettings, Item, LiveState,
    RestoredUserTurn, Session, SessionKind, ToolItemOrigin, Turn, TurnStatus, UserTurnStatus,
};
use crate::identity::{Same, same_vec};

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
    todos: imbl::Vector<crate::agent::todo::TodoItem>,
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
    todos: &'a imbl::Vector<crate::agent::todo::TodoItem>,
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

impl Session {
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

    /// The cross-turn rules a `Session` must satisfy. Production callers are
    /// `TryFrom<RawSession>` and `debug_assert_valid`; `types` tests also call it.
    pub(super) fn validate(&self) -> Result<(), SessionValidationError> {
        crate::agent::todo::validate_todos(self.todos.iter())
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
