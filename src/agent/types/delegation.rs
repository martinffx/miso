use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;

use super::{Session, Turn, TurnId};
use crate::agent::shell_permissions::ShellRules;
use crate::config::ModelId;
use crate::identity::Same;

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
/// Only a root Session holds shell Permission Rules: a Delegated Session reads its Delegating
/// Session's rules live instead, so a child that carries rules cannot be constructed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum SessionKind {
    Root {
        #[serde(default, skip_serializing_if = "ShellRules::is_empty")]
        shell: ShellRules,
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
    },
    Delegated(Arc<DelegationMetadata>),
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
    /// A root with no shell rules.
    pub(crate) fn root() -> Self {
        Self::Root {
            shell: ShellRules::default(),
            model: None,
        }
    }
}

impl Default for SessionKind {
    fn default() -> Self {
        Self::root()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelegationMetadata {
    pub delegating_session_id: Uuid,
    pub spawn_tool_call_id: String,
    pub definition: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<AgentColor>,
    pub assignment: DelegatedAssignment,
    pub label: String,
    /// `None` until the run reaches a terminal outcome; written only by
    /// [`DelegationMetadata::settle`], which is forward-only.
    outcome: Option<RunOutcome>,
}

/// The child run had already reached a terminal outcome.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("delegated run is already settled")]
pub(crate) struct AlreadySettled;

/// Why [`Session::settle_delegation`] refused a terminal outcome.
///
/// [`Session::settle_delegation`]: super::Session::settle_delegation
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum SettleError {
    #[error("session is not a delegated child")]
    NotDelegated,
    #[error(transparent)]
    AlreadySettled(#[from] AlreadySettled),
}

impl DelegationMetadata {
    /// Metadata for a freshly assigned child run: not yet settled.
    pub(crate) fn new(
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
            outcome: None,
        }
    }

    /// The terminal outcome, or `None` while the run is still in progress.
    pub fn outcome(&self) -> Option<&RunOutcome> {
        self.outcome.as_ref()
    }

    pub fn is_settled(&self) -> bool {
        self.outcome.is_some()
    }

    /// The single forward-only lifecycle transition: in progress -> settled.
    /// A settled run keeps its first outcome.
    pub(super) fn settle(&mut self, outcome: RunOutcome) -> Result<(), AlreadySettled> {
        if self.outcome.is_some() {
            return Err(AlreadySettled);
        }
        self.outcome = Some(outcome);
        Ok(())
    }

    /// Test fixture: metadata for a run that already reached `outcome`.
    #[cfg(test)]
    pub(crate) fn settled(self, outcome: RunOutcome) -> Self {
        self.with_outcome(Some(outcome))
    }

    /// Test fixture: metadata with `outcome` forced, including back to in
    /// progress (a stale snapshot of the same child).
    #[cfg(test)]
    pub(crate) fn with_outcome(mut self, outcome: Option<RunOutcome>) -> Self {
        self.outcome = outcome;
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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResultAttribution {
    pub child_session_id: Uuid,
    pub definition: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<AgentColor>,
    pub label: String,
    pub outcome: RunOutcome,
    pub delivery: ResultDeliveryState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelegatedResultTurn {
    id: TurnId,
    delivered_at: DateTime<Utc>,
    attribution: ResultAttribution,
}

/// The result was not in the delivery state the transition moves on from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("delegated result is not {expected:?}")]
pub(crate) struct DeliveryRefused {
    expected: ResultDeliveryState,
}

#[cfg(test)]
impl DelegatedResultTurn {
    pub(crate) fn for_test(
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

    /// Test fixture: the delivery state forced, including backwards.
    pub(crate) fn set_delivery_for_test(&mut self, delivery: ResultDeliveryState) {
        self.attribution.delivery = delivery;
    }
}

impl DelegatedResultTurn {
    pub fn attribution(&self) -> &ResultAttribution {
        &self.attribution
    }

    /// A Pending result for a child that reached `outcome`.
    fn imported(child_id: Uuid, delegation: &DelegationMetadata, outcome: &RunOutcome) -> Self {
        Self {
            id: Uuid::new_v4(),
            delivered_at: Utc::now(),
            attribution: ResultAttribution {
                child_session_id: child_id,
                definition: delegation.definition.clone(),
                color: delegation.color,
                label: delegation.label.clone(),
                outcome: outcome.clone(),
                delivery: ResultDeliveryState::Pending,
            },
        }
    }

    fn delivery_is(&self, state: ResultDeliveryState) -> bool {
        self.attribution.delivery == state
    }

    /// Pending, and either the human prompted explicitly or the outcome is not a Cancelled or
    /// Interrupted one (those wait for `explicit_prompt`).
    fn is_selectable(&self, explicit_prompt: bool) -> bool {
        self.delivery_is(ResultDeliveryState::Pending)
            && (explicit_prompt
                || matches!(
                    self.attribution.outcome,
                    RunOutcome::Completed { .. } | RunOutcome::Failed { .. }
                ))
    }

    fn move_delivery(
        &mut self,
        from: ResultDeliveryState,
        to: ResultDeliveryState,
    ) -> Result<(), DeliveryRefused> {
        if !self.delivery_is(from) {
            return Err(DeliveryRefused { expected: from });
        }
        self.attribution.delivery = to;
        Ok(())
    }

    /// Pending -> Submitting.
    fn submit(&mut self) -> Result<(), DeliveryRefused> {
        self.move_delivery(
            ResultDeliveryState::Pending,
            ResultDeliveryState::Submitting,
        )
    }

    /// Submitting -> Accepted.
    fn accept(&mut self) -> Result<(), DeliveryRefused> {
        self.move_delivery(
            ResultDeliveryState::Submitting,
            ResultDeliveryState::Accepted,
        )
    }

    /// Submitting -> Pending.
    fn revert(&mut self) -> Result<(), DeliveryRefused> {
        self.move_delivery(
            ResultDeliveryState::Submitting,
            ResultDeliveryState::Pending,
        )
    }
}

impl Turn {
    fn as_delegated_result(&self) -> Option<&DelegatedResultTurn> {
        match self {
            Turn::DelegatedResult(result) => Some(result),
            Turn::User(_) | Turn::Assistant(_) | Turn::Summary(_) => None,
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

    /// Record the terminal outcome of a delegated child run. Forward-only: a
    /// settled child keeps its first outcome, and a root has none to settle.
    pub(crate) fn settle_delegation(&mut self, outcome: RunOutcome) -> Result<(), SettleError> {
        match &mut self.kind {
            SessionKind::Root { .. } => Err(SettleError::NotDelegated),
            SessionKind::Delegated(metadata) if metadata.is_settled() => Err(AlreadySettled.into()),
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
        if delegation.delegating_session_id != self.id
            || self.turns.iter().any(|turn| {
                turn.as_delegated_result()
                    .is_some_and(|result| result.attribution.child_session_id == child.id)
            })
        {
            return false;
        }
        self.turns.push_back(Arc::new(Turn::DelegatedResult(
            DelegatedResultTurn::imported(child.id, delegation, outcome),
        )));
        true
    }

    pub(in crate::agent) fn has_pending_child_results(&self) -> bool {
        self.has_child_delivery(ResultDeliveryState::Pending)
    }

    pub(in crate::agent) fn has_submitting_child_results(&self) -> bool {
        self.has_child_delivery(ResultDeliveryState::Submitting)
    }

    fn has_child_delivery(&self, state: ResultDeliveryState) -> bool {
        self.turns.iter().any(|turn| {
            turn.as_delegated_result()
                .is_some_and(|result| result.delivery_is(state))
        })
    }

    /// A Pending result (in particular a Cancelled outcome, which waits for
    /// `explicit_prompt`) may sit behind assistant turns that were appended, sent,
    /// and answered while it stayed invisible to the projection. Newly selected
    /// turns are moved to the end, in their relative order, so a result that only
    /// now becomes visible is presented as new rather than spliced into a past
    /// position the model has already replied past.
    pub(in crate::agent) fn select_child_results(&mut self, explicit_prompt: bool) {
        let indices = self.turn_indices_where(|turn| {
            turn.as_delegated_result()
                .is_some_and(|result| result.is_selectable(explicit_prompt))
        });
        let mut selected = Vec::with_capacity(indices.len());
        for index in indices.into_iter().rev() {
            let mut turn = self.turns.remove(index);
            if let Turn::DelegatedResult(result) = Arc::make_mut(&mut turn) {
                // Selectable implies Pending, so this cannot be refused.
                let _ = result.submit();
            }
            selected.push(turn);
        }
        selected.reverse();
        self.turns.extend(selected);
    }

    pub(in crate::agent) fn accept_child_results(&mut self) -> bool {
        self.transition_submitting_child_results(DelegatedResultTurn::accept)
    }

    pub(in crate::agent) fn revert_child_results(&mut self) {
        self.transition_submitting_child_results(DelegatedResultTurn::revert);
    }

    /// Applies `transition` to exactly the Submitting results and reports whether there were
    /// any. Other turns stay the same `Arc`, so a refused or empty transition leaves the
    /// Session `Same`.
    fn transition_submitting_child_results(
        &mut self,
        transition: fn(&mut DelegatedResultTurn) -> Result<(), DeliveryRefused>,
    ) -> bool {
        self.update_turns_where(
            |turn| {
                turn.as_delegated_result()
                    .is_some_and(|result| result.delivery_is(ResultDeliveryState::Submitting))
            },
            |turn| {
                if let Turn::DelegatedResult(result) = turn {
                    let _ = transition(result);
                }
            },
        )
    }
}
