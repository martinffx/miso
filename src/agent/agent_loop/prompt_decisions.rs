//! What the user's answers to Prompts do to the Session: approving, denying or remembering
//! waiting tool calls, answering a question, and applying a rule change to calls already
//! waiting. Each entry point commits one prepared draft (nothing is published on refusal,
//! ADR-0012) and returns what the loop must still hand the scheduler.

use super::provider_call::ProviderCall;
use super::send_error;
use super::work::Work;
use crate::agent::live_session::LiveSession;
use crate::agent::protocol::{Action, AgentError, Decision, DecisionRejection, QuestionResponse};
use crate::agent::shell_permissions::{LoopRules, Verdict};
use crate::agent::types::event::Rejection;
use crate::agent::types::{
    ApprovalNote, Approver, ItemId, PromptFailure, PromptKey, SessionKind, ToolItemStatus,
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

/// How `decide` settles the calls it is given.
enum Ruling {
    Approve(Approver),
    Deny(Option<ApprovalNote>),
    /// Approve manually and add the call's own offered rules.
    Remember(Option<ApprovalNote>),
}

impl Ruling {
    /// What the model reads when a call is denied, with the user's note if they gave one.
    fn denial_message(note: Option<&ApprovalNote>) -> String {
        match note {
            Some(note) => format!("denied by user: {}", note.as_str()),
            None => "denied by user".to_owned(),
        }
    }

    /// A user's decision, as opposed to a permission rule's: only these can be rejected.
    fn is_manual(&self) -> bool {
        !matches!(self, Self::Approve(Approver::Auto))
    }
}

impl From<Decision> for Ruling {
    fn from(decision: Decision) -> Self {
        match decision {
            Decision::Approve { note } => Self::Approve(Approver::Manual { note }),
            Decision::Deny { note } => Self::Deny(note),
            Decision::Remember { note } => Self::Remember(note),
        }
    }
}

/// Tells the UI that its decision for `tool_item_id` was not applied, in the live state of the
/// Session that owns the call (a child's reaches the UI nested in the root's).
fn reject_decision(live: &mut LiveSession, tool_item_id: ItemId, reason: DecisionRejection) {
    let key = PromptKey {
        session_id: live.session().id(),
        tool_item_id,
    };
    live.change(|draft| {
        draft
            .live_mut()
            .fail_prompt(key, PromptFailure::Decision(reason));
    });
    live.record_rejection(reason);
}

/// Tells the UI that its reply to question `id` was not applied, in the Session's live state.
fn send_question_failed(
    live: &mut LiveSession,
    id: crate::agent::protocol::QuestionId,
    message: impl Into<String>,
) {
    let message = message.into();
    let error = AgentError::Other(message.clone());
    let key = PromptKey {
        session_id: id.session_id,
        tool_item_id: id.tool_item_id,
    };
    live.change(|draft| {
        draft
            .live_mut()
            .fail_prompt(key, PromptFailure::Question(error));
    });
    live.record_rejection(Rejection::QuestionFailed(message));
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
        Action::ToolApproval { tool_item_id, .. } => {
            reject_decision(live, tool_item_id, DecisionRejection::NotWaiting);
        }
        Action::QuestionResponse(response) => send_question_failed(live, response.id, reason),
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
/// starts them. Does nothing while the response still streams (no call is waiting then).
#[must_use]
pub(super) fn recheck(live: &mut LiveSession, rules: &LoopRules) -> Option<Applied> {
    let reader = rules.reader()?;
    let now_permitted: Vec<ItemId> = live
        .session()
        .awaiting_approvals()
        .into_iter()
        .filter(|tool| {
            tool.approval()
                .and_then(|approval| approval.shell.as_ref())
                .is_some_and(|shell| reader.evaluate(&shell.command) == Verdict::Permitted)
        })
        .map(|tool| tool.id())
        .collect();
    if now_permitted.is_empty() {
        return None;
    }
    decide_with(
        live,
        &now_permitted,
        &Ruling::Approve(Approver::Auto),
        rules,
    )
}

/// Approves or denies waiting tool calls in one prepared draft and commits it. A manual
/// decision for a call that is not waiting is recorded as a prompt failure and leaves the
/// Session untouched and nothing released; a permission rule's decision is silently skipped.
fn decide_with(
    live: &mut LiveSession,
    ids: &[ItemId],
    ruling: &Ruling,
    rules: &LoopRules,
) -> Option<Applied> {
    let mut waiting = Vec::new();
    for &id in ids {
        match live.session().tool_item_status(id) {
            Some(ToolItemStatus::AwaitingApproval) => waiting.push(id),
            _ if !ruling.is_manual() => {}
            None => reject_decision(live, id, DecisionRejection::NotWaiting),
            Some(_) => reject_decision(live, id, DecisionRejection::AlreadyDecided),
        }
    }
    if waiting.is_empty() {
        return None;
    }
    let mut draft = live.draft();
    let mut remembered = Vec::new();
    for &tool_item_id in &waiting {
        let result = match ruling {
            Ruling::Approve(by) => {
                draft.apply_decider(|s| s.approve_provider_tool(tool_item_id, by.clone()))
            }
            Ruling::Deny(note) => draft.apply_decider(|s| {
                s.settle_provider_tool(
                    tool_item_id,
                    crate::tool::ToolResult::from_execution(
                        Err(crate::tool::ToolError::denied(Ruling::denial_message(
                            note.as_ref(),
                        ))),
                        false,
                    ),
                )
            }),
            Ruling::Remember(note) => {
                // The rules are the call's own offer, so they cannot name a different command
                // than the one the user is looking at. Only the root stores rules: a child asks
                // it to, once its own approval is applied.
                let offer = draft
                    .session()
                    .provider_tool_item(tool_item_id)
                    .and_then(|tool| tool.approval())
                    .and_then(|approval| approval.shell.as_ref())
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
                    reject_decision(live, tool_item_id, DecisionRejection::RulesRefused);
                    return None;
                }
                remembered.extend(offer);
                draft.apply_decider(|s| {
                    s.approve_provider_tool(tool_item_id, Approver::Manual { note: note.clone() })
                })
            }
        };
        if let Err(err) = result {
            if ruling.is_manual() {
                reject_decision(live, tool_item_id, DecisionRejection::NotWaiting);
            } else {
                send_error(live, AgentError::from(err));
            }
            return None;
        }
    }
    let owner = live.session().id();
    for &tool_item_id in &waiting {
        draft.live_mut().prune_prompt_failure(PromptKey {
            session_id: owner,
            tool_item_id,
        });
    }
    live.commit_or_report(draft);
    if matches!(ruling, Ruling::Remember(_))
        && let Some(writer) = rules.writer()
    {
        writer.replace(live.session().shell_rules().clone());
    }
    if !remembered.is_empty()
        && let Some(sink) = rules.remember_sink()
    {
        // The coordinator is gone only when this child is being torn down.
        let _ = sink.send(remembered);
    }
    Some(Applied {
        released: waiting,
        approved: !matches!(ruling, Ruling::Deny(_)),
    })
}

/// Settles the waiting question from the user's reply: validate, commit. A reply for a
/// question that is not waiting, or one that fails validation, is recorded as a prompt failure
/// and leaves the question waiting.
#[must_use]
pub(super) fn answer(live: &mut LiveSession, response: QuestionResponse) -> Option<Applied> {
    let QuestionResponse { id, reply } = response;
    let waiting = (id.session_id == live.session().id())
        .then(|| live.session().asked_questions())
        .and_then(|asked| asked.into_iter().find(|(item, _)| *item == id.tool_item_id));
    let Some((_, request)) = waiting else {
        send_question_failed(live, id, "that question is not waiting");
        return None;
    };
    let result = match request.normalize(reply) {
        Ok(result) => result,
        Err(error) => {
            send_question_failed(live, id, error.to_string());
            return None;
        }
    };
    let mut draft = live.draft();
    if draft
        .apply_decider(|s| s.settle_provider_tool(id.tool_item_id, result.into_tool_result()))
        .is_err()
    {
        send_question_failed(live, id, "that question is not waiting");
        return None;
    }
    draft.live_mut().prune_prompt_failure(PromptKey {
        session_id: id.session_id,
        tool_item_id: id.tool_item_id,
    });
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
            Ruling::denial_message(Some(&note)),
            "denied by user: too risky"
        );
        assert_eq!(Ruling::denial_message(None), "denied by user");
    }
}
