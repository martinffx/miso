//! What the user's answers to Prompts do to the Session: approving, denying or remembering
//! waiting tool calls, answering a question, and applying a rule change to calls already
//! waiting. Each entry point commits one prepared draft (nothing is published on refusal,
//! ADR-0012) and returns what the loop must still hand the scheduler.

use super::provider_call::ProviderCall;
use super::send_error;
use super::work::Work;
use crate::agent::auto_approval::DENIED_BY_USER;
use crate::agent::live_session::LiveSession;
use crate::agent::protocol::{Action, AgentError, Decision, QuestionResponse};
use crate::agent::shell_permissions::{LoopRules, Verdict};
use crate::agent::types::event::Rejection;
use crate::agent::types::{
    ApprovalNote, Approver, ItemId, ReviewReason, SessionKind, ToolItemStatus,
};

/// A decision or an answer that was committed to the Session. The loop settles it into the
/// scheduler and the turn with `settle`.
#[must_use]
pub(super) struct Applied {
    released: Vec<ItemId>,
    approved: bool,
}

impl Applied {
    /// Releases each decided call to the scheduler (an approved call starts at once, a denied
    /// one never runs), then reopens the loop: a deferred interrupt runs or the turn continues.
    pub(super) fn settle(self, live: &mut LiveSession, work: &mut Work, call: &mut ProviderCall) {
        for tool_item_id in self.released {
            work.release_approval(tool_item_id, self.approved);
        }
        work.after_decision(live, call);
    }
}

/// Who denied a waiting tool call.
pub(super) enum Denial {
    User(Option<ApprovalNote>),
    Model(ReviewReason),
}

/// How `decide` settles the calls it is given.
pub(super) enum Settlement {
    Approve(Approver),
    Deny(Denial),
    /// Approve manually and add the call's own offered rules.
    Remember(Option<ApprovalNote>),
}

impl Settlement {
    /// What the model reads when a call is denied.
    fn denial_message(denial: &Denial) -> String {
        match denial {
            Denial::User(Some(note)) => format!("{DENIED_BY_USER}: {}", note.as_str()),
            Denial::User(None) => DENIED_BY_USER.to_owned(),
            Denial::Model(reason) => format!("denied by decision model: {}", reason.as_str()),
        }
    }

    /// Only user decisions record rejections when a call is no longer waiting; automated rulings
    /// (Permission Rules and the decision model) skip silently.
    fn is_user_decision(&self) -> bool {
        match self {
            Self::Approve(Approver::Manual { .. })
            | Self::Remember(_)
            | Self::Deny(Denial::User(_)) => true,
            Self::Approve(Approver::Auto | Approver::Model) | Self::Deny(Denial::Model(_)) => false,
        }
    }
}

impl From<Decision> for Settlement {
    fn from(decision: Decision) -> Self {
        match decision {
            Decision::Approve { note } => Self::Approve(Approver::Manual { note }),
            Decision::Deny { note } => Self::Deny(Denial::User(note)),
            Decision::Remember { note } => Self::Remember(note),
        }
    }
}

/// Answers the question reply request: it was not applied, so the UI offers the question again
/// with `message`.
fn reject_answer(live: &mut LiveSession, message: impl Into<String>) {
    live.record_rejection(Rejection::QuestionFailed(message.into()));
}

/// Refuses a reply that cannot be applied now, in the form its sender expects so a decision or
/// answer is offered again rather than left marked as sent: a decision is rejected as not
/// waiting, an answer fails with `reason`, and any other command reports `reason` as an error and
/// is rejected as `other`.
pub(super) fn refuse_reply(
    live: &mut LiveSession,
    command: Action,
    reason: &str,
    other: Rejection,
) {
    match command {
        Action::ToolApproval { .. } => {
            live.record_rejection(Rejection::NotWaiting);
        }
        Action::QuestionResponse(_) => reject_answer(live, reason),
        _ => {
            send_error(live, AgentError::Other(reason.to_string()));
            live.record_rejection(other);
        }
    }
}

/// Applies the user's decision to the waiting tool calls `ids`.
#[must_use]
pub(super) fn decide(
    live: &mut LiveSession,
    ids: &[ItemId],
    decision: Decision,
    rules: &LoopRules,
) -> Option<Applied> {
    decide_with(live, ids, &decision.into(), rules)
}

/// Approves this loop's own waiting shell calls that the current rules now permit, which also
/// starts them. An Unsandboxed Request is never approved this way: it waits for the user. Does
/// nothing while the response still streams (no call is waiting then).
#[must_use]
pub(super) fn recheck(live: &mut LiveSession, rules: &LoopRules) -> Option<Applied> {
    let reader = rules.reader()?;
    let now_permitted: Vec<ItemId> = live
        .session()
        .gated_calls()
        .into_iter()
        .filter(|tool| {
            tool.approval()
                .and_then(|approval| approval.subject.shell())
                .is_some_and(|shell| {
                    !shell.user_only() && reader.evaluate(&shell.command) == Verdict::Permitted
                })
        })
        .map(|tool| tool.id())
        .collect();
    if now_permitted.is_empty() {
        return None;
    }
    decide_with(
        live,
        &now_permitted,
        &Settlement::Approve(Approver::Auto),
        rules,
    )
}

/// Approves or denies waiting tool calls in one prepared draft and commits it. A user decision
/// for a call that is not waiting is rejected on its request and leaves the Session untouched and
/// nothing released; an automated decision (permission rule or decision model) is silently
/// skipped.
pub(super) fn decide_with(
    live: &mut LiveSession,
    ids: &[ItemId],
    settlement: &Settlement,
    rules: &LoopRules,
) -> Option<Applied> {
    let mut waiting = Vec::new();
    for &id in ids {
        match live.session().tool_item_status(id) {
            Some(ToolItemStatus::AwaitingApproval) => waiting.push(id),
            _ if !settlement.is_user_decision() => {}
            None => live.record_rejection(Rejection::NotWaiting),
            Some(_) => live.record_rejection(Rejection::AlreadyDecided),
        }
    }
    if waiting.is_empty() {
        return None;
    }
    let mut draft = live.draft();
    let mut remembered = Vec::new();
    for &tool_item_id in &waiting {
        let result = match settlement {
            Settlement::Approve(by) => {
                draft.apply_decider(|s| s.approve_provider_tool(tool_item_id, by.clone()))
            }
            Settlement::Deny(denial) => draft.apply_decider(|s| {
                s.settle_provider_tool(
                    tool_item_id,
                    crate::tool::ToolResult::from_execution(
                        Err(crate::tool::ToolError::denied(Settlement::denial_message(
                            denial,
                        ))),
                        false,
                    ),
                )
            }),
            Settlement::Remember(note) => {
                // The rules are the call's own offer, so they cannot name a different command
                // than the one the user is looking at. Only the root stores rules: a child asks
                // it to, once its own approval is applied.
                let offer = draft
                    .session()
                    .provider_tool_item(tool_item_id)
                    .and_then(|tool| tool.approval())
                    .and_then(|approval| approval.subject.shell())
                    .map(|shell| shell.offer.clone())
                    .unwrap_or_default();
                let stored = if matches!(draft.session().kind(), SessionKind::Root { .. }) {
                    rules.writer().is_some()
                        && draft.apply_decider(|s| s.add_shell_rules(&offer)).is_ok()
                } else {
                    // A child with no one to tell cannot get its rules stored.
                    rules.remember_sink().is_some()
                };
                if offer.is_empty() || !stored {
                    live.record_rejection(Rejection::RulesRefused);
                    return None;
                }
                remembered.extend(offer);
                draft.apply_decider(|s| {
                    s.approve_provider_tool(tool_item_id, Approver::Manual { note: note.clone() })
                })
            }
        };
        if let Err(err) = result {
            if settlement.is_user_decision() {
                live.record_rejection(Rejection::NotWaiting);
            } else {
                send_error(live, AgentError::from(err));
            }
            return None;
        }
    }
    live.commit_or_report(draft);
    if matches!(settlement, Settlement::Remember(_))
        && let Some(writer) = rules.writer()
    {
        writer.sync(live.session());
    }
    if !remembered.is_empty()
        && let Some(sink) = rules.remember_sink()
    {
        // The coordinator is gone only when this child is being torn down.
        let _ = sink.send(remembered);
    }
    let approved = match settlement {
        Settlement::Approve(_) | Settlement::Remember(_) => true,
        Settlement::Deny(_) => false,
    };
    Some(Applied {
        released: waiting,
        approved,
    })
}

/// Settles the waiting question from the user's reply: validate, commit. A reply for a
/// question that is not waiting, or one that fails validation, is rejected on its request and
/// leaves the question waiting.
#[must_use]
pub(super) fn answer(live: &mut LiveSession, response: QuestionResponse) -> Option<Applied> {
    let QuestionResponse { id, reply } = response;
    let waiting = (id.session_id == live.session().id())
        .then(|| live.session().asked_questions())
        .and_then(|asked| asked.into_iter().find(|(item, _)| *item == id.tool_item_id));
    let Some((_, request)) = waiting else {
        reject_answer(live, "that question is not waiting");
        return None;
    };
    let result = match request.normalize(reply) {
        Ok(result) => result,
        Err(error) => {
            reject_answer(live, error.to_string());
            return None;
        }
    };
    let mut draft = live.draft();
    if draft
        .apply_decider(|s| s.settle_provider_tool(id.tool_item_id, result.into_tool_result()))
        .is_err()
    {
        reject_answer(live, "that question is not waiting");
        return None;
    }
    live.commit_or_report(draft);
    Some(Applied {
        released: Vec::new(),
        approved: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_denial_tells_the_model_the_users_note_when_there_is_one() {
        let note = ApprovalNote::parse("too risky").unwrap();
        assert_eq!(
            Settlement::denial_message(&Denial::User(Some(note))),
            "denied by user: too risky"
        );
        assert_eq!(
            Settlement::denial_message(&Denial::User(None)),
            "denied by user"
        );
        let reason = ReviewReason::parse("deletes user files").unwrap();
        assert_eq!(
            Settlement::denial_message(&Denial::Model(reason)),
            "denied by decision model: deletes user files"
        );
    }
}
