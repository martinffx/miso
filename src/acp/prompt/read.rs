//! What a prompt reads of a Session: where its turns stand, and what failed to load.

use std::collections::HashSet;

use crate::agent::protocol::{PreparationFailure, PreparationFailureReason};
use crate::agent::types::{
    Item, ResultDeliveryState, Session, Turn, TurnId, TurnStatus, UserTurn, UserTurnStatus,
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

/// Whether the last Assistant Turn of `root` waits for tool responses with every call settled.
pub(super) fn awaiting_settled(root: &Session) -> bool {
    root.turns()
        .iter()
        .rev()
        .find_map(|turn| turn.as_assistant())
        .is_some_and(|turn| {
            turn.status() == TurnStatus::AwaitingToolResponse
                && !turn
                    .items()
                    .iter()
                    .any(|item| matches!(&**item, Item::Tool(tool) if tool.status().is_open()))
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

/// Whether nothing of `root` is still to run, for a prompt whose first item is in turn `first`.
/// A Delegated Result in `undelivered` went back to Pending and nothing will deliver it.
pub(super) fn settled(root: &Session, first: TurnId, undelivered: &HashSet<TurnId>) -> bool {
    // Set from a Done User Turn or an Accepted Delegated Result at or after `first` until an
    // Assistant Turn follows it.
    let mut starting = false;
    let mut from_first = false;
    for turn in root.turns() {
        from_first |= turn.id() == first;
        match &**turn {
            Turn::User(user) => match user.status() {
                UserTurnStatus::Pending
                | UserTurnStatus::Materializing
                | UserTurnStatus::Ready
                | UserTurnStatus::Submitting => return false,
                UserTurnStatus::Done => starting |= from_first,
                // A User Shell Call that ran, which starts a call only when the loop says so.
                UserTurnStatus::Recorded => {}
            },
            Turn::Assistant(assistant) => match assistant.status() {
                TurnStatus::Streaming | TurnStatus::AwaitingToolResponse => return false,
                TurnStatus::Finalized | TurnStatus::Interrupted => starting = false,
            },
            Turn::DelegatedResult(result) => {
                let result = result.attribution();
                match result.delivery {
                    ResultDeliveryState::Submitting => return false,
                    // The loop delivers some results unasked; the others wait for a prompt.
                    ResultDeliveryState::Pending
                        if result.outcome.delivers_without_prompt()
                            && !undelivered.contains(&turn.id()) =>
                    {
                        return false;
                    }
                    ResultDeliveryState::Pending => {}
                    ResultDeliveryState::Accepted => starting |= from_first,
                }
            }
            Turn::Summary(_) => {}
        }
    }
    !starting
}
