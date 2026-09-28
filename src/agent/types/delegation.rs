use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::TurnId;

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
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum SessionKind {
    #[default]
    Root,
    Delegated(Box<DelegationMetadata>),
}

impl SessionKind {
    pub(crate) fn is_root(&self) -> bool {
        matches!(self, SessionKind::Root)
    }
}

/// Mirrors `Option<Box<DelegationMetadata>>` on the wire: a root session
/// serializes with no `"delegation"` key at all, and a delegated session
/// serializes `"delegation": { ...DelegationMetadata fields... }`, exactly as
/// before this type existed.
impl Serialize for SessionKind {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        match self {
            SessionKind::Root => serializer.serialize_none(),
            SessionKind::Delegated(metadata) => serializer.serialize_some(metadata),
        }
    }
}

impl<'de> Deserialize<'de> for SessionKind {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let metadata = Option::<Box<DelegationMetadata>>::deserialize(deserializer)?;
        Ok(match metadata {
            Some(metadata) => SessionKind::Delegated(metadata),
            None => SessionKind::Root,
        })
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
    /// None means the run has not reached a terminal outcome.
    pub outcome: Option<RunOutcome>,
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
    pub(crate) id: TurnId,
    pub(crate) delivered_at: DateTime<Utc>,
    pub(crate) attribution: ResultAttribution,
}

impl DelegatedResultTurn {
    pub fn attribution(&self) -> &ResultAttribution {
        &self.attribution
    }
}
