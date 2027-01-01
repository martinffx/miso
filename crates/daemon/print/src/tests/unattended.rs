//! A run never waits for a person: it denies and declines what its own work asks, and leaves
//! another Client's work alone.

use miso_client::RpcError;
use miso_core::protocol::{Action, RequestId};
use miso_core::question::QuestionReply;
use miso_core::tool::{ToolError, ToolOutput};
use miso_core::types::{PlanReview, ReviewReason, Session};

use super::answered;
use super::harness::{Daemon, Launch, Running, gate, launch, settle, start_reply};
use crate::Ended;

const MAY_STILL_RUN: &str = "may still run";

fn begin() -> (Daemon, Running) {
    launch(answered(), Vec::new(), Launch::default())
}

/// The run answered "done" and sent nothing after what the test read.
fn finished(mut daemon: Daemon, running: Running) -> String {
    let result = running.result();
    assert_eq!(result.ended, Ended::Finished, "{}", result.stderr);
    assert_eq!(result.stdout, "done");
    assert_eq!(daemon.rest(), []);
    result.stderr
}

/// As `finished`, without the resume line that stderr ends with.
fn finished_with_resume(daemon: Daemon, running: Running) -> String {
    let resume = daemon.resume_line();
    let stderr = finished(daemon, running);
    stderr
        .strip_suffix(&resume)
        .expect("the resume line")
        .into()
}

/// The run failed, decided and cancelled nothing, and said how to go on in the Session.
fn left_running(mut daemon: Daemon, running: Running) -> String {
    let result = running.result();
    assert_eq!(result.ended, Ended::Failed);
    assert_eq!(result.stdout, "");
    assert!(
        result.stderr.ends_with(&daemon.resume_line()),
        "{}",
        result.stderr
    );
    assert_eq!(daemon.rest(), [], "the work is left as it is");
    result.stderr
}

#[test]
fn an_unattended_client_withdraws_even_a_cli_offer_to_allow_always() {
    use miso_core::types::{
        ExternalChoice, ExternalOption, ExternalPermission, ItemId, LiveChange,
    };
    let (mut daemon, running) = begin();
    daemon.take_up_prompt();
    let request_id = ItemId::new_v4();
    daemon.live(LiveChange::ExternalPermissions(std::sync::Arc::new(vec![
        ExternalPermission {
            call_id: "same".into(),
            id: request_id,
            title: "Run tests".into(),
            options: vec![ExternalOption {
                id: "allow".into(),
                name: "Allow".into(),
                kind: ExternalChoice::AllowAlways,
            }],
        },
    ])));
    let (ticket, answer) = daemon.next_request();
    assert_eq!(
        answer,
        Action::ExternalPermission {
            request_id,
            option_id: None
        }
    );
    daemon.live(LiveChange::ExternalPermissions(Default::default()));
    daemon.reply(
        ticket,
        miso_core::protocol::Reply::Accepted {
            seqs: std::ops::RangeInclusive::new(1, 0),
            outcome: None,
        },
    );
    daemon.conclude("done");
    finished(daemon, running);
}

#[test]
fn a_call_on_the_root_is_denied_with_the_note_and_the_run_can_still_succeed() {
    let (mut daemon, running) = begin();
    daemon.take_up_prompt();
    let call = daemon.gate("git push");
    let note = daemon.next_denial(&daemon.session().clone(), call);
    assert!(note.contains("nobody is available to approve"), "{note}");
    // The call still waits while other updates come, and is not denied again.
    daemon.report("unrelated");
    daemon.deny(call);
    daemon.conclude("done");

    assert_eq!(
        finished_with_resume(daemon, running),
        "denied: shell(git push)\n"
    );
}

#[test]
fn a_subagents_call_is_denied() {
    let (mut daemon, running) = begin();
    daemon.take_up_prompt();
    let mut child = daemon.spawn();
    let mut call = None;
    daemon.commit_in(&mut child, |draft| {
        start_reply(draft);
        call = Some(gate(draft, "git push"));
    });
    let call = call.unwrap();
    daemon.next_denial(&child.session, call);
    daemon.commit_in(&mut child, |draft| {
        settle(draft, call, Err(ToolError::denied("denied by user")));
        draft.apply_certain_decider(Session::resume_assistant_continuation);
        draft
            .apply_decider(Session::finalize_assistant_turn)
            .unwrap();
    });
    daemon.finish_reply();
    daemon.complete(child);
    daemon.submit_queued();
    daemon.first_event();

    // The turn that follows the Subagent's result is this run's too.
    let call = daemon.gate("git fetch");
    daemon.next_denial(&daemon.session().clone(), call);
    daemon.deny(call);
    daemon.conclude("done");
    finished(daemon, running);
}

#[test]
fn a_question_is_declined() {
    let (mut daemon, running) = begin();
    daemon.take_up_prompt();
    let mut call = None;
    daemon.commit(None, |draft| {
        let id = draft
            .apply_decider(|s| {
                s.append_provider_tool_call(
                    "fc_q",
                    "call_q",
                    "question",
                    r#"{"questions":[{"id":"a","question":"Which?","options":[{"label":"Rust"}]}]}"#,
                )
            })
            .unwrap();
        draft
            .apply_decider(|s| s.ask_provider_question(id))
            .unwrap();
        draft.apply_certain_decider(Session::await_tool_response);
        call = Some(id);
    });
    let call = call.unwrap();

    let (_, action) = daemon.next_request();
    let Action::QuestionResponse(response) = action else {
        panic!("not an answer: {action:?}");
    };
    assert_eq!(response.id.session_id, daemon.session().id());
    assert_eq!(response.id.tool_item_id, call);
    assert_eq!(response.reply, QuestionReply::Declined {});
    daemon.settle(call, Ok(ToolOutput::from("declined".to_string())));
    daemon.conclude("done");
    finished(daemon, running);
}

#[test]
fn a_call_under_auto_approval_review_is_denied_only_once_it_is_escalated() {
    for escalated in [false, true] {
        let mut session = answered();
        miso_core::types::apply_decider(&mut session, |s| s.set_auto_approval(true)).unwrap();
        let (mut daemon, running) = launch(session, Vec::new(), Launch::default());
        daemon.take_up_prompt();
        // The call is committed waiting, and its Review begins in the next commit.
        let call = daemon.gate("git push");
        daemon.commit(None, |draft| {
            draft.apply_decider(|s| s.begin_review(call)).unwrap();
        });
        if escalated {
            daemon.commit(None, |draft| {
                draft
                    .apply_decider(|s| {
                        s.escalate_review(call, ReviewReason::parse("needs a person").unwrap())
                    })
                    .unwrap();
            });
            daemon.next_denial(&daemon.session().clone(), call);
            daemon.deny(call);
        } else {
            daemon.settle(
                call,
                Err(ToolError::denied("denied by decision model: unsafe")),
            );
        }
        daemon.conclude("done");
        assert_eq!(
            finished_with_resume(daemon, running),
            "denied: shell(git push)\n"
        );
    }
}

#[test]
fn a_call_that_leaves_review_after_it_was_denied_in_vain_is_denied_again() {
    let (mut daemon, running) = begin();
    daemon.take_up_prompt();
    let call = daemon.gate("git push");
    let session = daemon.session().clone();
    daemon.next_denial(&session, call);
    // Auto Approval was turned on before the denial came.
    daemon.commit(None, |draft| {
        draft.apply_decider(|s| s.begin_review(call)).unwrap();
    });
    daemon.commit(None, |draft| {
        draft
            .apply_decider(|s| {
                s.escalate_review(call, ReviewReason::parse("needs a person").unwrap())
            })
            .unwrap();
    });
    daemon.next_denial(&session, call);
    daemon.deny(call);
    daemon.conclude("done");
    finished(daemon, running);
}

#[test]
fn another_clients_prompt_that_joins_the_same_turn_does_not_end_the_run() {
    let (mut daemon, running) = begin();
    let (id, _) = daemon.next_request();
    daemon.accept(id);
    daemon.type_in(RequestId::new_v4(), "theirs");
    daemon.submit_queued();
    daemon.first_event();
    let call = daemon.gate("git push");
    daemon.next_denial(&daemon.session().clone(), call);
    daemon.deny(call);
    daemon.conclude("done");
    finished(daemon, running);
}

#[test]
fn a_turn_another_client_starts_after_this_runs_own_is_a_takeover() {
    let (mut daemon, running) = begin();
    daemon.take_up_prompt();
    daemon.say("mine");
    daemon.type_in(RequestId::new_v4(), "theirs");
    daemon.finish_reply();
    daemon.submit_queued();
    daemon.first_event();
    daemon.gate("git push");

    let stderr = left_running(daemon, running);
    assert!(!stderr.contains(MAY_STILL_RUN), "it ran: {stderr}");
}

#[test]
fn a_turn_another_client_starts_before_this_prompt_is_taken_up_is_a_takeover() {
    let (mut daemon, running) = begin();
    let (id, _) = daemon.next_request();
    daemon.type_in(RequestId::new_v4(), "theirs");
    daemon.submit_queued();
    // This prompt comes too late for the call that is starting.
    daemon.accept(id);
    daemon.first_event();
    daemon.gate("git push");

    let stderr = left_running(daemon, running);
    assert!(stderr.contains(MAY_STILL_RUN), "{stderr}");
    assert!(stderr.contains("do not send it again"), "{stderr}");
}

#[test]
fn a_takeover_seen_before_the_submission_is_answered_waits_for_the_answer() {
    for refused in [false, true] {
        let (mut daemon, running) = begin();
        let (id, _) = daemon.next_request();
        daemon.take_up_theirs();
        // The run sees this call wait before its submission is answered.
        daemon.gate("git push");
        if refused {
            daemon.refuse(id, RpcError::InvalidRequest("too long".into()));
        } else {
            daemon.accept(id);
        }

        let stderr = left_running(daemon, running);
        assert_eq!(stderr.contains("too long"), refused, "{stderr}");
        assert_eq!(stderr.contains(MAY_STILL_RUN), !refused, "{stderr}");
    }
}

#[test]
fn a_turn_an_older_subagents_result_starts_before_this_prompt_is_taken_up_is_a_takeover() {
    let (mut daemon, running) = begin();
    let (id, _) = daemon.next_request();
    // The user messaged an idle Subagent just before.
    let child = daemon.spawn();
    daemon.complete(child);
    daemon.submit_queued();
    daemon.accept(id);
    daemon.first_event();

    let stderr = left_running(daemon, running);
    assert!(stderr.contains(MAY_STILL_RUN), "{stderr}");
}

#[test]
fn a_subagent_already_unfinished_at_take_up_is_neither_decided_for_nor_waited_for() {
    let (mut daemon, running) = begin();
    let mut child = daemon.spawn();
    daemon.commit_in(&mut child, |draft| {
        start_reply(draft);
        gate(draft, "git push");
    });
    daemon.take_up_prompt();
    daemon.conclude("done");
    finished(daemon, running);
}

#[test]
fn a_pending_plan_review_fails_with_the_resume_line() {
    let (mut daemon, running) = begin();
    daemon.take_up_prompt();
    daemon.commit(None, |draft| {
        let call = draft
            .apply_decider(|s| s.append_provider_tool_call("fc_p", "call_p", "plan", "{}"))
            .unwrap();
        draft
            .apply_decider(|s| {
                s.request_plan_review(PlanReview {
                    tool_item_id: call,
                    review_id: RequestId::new_v4(),
                    path: "/plans/a.md".into(),
                    markdown: "# A".into(),
                })
            })
            .unwrap();
        // Another call of the same response waits too, and is left with the review.
        gate(draft, "git push");
    });

    let stderr = left_running(daemon, running);
    assert!(stderr.contains("plan"), "{stderr}");
}
