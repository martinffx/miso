use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;

use super::{Session, Turn, TurnId};
use crate::agent::mcp_permissions::McpRules;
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
/// Only a root Session holds shell Permission Rules and MCP Rules: a Delegated Session reads its
/// Delegating Session's rules live instead, so a child that carries rules cannot be constructed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum SessionKind {
    Root {
        #[serde(default, skip_serializing_if = "ShellRules::is_empty")]
        shell: ShellRules,
        /// MCP Rules: the MCP tools the Session allows without asking. Only a root carries them.
        #[serde(default, skip_serializing_if = "McpRules::is_empty")]
        mcp: McpRules,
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
                    && mcp == other_mcp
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
            mcp: McpRules::default(),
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
    pub(super) id: TurnId,
    pub(super) delivered_at: DateTime<Utc>,
    pub(super) attribution: ResultAttribution,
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

    fn delivery_is(&self, state: ResultDeliveryState) -> bool {
        self.attribution.delivery == state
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
}

#[cfg(test)]
mod tests {
    use super::*;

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
            mcp: McpRules::default(),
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
}
