use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;

use super::{
    AssistantTurn, CallSettings, Effort, InterruptCause, Session, SessionUsage, Turn, TurnId,
    UserTurnStatus,
};
use crate::config::ModelId;
use crate::identity::Same;
use crate::mcp_permissions::McpRules;
use crate::shell_permissions::ShellRules;

/// The assignment is authored by the delegating assistant, never by the human.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AssignmentProvenance {
    DelegatingAssistant,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelegatedAssignment {
    pub provenance: AssignmentProvenance,
    pub text: String,
}

/// Configured agent identity color; resolved against the active UI theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentColor {
    Red,
    Blue,
    Green,
    Yellow,
    Purple,
    Orange,
    Pink,
    Cyan,
}

/// Whether a `Session` is a root (interactive, user-facing) session or a
/// delegated child spawned to carry out an assignment on a root's behalf.
/// Parsed once at the type boundary instead of re-derived from
/// `Option<DelegationMetadata>` at every call site, so treating a root as a
/// child (or vice versa) is a compile error rather than a runtime `.expect()`
/// panic or a `.is_some()` check that can drift out of sync with reality.
/// Serialized externally tagged (`{"Root":{..}}` or `{"Delegated":{..}}`) as a
/// required field, so a child can never load as a root by omission.
///
/// Only a root Session holds shell Permission Rules and MCP Rules: a Delegated Session reads its
/// Delegating Session's rules live instead, so a child that carries rules cannot be constructed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionKind {
    Root {
        #[serde(default, skip_serializing_if = "ShellRules::is_empty")]
        shell: ShellRules,
        /// MCP Rules: the MCP tools the Session allows without asking. Only a root carries them.
        /// Boxed so the durable Session Kind fits the `SessionEvent` size class.
        #[serde(default, skip_serializing_if = "McpRules::is_empty")]
        mcp: Box<McpRules>,
        /// The Model ID the Session was last persisted with; `None` for a record saved before
        /// Model IDs were stored. Only a root carries one: a child's comes from its definition.
        /// One this build cannot read (a provider added by a newer Miso) loads as `None`, so a
        /// downgrade does not make the whole record, and `--continue` with it, unreadable.
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "stored_model_or_none"
        )]
        model: Option<ModelId>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        auto_approval: bool,
        /// Yolo Mode: the Session runs shell commands and MCP calls without asking. Only a root
        /// carries it: a Delegated Session follows its Delegating Session's.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        yolo: bool,
    },
    Delegated(Arc<DelegationMetadata>),
}

/// Roots are the same when their rules (shell and MCP), stored Model ID, auto-approval and Yolo
/// Mode are equal; a Delegated Session when it shares its metadata.
impl Same for SessionKind {
    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (
                SessionKind::Root {
                    shell,
                    mcp,
                    model,
                    auto_approval,
                    yolo,
                },
                SessionKind::Root {
                    shell: other_shell,
                    mcp: other_mcp,
                    model: other_model,
                    auto_approval: other_auto_approval,
                    yolo: other_yolo,
                },
            ) => {
                // A rule set has no pointer identity (it is a small imbl vector) and is bounded at
                // MAX_SESSION_PERMISSION_RULES, so comparing by value is cheap enough. A Model ID
                // is a provider and a short string.
                shell == other_shell
                    && *mcp == *other_mcp
                    && model == other_model
                    && auto_approval == other_auto_approval
                    && yolo == other_yolo
            }
            (SessionKind::Delegated(metadata), SessionKind::Delegated(other_metadata)) => {
                metadata.same(other_metadata)
            }
            (SessionKind::Root { .. }, SessionKind::Delegated(_))
            | (SessionKind::Delegated(_), SessionKind::Root { .. }) => false,
        }
    }
}

fn stored_model_or_none<'de, D>(deserializer: D) -> Result<Option<ModelId>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let Some(raw) = Option::<String>::deserialize(deserializer)? else {
        return Ok(None);
    };
    Ok(raw
        .parse()
        .inspect_err(|error| tracing::warn!(%raw, %error, "ignoring an unreadable stored Model ID"))
        .ok())
}

impl SessionKind {
    /// A root with no shell rules, no stored Model ID, and auto-approval and yolo off.
    pub(crate) fn root() -> Self {
        Self::Root {
            shell: ShellRules::default(),
            mcp: Box::default(),
            model: None,
            auto_approval: false,
            yolo: false,
        }
    }
}

impl Default for SessionKind {
    fn default() -> Self {
        Self::root()
    }
}

/// How an Assignment began. Numbers count from 0. A log saved before Subagents lasted has no
/// number, starting usage or starting Assistant Turn count: that is Assignment 0 from zero usage
/// and no turns. Each is written only when it is not that default, so such a log reads and
/// writes unchanged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssignmentStart {
    #[serde(
        default,
        rename = "assignment_number",
        skip_serializing_if = "is_first_assignment"
    )]
    pub number: u32,
    /// The Session's usage then: importing the Assignment's result absorbs only the usage since.
    #[serde(
        default,
        rename = "usage_at_start",
        skip_serializing_if = "SessionUsage::is_empty"
    )]
    pub usage: SessionUsage,
    /// How many Assistant Turns the Session held then: the Assignment's own answer is the last
    /// one after them.
    #[serde(
        default,
        rename = "assistant_turns_at_start",
        skip_serializing_if = "is_first_assignment_turns"
    )]
    pub assistant_turns: usize,
}

fn is_first_assignment(number: &u32) -> bool {
    *number == 0
}

fn is_first_assignment_turns(count: &usize) -> bool {
    *count == 0
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelegationMetadata {
    pub delegating_session_id: Uuid,
    pub spawn_tool_call_id: String,
    pub definition: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<AgentColor>,
    /// The prompt of the first Assignment.
    pub assignment: DelegatedAssignment,
    pub label: String,
    /// The current Assignment's outcome: open while absent. Written only by
    /// [`DelegationMetadata::settle`] and [`DelegationMetadata::open_next`], each forward-only,
    /// so an open Assignment with an outcome cannot be built.
    outcome: Option<Box<RunOutcome>>,
    /// The Model ID the Subagent launched with. `None` in a log saved before it was kept, which
    /// means the Delegating Session's current one.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "stored_model_or_none"
    )]
    pub model: Option<ModelId>,
    /// The reasoning effort the Subagent launched with; `None` as `model` is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<Effort>,
    /// How the current Assignment began. Boxed, as the outcome is: every Live Change that
    /// announces a Subagent carries the metadata.
    #[serde(flatten)]
    start: Box<AssignmentStart>,
}

/// The Subagent's current Assignment had already reached a terminal outcome.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("delegated run is already settled")]
pub struct AlreadySettled;

/// Why [`Session::settle_delegation`] refused a terminal outcome.
///
/// [`Session::settle_delegation`]: super::Session::settle_delegation
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SettleError {
    #[error("session is not a delegated child")]
    NotDelegated,
    #[error(transparent)]
    AlreadySettled(#[from] AlreadySettled),
}

/// Why [`Session::open_assignment`] refused to open the next Assignment.
///
/// [`Session::open_assignment`]: super::Session::open_assignment
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OpenError {
    #[error("session is not a delegated child")]
    NotDelegated,
    #[error("the Subagent already has an Assignment open")]
    AlreadyOpen,
}

impl DelegationMetadata {
    /// Metadata for a freshly assigned child run: Assignment 0, open, from zero usage.
    pub fn new(
        delegating_session_id: Uuid,
        spawn_tool_call_id: String,
        definition: String,
        color: Option<AgentColor>,
        assignment: DelegatedAssignment,
        label: String,
    ) -> Self {
        Self {
            delegating_session_id,
            spawn_tool_call_id,
            definition,
            color,
            assignment,
            label,
            model: None,
            reasoning_effort: None,
            outcome: None,
            start: Box::new(AssignmentStart {
                number: 0,
                usage: SessionUsage::default(),
                assistant_turns: 0,
            }),
        }
    }

    /// Keeps the settings the Subagent launched with, so a restarted one has them.
    pub fn with_call_settings(mut self, settings: &CallSettings) -> Self {
        self.model = Some(settings.model.clone());
        self.reasoning_effort = settings.reasoning_effort;
        self
    }

    /// How the current Assignment began.
    pub fn start(&self) -> &AssignmentStart {
        &self.start
    }

    /// The number of the current Assignment, from 0.
    pub fn assignment_number(&self) -> u32 {
        self.start.number
    }

    /// The current Assignment's outcome, or `None` while it is open.
    pub fn outcome(&self) -> Option<&RunOutcome> {
        self.outcome.as_deref()
    }

    /// How many Assistant Turns the Session held when the current Assignment began.
    pub fn assistant_turns_at_start(&self) -> usize {
        self.start.assistant_turns
    }

    pub fn is_settled(&self) -> bool {
        self.outcome.is_some()
    }

    /// Open -> settled, once per Assignment: a settled one keeps its first outcome.
    pub(super) fn settle(&mut self, outcome: RunOutcome) -> Result<(), AlreadySettled> {
        if self.is_settled() {
            return Err(AlreadySettled);
        }
        self.outcome = Some(Box::new(outcome));
        Ok(())
    }

    /// Settled -> the next Assignment, open, counting usage from `usage` (the Session's own
    /// totals now) and answers after the `assistant_turns` it holds now. An open Assignment is
    /// refused.
    pub(super) fn open_next(
        &mut self,
        usage: SessionUsage,
        assistant_turns: usize,
    ) -> Result<(), OpenError> {
        if !self.is_settled() {
            return Err(OpenError::AlreadyOpen);
        }
        self.outcome = None;
        *self.start = AssignmentStart {
            number: self.start.number.saturating_add(1),
            usage,
            assistant_turns,
        };
        Ok(())
    }

    /// Test fixture: metadata for a run that already reached `outcome`.
    #[cfg(any(test, feature = "test-support"))]
    pub fn settled(self, outcome: RunOutcome) -> Self {
        self.with_outcome(Some(outcome))
    }

    /// Test fixture: metadata with `outcome` forced, including back to in
    /// progress (a stale snapshot of the same child).
    #[cfg(any(test, feature = "test-support"))]
    pub fn with_outcome(mut self, outcome: Option<RunOutcome>) -> Self {
        self.outcome = outcome.map(Box::new);
        self
    }
}

/// Execution outcome, independent of whether the assignment was solved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunOutcome {
    Completed {
        response: String,
    },
    Failed {
        error: String,
        incomplete_response: String,
    },
    Cancelled {
        incomplete_response: String,
    },
    Interrupted {
        incomplete_response: String,
    },
}

impl RunOutcome {
    /// Whether a Delegated Result with this outcome wakes an idle Delegating Session. A
    /// cancelled one goes with the next call that starts: its work was ended on purpose, by the
    /// user, the model's `stop` or a close of the root.
    pub fn delivers_without_prompt(&self) -> bool {
        !matches!(self, Self::Cancelled { .. })
    }

    pub fn response(&self) -> &str {
        match self {
            Self::Completed { response } => response,
            Self::Failed {
                incomplete_response,
                ..
            }
            | Self::Cancelled {
                incomplete_response,
            }
            | Self::Interrupted {
                incomplete_response,
            } => incomplete_response,
        }
    }

    #[cfg(test)]
    pub fn is_incomplete(&self) -> bool {
        !matches!(self, Self::Completed { .. })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ResultDeliveryState {
    #[default]
    Pending,
    Submitting,
    Accepted,
    /// An external prompt may have arrived. Keep the result for inspection and
    /// exclude it from automatic delivery, even after another restart.
    Interrupted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResultAttribution {
    pub child_session_id: Uuid,
    pub definition: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<AgentColor>,
    pub label: String,
    /// Which of the Subagent's Assignments this result ends. A result saved before Subagents
    /// lasted is Assignment 0.
    #[serde(default, skip_serializing_if = "is_first_assignment")]
    pub assignment_number: u32,
    pub outcome: RunOutcome,
    pub delivery: ResultDeliveryState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelegatedResultTurn {
    pub(super) id: TurnId,
    pub(super) delivered_at: DateTime<Utc>,
    pub(super) attribution: ResultAttribution,
}

#[cfg(any(test, feature = "test-support"))]
impl DelegatedResultTurn {
    pub fn for_test(
        id: TurnId,
        delivered_at: DateTime<Utc>,
        attribution: ResultAttribution,
    ) -> Self {
        Self {
            id,
            delivered_at,
            attribution,
        }
    }

    #[cfg(test)]
    /// Test fixture: the delivery state forced, including backwards.
    pub(crate) fn set_delivery_for_test(&mut self, delivery: ResultDeliveryState) {
        self.attribution.delivery = delivery;
    }
}

impl DelegatedResultTurn {
    pub fn delivered_at(&self) -> DateTime<Utc> {
        self.delivered_at
    }

    pub fn attribution(&self) -> &ResultAttribution {
        &self.attribution
    }

    fn delivery_is(&self, state: ResultDeliveryState) -> bool {
        self.attribution.delivery == state
    }
}

impl Turn {
    pub(super) fn as_delegated_result(&self) -> Option<&DelegatedResultTurn> {
        match self {
            Turn::DelegatedResult(result) => Some(result),
            Turn::User(_) | Turn::Assistant(_) | Turn::DelegatedMessage(_) | Turn::Summary(_) => {
                None
            }
        }
    }
}

impl Session {
    pub fn delegation(&self) -> Option<&DelegationMetadata> {
        match &self.kind {
            SessionKind::Root { .. } => None,
            SessionKind::Delegated(metadata) => Some(metadata),
        }
    }

    /// A delegated child's first Assignment, which no turn has begun. A later Assignment opens
    /// with its message; one that opens on a stopped Assignment's empty Session is not fresh.
    pub fn has_fresh_child_assignment(&self) -> bool {
        self.delegation()
            .is_some_and(|metadata| !metadata.is_settled() && metadata.assignment_number() == 0)
            && self.turns.is_empty()
    }

    pub fn has_pending_child_results(&self) -> bool {
        self.has_child_delivery(ResultDeliveryState::Pending)
    }

    pub fn has_submitting_child_results(&self) -> bool {
        self.has_child_delivery(ResultDeliveryState::Submitting)
    }

    /// Whether a Delegated Result ended the latest Assistant Turn and the call that carries it has
    /// not answered yet.
    pub fn is_result_steering(&self) -> bool {
        let mut in_flight = false;
        for turn in self.turns.iter().rev() {
            if let Some(assistant) = turn.as_assistant() {
                return in_flight && assistant.interrupt_cause() == Some(InterruptCause::Steering);
            }
            in_flight |= turn
                .as_delegated_result()
                .is_some_and(|result| result.delivery_is(ResultDeliveryState::Submitting));
        }
        false
    }

    /// The last turn a Provider call took, or the last reply: an Assistant Turn that starts next
    /// goes after it, ahead of what is still queued.
    pub fn last_taken_turn(&self) -> Option<TurnId> {
        let after_taken = self.taken_turns_end();
        after_taken.checked_sub(1).map(|last| self.turns[last].id())
    }

    /// How many turns there are up to and including the last one a call took.
    fn taken_turns_end(&self) -> usize {
        // A call takes turns past a held Approved Plan, so the search starts after the last turn
        // one took, not only after the last reply.
        self.turns
            .iter()
            .rposition(|turn| match &**turn {
                Turn::Assistant(_) => true,
                Turn::User(user) => matches!(
                    user.status(),
                    UserTurnStatus::Submitting | UserTurnStatus::Done
                ),
                Turn::DelegatedResult(result) => !result.delivery_is(ResultDeliveryState::Pending),
                Turn::DelegatedMessage(_) | Turn::Summary(_) => false,
            })
            .map_or(0, |last| last + 1)
    }

    /// Where the turns behind the latest Assistant Turn that no call has taken start, else the
    /// end: a Pending result, or a User Turn not yet being sent.
    pub(super) fn unseen_turns_start(&self) -> usize {
        let after_taken = self.taken_turns_end();
        self.turns
            .iter()
            .skip(after_taken)
            .position(|turn| match &**turn {
                Turn::DelegatedResult(result) => result.delivery_is(ResultDeliveryState::Pending),
                Turn::User(user) => match user.status() {
                    UserTurnStatus::Pending
                    | UserTurnStatus::Materializing
                    | UserTurnStatus::Ready
                    | UserTurnStatus::Recorded => true,
                    UserTurnStatus::Submitting | UserTurnStatus::Done => false,
                },
                Turn::Assistant(_) | Turn::DelegatedMessage(_) | Turn::Summary(_) => false,
            })
            .map_or(self.turns.len(), |found| after_taken + found)
    }

    /// How many Assistant Turns the Session holds. They are never removed or reordered, so a count
    /// taken when an Assignment opens still marks where its own answers begin.
    pub(crate) fn assistant_turn_count(&self) -> usize {
        self.turns
            .iter()
            .filter(|turn| turn.as_assistant().is_some())
            .count()
    }

    /// The last Assistant Turn since the current Assignment began: what that Assignment has
    /// answered so far, never an earlier Assignment's answer. A root has one run: all its turns.
    pub fn assignment_last_assistant_turn(&self) -> Option<&AssistantTurn> {
        let start = self
            .delegation()
            .map_or(0, DelegationMetadata::assistant_turns_at_start);
        self.turns
            .iter()
            .filter_map(|turn| turn.as_assistant())
            .skip(start)
            .last()
    }

    fn has_child_delivery(&self, state: ResultDeliveryState) -> bool {
        self.turns.iter().any(|turn| {
            turn.as_delegated_result()
                .is_some_and(|result| result.delivery_is(state))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_assistant_turns_an_assignment_began_after_are_stored_only_when_there_are_some() {
        let mut metadata = DelegationMetadata::new(
            Uuid::new_v4(),
            "spawn-1".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "Inspect".into(),
            },
            "Inspection".into(),
        );
        let stored = serde_json::to_value(&metadata).unwrap();
        assert!(stored.get("assistant_turns_at_start").is_none());
        metadata
            .settle(RunOutcome::Completed {
                response: "x".into(),
            })
            .unwrap();
        metadata.open_next(SessionUsage::default(), 3).unwrap();

        let stored = serde_json::to_value(&metadata).unwrap();

        assert_eq!(stored["assistant_turns_at_start"], 3);
        let read: DelegationMetadata = serde_json::from_value(stored).unwrap();
        assert_eq!(read.assistant_turns_at_start(), 3);
        assert_eq!(read, metadata);
    }

    #[test]
    fn root_kind_auto_approval_serde_defaults_and_round_trips() {
        let legacy: SessionKind =
            serde_json::from_value(serde_json::json!({ "Root": {} })).unwrap();
        assert_eq!(legacy, SessionKind::root());
        assert_eq!(
            serde_json::to_value(SessionKind::root()).unwrap(),
            serde_json::json!({ "Root": {} })
        );

        let enabled = SessionKind::Root {
            shell: ShellRules::default(),
            mcp: Box::default(),
            model: None,
            auto_approval: true,
            yolo: false,
        };
        let encoded = serde_json::to_value(&enabled).unwrap();
        assert_eq!(
            encoded,
            serde_json::json!({ "Root": { "auto_approval": true } })
        );
        assert_eq!(
            serde_json::from_value::<SessionKind>(encoded).unwrap(),
            enabled
        );
        assert!(!SessionKind::root().same(&enabled));
        assert!(enabled.same(&enabled.clone()));
    }

    fn delegation_json(extra: serde_json::Value) -> serde_json::Value {
        let mut value = serde_json::json!({
            "delegating_session_id": Uuid::nil(),
            "spawn_tool_call_id": "spawn-1",
            "definition": "general",
            "assignment": { "provenance": "DelegatingAssistant", "text": "look" },
            "label": "label",
            "outcome": null,
        });
        value
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        value
    }

    #[test]
    fn a_delegation_saved_without_settings_reads_as_none_and_writes_back_unchanged() {
        let saved = delegation_json(serde_json::json!({}));

        let read: DelegationMetadata = serde_json::from_value(saved.clone()).unwrap();

        assert_eq!(read.model, None);
        assert_eq!(read.reasoning_effort, None);
        assert_eq!(serde_json::to_value(&read).unwrap(), saved);
    }

    #[test]
    fn a_delegations_model_and_reasoning_effort_round_trip() {
        let saved = delegation_json(
            serde_json::json!({ "model": "openai/gpt-5.5", "reasoning_effort": "high" }),
        );

        let read: DelegationMetadata = serde_json::from_value(saved.clone()).unwrap();

        assert_eq!(read.model, Some("openai/gpt-5.5".parse().unwrap()));
        assert_eq!(read.reasoning_effort, Some(Effort::High));
        assert_eq!(serde_json::to_value(&read).unwrap(), saved);
    }

    #[test]
    fn a_model_with_an_unknown_provider_still_reads() {
        let saved = delegation_json(serde_json::json!({ "model": "no-such-provider/model" }));

        let read: DelegationMetadata = serde_json::from_value(saved).unwrap();

        assert_eq!(read.model, Some("no-such-provider/model".parse().unwrap()));
    }
}
