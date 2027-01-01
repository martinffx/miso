//! What a prompt reads of a Session: where its turns stand, and what failed to load.

use std::collections::HashSet;
use std::sync::Arc;

use miso_core::protocol::{PreparationFailure, PreparationFailureReason};
use miso_core::types::{
    ResultDeliveryState, Session, ToolItem, ToolItemStatus, Turn, TurnId, TurnStatus, UserTurn,
    UserTurnStatus,
};

/// What could not be loaded, and why, as the TUI words it.
pub(super) fn wording<'a>(failures: impl Iterator<Item = &'a PreparationFailure>) -> String {
    let failures: Vec<String> = failures
        .map(|failure| {
            let reason = match failure.reason {
                PreparationFailureReason::UnknownSkill => "unknown skill",
                PreparationFailureReason::InvalidSkill => "invalid skill package",
                PreparationFailureReason::SkillInvocationDisabled => "skill invocation disabled",
                PreparationFailureReason::SkillLoadFailed => "skill load failed",
                PreparationFailureReason::InvalidPath => "invalid path",
                PreparationFailureReason::OutsideWorkspace => "outside workspace",
                PreparationFailureReason::MissingFile => "file not found",
                PreparationFailureReason::NotAFile => "not a file",
                PreparationFailureReason::InvalidUtf8 => "not UTF-8 text",
                PreparationFailureReason::TooLarge => "file too large",
                PreparationFailureReason::ReadFailed => "read failed",
                PreparationFailureReason::CallLimitExceeded => "too many context requests",
                PreparationFailureReason::AggregateLimitExceeded => {
                    "combined context output too large"
                }
            };
            format!("{}: {reason}", failure.token)
        })
        .collect();
    format!("could not load {}", failures.join("; "))
}

/// The latest turn of `root`, or none.
pub(super) fn latest_turn(root: &Session) -> TurnId {
    root.turns().last().map_or(TurnId::nil(), |turn| turn.id())
}

/// Whether the loop has taken a User Turn up.
pub(super) fn taken_up(status: UserTurnStatus) -> bool {
    matches!(status, UserTurnStatus::Submitting | UserTurnStatus::Done)
}

/// Whether a call that waited for the user in `before` (an approval, the questions or a Plan
/// Review) is settled in `after` by a decision or an answer (Completed, Denied or Failed). That is
/// steering, which ends the turn at a tool boundary. A Cancel by any Client, and a Dismissed
/// review, withdraw what waits instead, as Cancelled or Interrupted.
pub(super) fn decided_between(before: &Session, after: &Session) -> bool {
    let waiting = before
        .gated_calls()
        .into_iter()
        .map(ToolItem::id)
        .chain(before.asked_questions().into_iter().map(|(id, _)| id))
        .chain(before.plan_review().map(|review| review.tool_item_id));
    waiting.into_iter().any(|id| {
        after.tool_item_status(id).is_some_and(|status| {
            matches!(
                status,
                ToolItemStatus::Completed | ToolItemStatus::Denied | ToolItemStatus::Failed
            )
        })
    })
}

/// The latest User Turn `id` of `root`; turns are looked up from the end, where the new ones are.
pub(super) fn user_turn(root: &Session, id: TurnId) -> Option<&UserTurn> {
    root.turns()
        .iter()
        .rev()
        .filter_map(|turn| turn.as_user())
        .find(|user| user.id() == id)
}

pub(super) fn delivery(root: &Session, id: TurnId) -> Option<ResultDeliveryState> {
    root.turns().iter().rev().find_map(|turn| match &**turn {
        Turn::DelegatedResult(result) if turn.id() == id => Some(result.attribution().delivery),
        _ => None,
    })
}

/// The last Assistant Turn of `root`.
pub(super) fn last_assistant(root: &Session) -> Option<(TurnId, TurnStatus)> {
    root.turns()
        .iter()
        .rev()
        .find_map(|turn| Some((turn.id(), turn.as_assistant()?.status())))
}

/// The last Assistant Turn that follows turn `first`.
pub(super) fn last_assistant_after(root: &Session, first: TurnId) -> Option<(TurnId, TurnStatus)> {
    root.turns()
        .iter()
        .rev()
        .take_while(|turn| turn.id() != first)
        .find_map(|turn| Some((turn.id(), turn.as_assistant()?.status())))
}

/// The last Assistant Turn, if it is Interrupted in `after` and was not in `before`.
pub(super) fn interrupted_between(before: &Session, after: &Session) -> Option<TurnId> {
    let (id, status) = last_assistant(after)?;
    (status == TurnStatus::Interrupted && last_assistant(before) != Some((id, status)))
        .then_some(id)
}

/// The id of the last Assistant Turn of `root`; nil when it has none.
pub(super) fn last_assistant_id(root: &Session) -> TurnId {
    last_assistant(root).map_or(TurnId::nil(), |(id, _)| id)
}

/// Whether a User Turn that is Done in `after` was not in `before`, or a Delegated Result that is
/// Accepted in `after` was not: the loop took something up, and starts its reply.
pub(super) fn took_up_between(before: &Session, after: &Session) -> bool {
    // Turns the commit did not touch are the same allocation, and are skipped.
    let same = before
        .turns()
        .iter()
        .zip(after.turns().iter())
        .take_while(|(was, now)| Arc::ptr_eq(was, now))
        .count();
    after.turns().iter().skip(same).any(|turn| match &**turn {
        Turn::User(user) => {
            user.status() == UserTurnStatus::Done
                && user_turn(before, user.id()).map(UserTurn::status) != Some(UserTurnStatus::Done)
        }
        Turn::DelegatedResult(_) => {
            delivery(after, turn.id()) == Some(ResultDeliveryState::Accepted)
                && delivery(before, turn.id()) != Some(ResultDeliveryState::Accepted)
        }
        Turn::Assistant(_) | Turn::DelegatedMessage(_) | Turn::Summary(_) => false,
    })
}

/// Whether nothing of `root` is still to run. A Pending Delegated Result in `undelivered` does not
/// count. `replying` is the Assistant Turn that was last when the loop took something up, whose
/// reply is a later one: it has not started while that is still the last.
pub(super) fn settled(
    root: &Session,
    undelivered: &HashSet<TurnId>,
    replying: Option<TurnId>,
) -> bool {
    for turn in root.turns() {
        match &**turn {
            Turn::User(user) => match user.status() {
                UserTurnStatus::Pending
                | UserTurnStatus::Materializing
                | UserTurnStatus::Ready
                | UserTurnStatus::Submitting => return false,
                // A Recorded one, a User Shell Call or an unsent approved plan, starts a call only
                // when the loop says so.
                UserTurnStatus::Done | UserTurnStatus::Recorded => {}
            },
            Turn::Assistant(assistant) => match assistant.status() {
                TurnStatus::Streaming | TurnStatus::AwaitingToolResponse => return false,
                TurnStatus::Finalized | TurnStatus::Interrupted => {}
            },
            Turn::DelegatedResult(result) => {
                let result = result.attribution();
                match result.delivery {
                    ResultDeliveryState::Submitting => return false,
                    // The loop delivers some results unasked, unless it is held; the others
                    // wait for a prompt.
                    ResultDeliveryState::Pending
                        if result.outcome.delivers_without_prompt()
                            && !root.continuation().holds()
                            && !undelivered.contains(&turn.id()) =>
                    {
                        return false;
                    }
                    ResultDeliveryState::Pending | ResultDeliveryState::Accepted => {}
                }
            }
            Turn::DelegatedMessage(_) | Turn::Summary(_) => {}
        }
    }
    replying != Some(last_assistant_id(root))
}
