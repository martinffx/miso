//! How a prompt ends when its work was stopped: by a Cancel, by a failure, or by steering.

use uuid::Uuid;

use super::tests::{Scene, accepted, completed, failed, finished, push_result};
use super::*;
use crate::agent::protocol::PreparationFailureReason;
use crate::agent::types::event::Rejection;
use crate::agent::types::{LiveChange, RunOutcome, UserMessage};

fn cancelled(id: RequestId) -> Vec<(RequestId, Answer)> {
    vec![(id, Answer::Cancelled)]
}

impl Scene {
    /// The loop selects the queued turn for a call and waits for its first event.
    fn submit(&mut self, turn: TurnId) {
        self.commit(None, |draft| {
            draft
                .apply_decider(|s| s.mark_user_turn_ready(turn))
                .unwrap();
            draft.apply_certain_decider(|s| s.select_ready_user_turns());
        });
    }

    fn interrupt(&mut self, request: Option<RequestId>) {
        self.commit(request, |draft| {
            draft.apply_certain_decider(Session::interrupt_assistant_turn);
        });
    }

    /// A turn of `request`, taken up and streaming.
    fn streaming(&mut self, request: RequestId) -> TurnId {
        let turn = self.type_in(Some(request), "go");
        self.take_up(turn);
        self.start_reply();
        turn
    }

    /// A call of the open turn has settled, so the turn waits for the model: only a decision or
    /// steering ends it from here, never a Cancel, which finds work to cancel.
    fn settled_call(&mut self) {
        self.commit(None, |draft| {
            let call = draft
                .apply_decider(|s| {
                    s.append_provider_tool_call("fc_1", "call_1", "shell", r#"{"command":"pwd"}"#)
                })
                .unwrap();
            let gate = crate::tool::GateRequest::new(serde_json::json!({"command": "pwd"}));
            draft
                .apply_decider(|s| s.prepare_provider_tool(call, gate))
                .unwrap();
            draft.apply_certain_decider(Session::await_tool_response);
            draft
                .apply_decider(|s| s.start_provider_tool_item(call))
                .unwrap();
            let result = crate::tool::ToolResult::from_execution(Ok("/work".into()), true);
            draft
                .apply_decider(|s| s.settle_provider_tool(call, result))
                .unwrap();
        });
    }

    fn fail_with(&mut self, message: &str) {
        self.session
            .live_mut()
            .set_error(AgentError::Other(message.into()));
    }
}

// ---- the outcome of the last Assistant Turn

#[test]
fn a_turn_interrupted_by_another_request_is_cancelled() {
    let mut scene = Scene::new();
    let id = scene.begin();
    scene.streaming(id);

    scene.interrupt(Some(Uuid::new_v4()));

    assert_eq!(scene.settle(), cancelled(id));
}

#[test]
fn a_turn_interrupted_by_nothing_is_a_failure_whose_reason_is_waited_for() {
    let mut scene = Scene::new();
    let id = scene.begin();
    scene.streaming(id);

    scene.interrupt(None);

    assert!(
        scene.settle().is_empty(),
        "the error comes in the next commit"
    );
    assert!(scene.prompts.awaiting_reason());
    scene.fail_with("503 overloaded");
    assert_eq!(scene.settle(), failed(id, "503 overloaded"));
    assert!(!scene.prompts.awaiting_reason());
}

#[test]
fn a_failure_with_no_error_ends_when_nothing_more_comes() {
    let mut scene = Scene::new();
    let id = scene.begin();
    scene.streaming(id);
    scene.interrupt(None);
    assert!(scene.settle().is_empty());

    scene.prompts.quiet();

    assert_eq!(scene.settle(), failed(id, ENDED_EARLY));
}

#[test]
fn steering_is_not_reported_as_cancelled() {
    let mut scene = Scene::new();
    let first = scene.begin();
    let second = scene.begin();
    scene.streaming(first);
    scene.settled_call();
    let steering = scene.type_in(Some(second), "also lint");
    // The interrupt that ends the turn at a tool boundary can come from a decision's request.
    scene.interrupt(Some(Uuid::new_v4()));
    scene.take_up(steering);
    scene.start_reply();
    scene.finish_reply();

    assert_eq!(
        scene.settle(),
        vec![(first, Answer::Finished), (second, Answer::Finished)]
    );
}

#[test]
fn a_later_failure_is_not_the_earlier_cancel() {
    let mut scene = Scene::new();
    let first = scene.begin();
    let second = scene.begin();
    scene.streaming(first);
    scene.settled_call();
    let steering = scene.type_in(Some(second), "also lint");
    scene.interrupt(Some(Uuid::new_v4()));
    scene.take_up(steering);
    scene.start_reply();
    scene.interrupt(None);

    assert!(scene.settle().is_empty());
    scene.prompts.quiet();
    assert_eq!(
        scene.settle(),
        vec![
            (first, Answer::Failed(ENDED_EARLY.into())),
            (second, Answer::Failed(ENDED_EARLY.into()))
        ]
    );
}

#[test]
fn another_clients_cancel_ends_the_prompts_taken_up_and_not_one_queued_behind() {
    let mut scene = Scene::new();
    let running = scene.begin();
    let queued = scene.begin();
    scene.streaming(running);
    let next = scene.type_in(Some(queued), "next");

    scene.interrupt(Some(Uuid::new_v4()));

    assert_eq!(scene.settle(), cancelled(running));
    scene.take_up(next);
    scene.start_reply();
    scene.finish_reply();
    assert_eq!(scene.settle(), finished(queued));
}

// ---- our Cancel

#[test]
fn an_accepted_cancel_ends_the_prompts_it_stopped_and_not_one_still_queued() {
    let mut scene = Scene::new();
    let running = scene.begin();
    let queued = scene.begin();
    scene.streaming(running);
    scene.type_in(Some(queued), "next");

    let cancel = Uuid::new_v4();
    scene.prompts.cancelling(cancel, &scene.session);
    scene.prompts.replied(cancel, &accepted());

    assert_eq!(scene.settle(), cancelled(running));
    assert!(scene.settle().is_empty(), "the queued prompt runs on");
}

#[test]
fn a_cancel_waits_for_the_end_of_its_commit() {
    let mut scene = Scene::new();
    let id = scene.begin();
    scene.streaming(id);
    let cancel = Uuid::new_v4();
    scene.prompts.cancelling(cancel, &scene.session);
    scene.prompts.replied(cancel, &accepted());
    let line = |end| LogLine {
        seq: 99,
        at: chrono::Utc::now(),
        request_id: Some(cancel),
        event: SessionEvent::Rejected {
            reason: Rejection::TurnMoved,
        },
        end,
    };
    let session = scene.session.clone();

    scene.prompts.committed(&[line(false)], &session, &session);
    assert!(scene.settle().is_empty(), "the rest of the commit follows");

    scene.prompts.committed(&[line(true)], &session, &session);
    assert_eq!(scene.settle(), cancelled(id));
}

#[test]
fn a_cancel_that_was_rejected_stops_nothing() {
    let mut scene = Scene::new();
    let id = scene.begin();
    scene.streaming(id);
    let cancel = Uuid::new_v4();
    scene.prompts.cancelling(cancel, &scene.session);

    scene.prompts.replied(
        cancel,
        &Reply::Rejected {
            reason: Rejection::TurnMoved,
        },
    );

    assert!(scene.settle().is_empty());
}

// ---- a turn that falls back to the queue

#[test]
fn a_user_turn_back_from_submitting_ends_cancelled_after_a_cancel_else_failed() {
    for (request, expected) in [
        (Some(Uuid::new_v4()), Answer::Cancelled),
        (None, Answer::Failed(CALL_FAILED.into())),
    ] {
        let mut scene = Scene::new();
        let id = scene.begin();
        let turn = scene.type_in(Some(id), "go");
        scene.submit(turn);
        assert!(scene.settle().is_empty(), "submitting");

        scene.commit(request, |draft| {
            draft
                .apply_decider(|s| s.revert_submitting_user_turns_to_ready(&[turn]))
                .unwrap();
        });
        if request.is_none() {
            assert!(scene.settle().is_empty(), "its reason may still come");
            scene.prompts.quiet();
        }

        assert_eq!(scene.settle(), vec![(id, expected)]);
    }
}

#[test]
fn a_user_turn_back_from_submitting_fails_with_the_error_that_follows() {
    let mut scene = Scene::new();
    let id = scene.begin();
    let turn = scene.type_in(Some(id), "go");
    scene.submit(turn);
    scene.commit(None, |draft| {
        draft
            .apply_decider(|s| s.revert_submitting_user_turns_to_ready(&[turn]))
            .unwrap();
    });
    assert!(scene.settle().is_empty());

    scene.fail_with("rate limited");

    assert_eq!(scene.settle(), failed(id, "rate limited"));
}

#[test]
fn a_delegated_result_back_to_pending_no_longer_holds_the_prompt() {
    for (request, expected) in [
        (Some(Uuid::new_v4()), Answer::Cancelled),
        (None, Answer::Failed(CALL_FAILED.into())),
    ] {
        let mut scene = Scene::new();
        let id = scene.begin();
        scene.run(id, "go");
        push_result(&mut scene, completed(), ResultDeliveryState::Submitting);
        assert!(scene.settle().is_empty(), "being delivered");

        scene.commit(request, |draft| {
            draft.apply_certain_decider(Session::revert_child_results);
        });
        if request.is_none() {
            scene.prompts.quiet();
        }

        assert_eq!(scene.settle(), vec![(id, expected)]);
    }
}

#[test]
fn a_result_that_went_back_does_not_hold_a_later_prompt() {
    let mut scene = Scene::new();
    let id = scene.begin();
    scene.run(id, "go");
    push_result(
        &mut scene,
        RunOutcome::Completed {
            response: "done".into(),
        },
        ResultDeliveryState::Submitting,
    );
    scene.commit(None, |draft| {
        draft.apply_certain_decider(Session::revert_child_results);
    });
    scene.prompts.quiet();
    scene.settle();

    let later = scene.begin();
    scene.run(later, "again");

    assert_eq!(scene.settle(), finished(later));
}

// ---- a turn taken back

#[test]
fn a_turn_taken_back_waits_for_the_reasons_then_carries_them() {
    let mut scene = Scene::new();
    let id = scene.begin();
    let turn = scene.type_in(Some(id), "read @missing.txt");
    scene.commit(Some(id), |draft| {
        draft.apply_decider(|s| s.reject_user_turn(turn)).unwrap();
    });
    assert!(scene.settle().is_empty(), "the reasons come right after");

    let failure = crate::agent::protocol::PreparationFailure {
        token: "@missing.txt".into(),
        reason: PreparationFailureReason::MissingFile,
    };
    scene.session = scene.session.apply_live(&LiveChange::PreparationFailed {
        submission_id: Uuid::new_v4(),
        failures: vec![failure],
    });

    assert_eq!(
        scene.settle(),
        failed(id, "could not load @missing.txt: file not found")
    );
}

#[test]
fn a_turn_taken_back_with_no_reasons_fails_when_nothing_more_comes() {
    let mut scene = Scene::new();
    let id = scene.begin();
    let turn = scene.type_in(Some(id), "go");
    scene.commit(None, |draft| {
        draft.apply_decider(|s| s.reject_user_turn(turn)).unwrap();
    });
    assert!(scene.settle().is_empty());

    scene.prompts.quiet();

    assert_eq!(scene.settle(), failed(id, NOT_PREPARED));
}

#[test]
fn a_turn_a_cancel_took_back_is_cancelled() {
    let mut scene = Scene::new();
    let id = scene.begin();
    let turn = scene.type_in(Some(id), "read @big.txt");
    scene.commit(Some(Uuid::new_v4()), |draft| {
        draft.apply_decider(|s| s.reject_user_turn(turn)).unwrap();
    });

    assert_eq!(scene.settle(), cancelled(id));
}

// ---- restorations

#[test]
fn a_restoration_that_holds_only_our_items_is_acknowledged_once() {
    let mut scene = Scene::new();
    let id = scene.begin();
    let turn = scene.type_in(Some(id), "mine");
    scene.commit(Some(Uuid::new_v4()), |draft| {
        draft.apply_decider(|s| s.reject_user_turn(turn)).unwrap();
    });

    assert_eq!(scene.prompts.acknowledgeable(&scene.session), vec![turn]);
    assert!(scene.prompts.acknowledgeable(&scene.session).is_empty());
}

#[test]
fn a_restoration_of_another_client_or_one_that_mixes_items_is_left() {
    let mut scene = Scene::new();
    let id = scene.begin();
    let tui = scene.type_in(Some(Uuid::new_v4()), "theirs");
    scene.commit(None, |draft| {
        draft.apply_decider(|s| s.reject_user_turn(tui)).unwrap();
    });
    let mixed = scene.type_in(None, "theirs");
    scene.commit(Some(id), |draft| {
        draft
            .apply_decider(|s| s.append_to_user_turn(mixed, UserMessage::new("mine")))
            .unwrap();
    });
    scene.commit(None, |draft| {
        draft.apply_decider(|s| s.reject_user_turn(mixed)).unwrap();
    });

    assert_eq!(scene.session.pending_restorations().len(), 2);
    assert!(scene.prompts.acknowledgeable(&scene.session).is_empty());
}

// ---- asking about Subagents

#[test]
fn subagents_are_asked_about_only_when_the_prompt_is_otherwise_settled() {
    let mut scene = Scene::new();
    let id = scene.begin();
    let turn = scene.type_in(Some(id), "go");
    let never = || -> bool { panic!("asked while a turn is queued") };
    assert!(scene.prompts.settle(&scene.session, never).is_empty());

    scene.take_up(turn);
    scene.start_reply();
    scene.finish_reply();
    let asked = std::cell::Cell::new(false);
    let answers = scene.prompts.settle(&scene.session, || {
        asked.set(true);
        false
    });

    assert!(asked.get());
    assert_eq!(answers, finished(id));
}

// ---- a Cancel the Daemon refused because its turn moved

fn moved() -> Reply {
    Reply::Rejected {
        reason: Rejection::TurnMoved,
    }
}

#[test]
fn a_cancel_refused_because_its_turn_moved_is_sent_again_naming_the_latest_turn() {
    let mut scene = Scene::new();
    let id = scene.begin();
    scene.streaming(id);
    let cancel = Uuid::new_v4();
    let named = scene.prompts.cancelling(cancel, &scene.session);
    // Work the thread had not seen moved the turn on.
    let other = scene.type_in(None, "someone else's");
    scene.prompts.replied(cancel, &moved());

    let again = Uuid::new_v4();
    assert_eq!(scene.prompts.retry(again, &scene.session), Some(other));
    assert_ne!(named, other);
    scene.prompts.replied(again, &accepted());
    assert_eq!(scene.settle(), cancelled(id));
}

#[test]
fn a_refused_retry_ends_once_no_newer_turn_is_known() {
    let mut scene = Scene::new();
    let id = scene.begin();
    scene.streaming(id);
    let cancel = Uuid::new_v4();
    scene.prompts.cancelling(cancel, &scene.session);
    scene.type_in(None, "someone else's");
    scene.prompts.replied(cancel, &moved());
    let again = Uuid::new_v4();
    scene.prompts.retry(again, &scene.session).unwrap();

    scene.prompts.replied(again, &moved());

    assert_eq!(scene.prompts.retry(Uuid::new_v4(), &scene.session), None);
}

#[test]
fn a_cancel_is_not_sent_again_for_a_prompt_sent_after_it_or_after_another_refusal() {
    let mut scene = Scene::new();
    let id = scene.begin();
    scene.streaming(id);
    let cancel = Uuid::new_v4();
    scene.prompts.cancelling(cancel, &scene.session);
    scene.begin();
    scene.type_in(None, "someone else's");
    scene.prompts.replied(cancel, &moved());
    assert_eq!(scene.prompts.retry(Uuid::new_v4(), &scene.session), None);

    let other = Uuid::new_v4();
    scene.prompts.cancelling(other, &scene.session);
    scene.prompts.replied(
        other,
        &Reply::Rejected {
            reason: Rejection::NotWaiting,
        },
    );
    assert_eq!(scene.prompts.retry(Uuid::new_v4(), &scene.session), None);
}
