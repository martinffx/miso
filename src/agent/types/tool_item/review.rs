//! Automated review state and transitions for a call awaiting approval.

use serde::{Deserialize, Serialize};

use super::{ToolItem, ToolItemLifecycle, ToolItemUpdateError};
use crate::tool::ApprovalSubject;

pub const MAX_REVIEW_REASON_CHARS: usize = 500;
const DEFAULT_MODEL_REASON: &str = "no reason given";

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ReviewReasonError {
    #[error("review reason is empty")]
    Empty,
    #[error("review reason exceeds {MAX_REVIEW_REASON_CHARS} characters")]
    TooLong,
}

/// A trimmed, non-empty reason (`<= 500` Unicode scalar values) attached to a model escalation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ReviewReason(String);

impl ReviewReason {
    /// Strict constructor used at serde and load boundaries.
    pub fn parse(text: &str) -> Result<Self, ReviewReasonError> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(ReviewReasonError::Empty);
        }
        if trimmed.chars().nth(MAX_REVIEW_REASON_CHARS).is_some() {
            return Err(ReviewReasonError::TooLong);
        }
        Ok(Self(trimmed.to_owned()))
    }

    /// Lenient constructor for model-authored text: collapses whitespace runs to single spaces,
    /// defaults whitespace-only input to `"no reason given"`, and truncates to 500 Unicode scalar
    /// values.
    pub fn from_model_text(text: &str) -> Self {
        let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if collapsed.is_empty() {
            return Self(DEFAULT_MODEL_REASON.to_owned());
        }
        let truncated: String = collapsed.chars().take(MAX_REVIEW_REASON_CHARS).collect();
        Self(truncated.trim_end().to_owned())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ReviewReason {
    type Error = ReviewReasonError;

    fn try_from(text: String) -> Result<Self, ReviewReasonError> {
        Self::parse(&text)
    }
}

impl From<ReviewReason> for String {
    fn from(reason: ReviewReason) -> String {
        reason.0
    }
}

/// Automated review state of a call awaiting approval.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum GateReview {
    #[default]
    Manual,
    Reviewing,
    Escalated(ReviewReason),
}

impl GateReview {
    pub fn is_manual(&self) -> bool {
        matches!(self, Self::Manual)
    }
}

impl ToolItem {
    /// Whether the loop reviews this call once Auto Approval is on: it waits `Manual`, and is not
    /// an Unsandboxed Request, which the Decision Model never rules on.
    pub fn awaits_review(&self) -> bool {
        self.review().is_some_and(GateReview::is_manual)
            && !self
                .approval()
                .is_some_and(|approval| match &approval.subject {
                    ApprovalSubject::Shell(shell) => shell.user_only(),
                    ApprovalSubject::Mcp(_) | ApprovalSubject::Other => false,
                })
    }
}

impl ToolItemLifecycle {
    /// The review state of a call awaiting approval, if any.
    pub(in crate::agent::types) fn review(&self) -> Option<&GateReview> {
        match self {
            Self::AwaitingApproval { review, .. } => Some(review),
            Self::Pending(_) | Self::Approved(_) | Self::Running(_) | Self::Settled(_) => None,
        }
    }

    #[cfg(test)]
    pub(in crate::agent::types) fn is_reviewing(&self) -> bool {
        matches!(self.review(), Some(GateReview::Reviewing))
    }

    /// Moves a waiting call from `Manual` to `Reviewing`, refusing any other state.
    pub(in crate::agent::types) fn begin_review(&self) -> Result<Self, ToolItemUpdateError> {
        match self {
            Self::AwaitingApproval {
                gate,
                review: GateReview::Manual,
            } => Ok(Self::AwaitingApproval {
                gate: gate.clone(),
                review: GateReview::Reviewing,
            }),
            _ => Err(ToolItemUpdateError::InvalidToolStatus),
        }
    }

    /// Moves a `Reviewing` call to `Escalated(reason)`, refusing any other state.
    pub(in crate::agent::types) fn escalate_review(
        &self,
        reason: ReviewReason,
    ) -> Result<Self, ToolItemUpdateError> {
        match self {
            Self::AwaitingApproval {
                gate,
                review: GateReview::Reviewing,
            } => Ok(Self::AwaitingApproval {
                gate: gate.clone(),
                review: GateReview::Escalated(reason),
            }),
            _ => Err(ToolItemUpdateError::InvalidToolStatus),
        }
    }
}
