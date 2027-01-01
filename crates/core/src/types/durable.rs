use serde::Deserialize;
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

use super::{
    AssistantTurn, CallSettings, Continuation, Item, LiveState, RestoredUserTurn, Session,
    SessionKind, SessionUsage, SessionValidationError, ToolItemOrigin, Turn, TurnStatus,
    UserTurnIntake, UserTurnStatus, is_user_context_result,
};

/// The input struct for a stored `Session`: mirrors its persisted shape
/// exactly (same field names, order and defaults; `settings`/`accumulation`
/// are runtime-only and never on disk). `Session` itself is not
/// `Deserialize`; the only way to get one from bytes is
/// `Session::try_from(raw)`, which enforces every cross-turn rule in
/// `Session::validate()`.
#[derive(Deserialize)]
pub struct RawSession {
    kind: SessionKind,
    #[serde(default)]
    runtime: Arc<super::SessionRuntime>,
    id: Uuid,
    #[serde(default)]
    active_plan: Option<super::ActivePlan>,
    #[serde(default)]
    todos: imbl::Vector<crate::todo::TodoItem>,
    #[serde(default)]
    usage: SessionUsage,
    turns: imbl::Vector<Arc<Turn>>,
    #[serde(default)]
    continuation: Continuation,
    #[serde(default)]
    mode: Option<Arc<str>>,
    #[serde(default)]
    pending_restorations: imbl::Vector<RestoredUserTurn>,
}

impl TryFrom<RawSession> for Session {
    type Error = SessionValidationError;

    fn try_from(raw: RawSession) -> Result<Self, Self::Error> {
        let RawSession {
            kind,
            runtime,
            id,
            active_plan,
            todos,
            usage,
            turns,
            continuation,
            mode,
            pending_restorations,
        } = raw;
        let session = Session {
            kind,
            runtime,
            id,
            active_plan,
            todos,
            usage,
            turns,
            continuation,
            mode,
            intake: UserTurnIntake::restored(pending_restorations),
            settings: CallSettings::default(),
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
    runtime: &'a Arc<super::SessionRuntime>,
    id: Uuid,
    active_plan: &'a Option<super::ActivePlan>,
    todos: &'a imbl::Vector<crate::todo::TodoItem>,
    usage: &'a SessionUsage,
    turns: &'a imbl::Vector<Arc<Turn>>,
    streaming: Option<(usize, &'a AssistantTurn)>,
    continuation: Continuation,
    mode: &'a Option<Arc<str>>,
}

impl Session {
    /// A test comparison helper, not what the log holds (that is `logged_snapshot`): the Session
    /// with a Streaming assistant turn reduced to its Tool Items (dropped entirely when it has
    /// none). Every other turn is unchanged.
    pub fn durable_snapshot(&self) -> Session {
        self.snapshot_with(|turn| {
            turn.items.retain(|item| matches!(&**item, Item::Tool(_)));
        })
    }

    /// The Session as its log holds it: a Streaming assistant turn keeps its items up to and
    /// including its last Tool Item (a tool call logs every item before it, see `logged_with`)
    /// and is dropped when it has none. `Created` carries this, so a log first opened during
    /// such a turn starts with what the tool calls already counted as logged.
    pub fn logged_snapshot(&self) -> Session {
        self.snapshot_with(|turn| {
            if let Some(last) = turn.last_tool_position() {
                turn.items.truncate(last + 1);
            }
        })
    }

    /// The shape of `durable_snapshot` and `logged_snapshot`: a Streaming turn with a Tool Item has its items trimmed by
    /// `trim`; one without is dropped. Every other turn is unchanged.
    fn snapshot_with(&self, trim: impl FnOnce(&mut AssistantTurn)) -> Session {
        let parts = self.durable_parts();
        let mut turns = parts.turns.clone();
        if let Some((index, streaming)) = parts.streaming {
            if streaming.last_tool_position().is_some() {
                let mut durable = streaming.clone();
                trim(&mut durable);
                turns.set(index, Arc::new(Turn::Assistant(durable)));
            } else {
                turns.remove(index);
            }
        }
        Session {
            kind: parts.kind.clone(),
            runtime: parts.runtime.clone(),
            id: parts.id,
            active_plan: parts.active_plan.clone(),
            todos: parts.todos.clone(),
            usage: parts.usage.clone(),
            turns,
            continuation: parts.continuation,
            mode: parts.mode.clone(),
            intake: self.intake.clone(),
            settings: self.settings.clone(),
            live: LiveState::default(),
        }
    }

    /// The durable fields, the single definition `durable_snapshot` and `logged_snapshot` use. Destructures `Session` exhaustively: a new field does not compile
    /// until it is classified here as durable or not.
    fn durable_parts(&self) -> DurableParts<'_> {
        let Session {
            kind,
            runtime,
            id,
            active_plan,
            todos,
            usage,
            turns,
            continuation,
            mode,
            intake: _,
            settings: _,
            live: _,
        } = self;
        let streaming = turns.iter().enumerate().rev().find_map(|(index, turn)| {
            turn.as_assistant()
                .filter(|assistant| assistant.status() == TurnStatus::Streaming)
                .map(|assistant| (index, assistant))
        });
        DurableParts {
            kind,
            runtime,
            id: *id,
            active_plan,
            todos,
            usage,
            turns,
            streaming,
            continuation: *continuation,
            mode,
        }
    }

    /// Sessions are valid by construction (transitions refuse invalid states;
    /// `TryFrom<RawSession>` validates input), so this is a debug-build
    /// regression tripwire, not a runtime check.
    #[cfg(test)]
    pub(crate) fn debug_assert_valid(&self) {
        debug_assert!(
            self.validate().is_ok(),
            "session violates an invariant: {:?}",
            self.validate().err()
        );
    }

    /// Parses stored JSON the way the session store does: input struct first,
    /// then the validating conversion.
    #[cfg(any(test, feature = "test-support"))]
    pub fn from_json_for_test(json: &str) -> Result<Session, String> {
        let raw = serde_json::from_str::<RawSession>(json).map_err(|error| error.to_string())?;
        Session::try_from(raw).map_err(|error| error.to_string())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn from_value_for_test(value: serde_json::Value) -> Result<Session, String> {
        Self::from_json_for_test(&value.to_string())
    }

    /// Asserts this session survives a serialize -> parse round trip, i.e.
    /// that it satisfies every rule a stored session is parsed against.
    #[cfg(any(test, feature = "test-support"))]
    pub fn assert_round_trips_for_test(&self) {
        let json = serde_json::to_string(self).unwrap();
        Self::from_json_for_test(&json).unwrap();
    }

    /// The cross-turn rules a `Session` must satisfy. Production callers are
    /// `validate_folded` (`SessionDraft::apply` and log replay) and `TryFrom<RawSession>`;
    /// `debug_assert_valid` is test-only.
    pub(super) fn validate(&self) -> Result<(), SessionValidationError> {
        self.runtime.check_provider(&self.kind)?;
        crate::todo::validate_todos(self.todos.iter())
            .map_err(SessionValidationError::InvalidTodos)?;
        let mut pending_user_turns = 0;
        let mut active_assistant_turns = 0;
        let mut tool_call_ids = HashSet::new();
        for turn in &self.turns {
            match &**turn {
                Turn::User(user) => {
                    if user.started_at() > user.ended_at() {
                        return Err(SessionValidationError::InvalidTurnTimestamps);
                    }
                    match user.status() {
                        UserTurnStatus::Pending => pending_user_turns += 1,
                        UserTurnStatus::Materializing
                        | UserTurnStatus::Ready
                        | UserTurnStatus::Recorded
                        | UserTurnStatus::Submitting
                        | UserTurnStatus::Done => {}
                    }
                    let mut call_ids = HashSet::new();
                    for tool in user.tool_items() {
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
                        if !is_user_context_result(tool) && !user.admits_shell_item(tool) {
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
                    if assistant.is_open() {
                        active_assistant_turns += 1;
                    }
                    // "Status is terminal iff ended_at is set" is guaranteed
                    // structurally by `AssistantTurnStatus`.
                    if let Some(ended_at) = assistant.ended_at()
                        && assistant.started_at() > ended_at
                    {
                        return Err(SessionValidationError::InvalidTurnTimestamps);
                    }
                    let mut provider_item_ids = HashSet::new();
                    let mut call_ids = HashSet::new();
                    for item in assistant.items() {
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
                        if tool.lifecycle.is_open() && !assistant.is_open() {
                            return Err(SessionValidationError::InvalidToolLifecycle);
                        }
                    }
                }
                Turn::DelegatedResult(_) | Turn::DelegatedMessage(_) => {}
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
