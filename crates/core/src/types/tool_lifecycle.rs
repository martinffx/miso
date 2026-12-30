//! A tool item's lifecycle by kind of call. An executable call runs through the scheduler
//! (`ToolItemLifecycle`); a question never runs: it waits in the session as `Asked` until the
//! user's answer settles it, so the two kinds share a call header but not their states.

use serde::{Deserialize, Serialize};

use super::ApprovalNote;
use super::tool_item::{
    Approver, GateReview, ReviewReason, ToolItemLifecycle, ToolItemStatus, ToolItemUpdateError,
};

/// The states of a question call. The request lives in the item's `input`, which the call
/// already carries, so it is not stored twice. `Answered` and `Withdrawn` hold the result the
/// model reads (a decline is an `Answered` result, as `QuestionResult` already encodes it).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum QuestionLifecycle {
    Asked,
    PlanReview(super::PlanReview),
    Answered(crate::tool::ToolResult),
    Withdrawn(crate::tool::ToolResult),
}

impl QuestionLifecycle {
    fn status(&self) -> ToolItemStatus {
        match self {
            // A waiting question is in progress as far as the rest of the system can tell.
            Self::Asked | Self::PlanReview(_) => ToolItemStatus::Running,
            Self::Answered(_) => ToolItemStatus::Completed,
            Self::Withdrawn(result) => ToolItemLifecycle::settled_status(result),
        }
    }

    /// An answer is a completed result and a withdrawal a cancelled or interrupted one; derived
    /// deserialization cannot express the pairing, so `Session::validate` checks it.
    fn result_agrees(&self) -> bool {
        use crate::tool::ToolStatus;
        match self {
            Self::Asked | Self::PlanReview(_) => true,
            Self::Answered(result) => result.status() == ToolStatus::Completed,
            Self::Withdrawn(result) => {
                matches!(
                    result.status(),
                    ToolStatus::Cancelled | ToolStatus::Interrupted
                )
            }
        }
    }

    fn result(&self) -> Option<&crate::tool::ToolResult> {
        match self {
            Self::Asked | Self::PlanReview(_) => None,
            Self::Answered(result) | Self::Withdrawn(result) => Some(result),
        }
    }

    /// Settles a waiting question: a completed result is its answer, a cancelled or interrupted
    /// one withdraws it. Any other result is not something a question can end with.
    fn settled(&self, result: crate::tool::ToolResult) -> Result<Self, String> {
        use crate::tool::ToolStatus;
        match (self, result.status()) {
            (Self::Asked | Self::PlanReview(_), ToolStatus::Completed) => {
                Ok(Self::Answered(result))
            }
            (
                Self::Asked | Self::PlanReview(_),
                ToolStatus::Cancelled | ToolStatus::Interrupted,
            ) => Ok(Self::Withdrawn(result)),
            _ => Err("a question can only be answered or withdrawn while it is asked".into()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolLifecycle {
    Exec(ToolItemLifecycle),
    Question(QuestionLifecycle),
}

impl From<ToolItemLifecycle> for ToolLifecycle {
    fn from(lifecycle: ToolItemLifecycle) -> Self {
        Self::Exec(lifecycle)
    }
}

impl ToolLifecycle {
    pub(super) fn pending() -> Self {
        ToolItemLifecycle::pending().into()
    }

    #[cfg(test)]
    pub(super) fn running_without_gate() -> Self {
        ToolItemLifecycle::running_without_gate().into()
    }

    pub fn completed_snapshot(output: crate::tool::ToolOutput) -> Self {
        ToolItemLifecycle::completed_snapshot(output).into()
    }

    pub(super) fn is_question(&self) -> bool {
        matches!(self, Self::Question(_))
    }

    pub(super) fn is_asked(&self) -> bool {
        matches!(
            self,
            Self::Question(QuestionLifecycle::Asked | QuestionLifecycle::PlanReview(_))
        )
    }

    pub(super) fn plan_review(&self) -> Option<&super::PlanReview> {
        if let Self::Question(QuestionLifecycle::PlanReview(review)) = self {
            Some(review)
        } else {
            None
        }
    }

    pub(super) fn status(&self) -> ToolItemStatus {
        match self {
            Self::Exec(lifecycle) => lifecycle.status(),
            Self::Question(lifecycle) => lifecycle.status(),
        }
    }

    pub(super) fn result(&self) -> Option<&crate::tool::ToolResult> {
        match self {
            Self::Exec(lifecycle) => lifecycle.result(),
            Self::Question(lifecycle) => lifecycle.result(),
        }
    }

    pub(super) fn canonical_arguments(&self) -> Option<&serde_json::Value> {
        match self {
            Self::Exec(lifecycle) => lifecycle.canonical_arguments(),
            Self::Question(_) => None,
        }
    }

    pub(super) fn approval(&self) -> Option<&crate::tool::ApprovalRequest> {
        match self {
            Self::Exec(lifecycle) => lifecycle.approval(),
            Self::Question(_) => None,
        }
    }

    pub(super) fn approver(&self) -> Option<&Approver> {
        match self {
            Self::Exec(lifecycle) => lifecycle.approver(),
            Self::Question(_) => None,
        }
    }

    pub(super) fn approval_note(&self) -> Option<&ApprovalNote> {
        match self {
            Self::Exec(lifecycle) => lifecycle.approval_note(),
            Self::Question(_) => None,
        }
    }

    pub(super) fn review(&self) -> Option<&GateReview> {
        match self {
            Self::Exec(lifecycle) => lifecycle.review(),
            Self::Question(_) => None,
        }
    }

    /// Whether the result agrees with the lifecycle that produced it.
    pub(super) fn result_agrees(&self) -> bool {
        match self {
            Self::Exec(lifecycle) => !lifecycle.result_disagrees_with_clearance(),
            Self::Question(lifecycle) => lifecycle.result_agrees(),
        }
    }

    pub(super) fn is_open(&self) -> bool {
        match self {
            Self::Exec(lifecycle) => lifecycle.is_open(),
            Self::Question(_) => self.is_asked(),
        }
    }

    pub fn settled(&self, result: crate::tool::ToolResult) -> Result<Self, String> {
        match self {
            Self::Exec(lifecycle) => lifecycle.settled(result).map(Self::Exec),
            // The plan tool can fail while rereading a draft after a build decision.
            Self::Question(QuestionLifecycle::PlanReview(_))
                if result.status() == crate::tool::ToolStatus::Failed =>
            {
                ToolItemLifecycle::pending().settled(result).map(Self::Exec)
            }
            Self::Question(lifecycle) => lifecycle.settled(result).map(Self::Question),
        }
    }

    fn exec(&self) -> Result<&ToolItemLifecycle, ToolItemUpdateError> {
        match self {
            Self::Exec(lifecycle) => Ok(lifecycle),
            Self::Question(QuestionLifecycle::Asked | QuestionLifecycle::PlanReview(_)) => {
                Err(ToolItemUpdateError::RunningToolItem)
            }
            Self::Question(_) => Err(ToolItemUpdateError::TerminalToolItem),
        }
    }

    pub(super) fn prepared(
        &self,
        request: crate::tool::GateRequest,
    ) -> Result<Self, ToolItemUpdateError> {
        self.exec()?.prepared(request).map(Self::Exec)
    }

    pub(super) fn approved(&self, by: Approver) -> Result<Self, ToolItemUpdateError> {
        self.exec()?.approved(by).map(Self::Exec)
    }

    pub(super) fn begin_review(&self) -> Result<Self, ToolItemUpdateError> {
        self.exec()?.begin_review().map(Self::Exec)
    }

    pub(super) fn escalate_review(
        &self,
        reason: ReviewReason,
    ) -> Result<Self, ToolItemUpdateError> {
        self.exec()?.escalate_review(reason).map(Self::Exec)
    }

    pub(super) fn started(&self) -> Result<Self, ToolItemUpdateError> {
        self.exec()?.started().map(Self::Exec)
    }

    /// An open call goes back to Pending, unprepared, with any approval dropped, so that one a
    /// stop of Miso cut off passes the Execution Gate again.
    pub(super) fn reopened(&self) -> Result<Self, ToolItemUpdateError> {
        if self.exec()?.is_open() {
            Ok(Self::pending())
        } else {
            Err(ToolItemUpdateError::TerminalToolItem)
        }
    }

    pub(super) fn is_unprepared(&self) -> bool {
        matches!(self, Self::Exec(lifecycle) if lifecycle.is_unprepared())
    }

    /// An unprepared call becomes a waiting question. Only a call that has not been prepared,
    /// started or settled can be asked.
    pub(super) fn asked(&self) -> Result<Self, ToolItemUpdateError> {
        match self {
            Self::Exec(lifecycle) if lifecycle.is_unprepared() => {
                Ok(Self::Question(QuestionLifecycle::Asked))
            }
            _ => Err(ToolItemUpdateError::InvalidToolStatus),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::{ToolError, ToolOutput, ToolResult};

    fn answered() -> ToolResult {
        ToolResult::Completed {
            output: ToolOutput::from("answer"),
        }
    }

    #[test]
    fn an_asked_question_is_open_and_in_progress_until_settled() {
        let asked = ToolLifecycle::pending().asked().unwrap();
        assert!(asked.is_asked());
        assert!(asked.is_open());
        assert_eq!(asked.status(), ToolItemStatus::Running);
        assert_eq!(asked.result(), None);
        assert_eq!(asked.canonical_arguments(), None);
    }

    #[test]
    fn an_answer_settles_a_question_and_an_interrupt_withdraws_it() {
        let asked = ToolLifecycle::pending().asked().unwrap();

        let answered = asked.settled(answered()).unwrap();
        assert_eq!(answered.status(), ToolItemStatus::Completed);
        assert!(!answered.is_open());

        let interrupted = ToolResult::from_execution(Err(ToolError::cancelled()), true);
        let withdrawn = asked.settled(interrupted).unwrap();
        assert_eq!(withdrawn.status(), ToolItemStatus::Interrupted);
        assert!(!withdrawn.is_open());
    }

    #[test]
    fn a_question_cannot_fail_deny_or_settle_twice() {
        let asked = ToolLifecycle::pending().asked().unwrap();
        let failed = ToolResult::from_execution(Err(ToolError::failure("x", "y")), true);
        assert!(asked.settled(failed).is_err());
        assert!(
            asked
                .settled(ToolResult::Denied {
                    message: "no".into()
                })
                .is_err()
        );
        let done = asked.settled(answered()).unwrap();
        assert!(done.settled(answered()).is_err());
    }

    #[test]
    fn only_an_unprepared_call_can_be_asked() {
        assert!(ToolLifecycle::running_without_gate().asked().is_err());
        let asked = ToolLifecycle::pending().asked().unwrap();
        assert!(asked.asked().is_err());
        assert_eq!(asked.started(), Err(ToolItemUpdateError::RunningToolItem));
    }

    #[test]
    fn every_question_state_round_trips_through_serde() {
        let interrupted = ToolResult::from_execution(Err(ToolError::cancelled()), true);
        for lifecycle in [
            ToolLifecycle::Question(QuestionLifecycle::Asked),
            ToolLifecycle::Question(QuestionLifecycle::Answered(answered())),
            ToolLifecycle::Question(QuestionLifecycle::Withdrawn(interrupted)),
            ToolLifecycle::pending(),
        ] {
            let encoded = serde_json::to_value(&lifecycle).unwrap();
            assert_eq!(
                serde_json::from_value::<ToolLifecycle>(encoded).unwrap(),
                lifecycle
            );
        }
    }
}
