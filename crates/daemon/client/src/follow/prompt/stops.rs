//! How a prompt ends when its work was stopped: by a Cancel, by a failure, or by steering.

use uuid::Uuid;

use super::tests::{Scene, accepted, completed, failed, finished, push_result};
use super::*;
use miso_core::protocol::PreparationFailureReason;
use miso_core::types::event::{Rejection, SessionDraft};
use miso_core::types::{InterruptCause, ItemId, LiveChange, RunOutcome};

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

    /// The Cancel of `request` interrupts the turn; with none, its stream failed.
    fn interrupt(&mut self, request: Option<RequestId>) {
        let cause = match request {
            Some(_) => InterruptCause::UserStop,
            None => InterruptCause::ProviderFailure,
        };
        self.commit(request, |draft| {
            draft.apply_certain_decider(|s| s.interrupt_assistant_turn(cause));
        });
    }

    /// A turn of `request`, taken up and streaming.
    fn streaming(&mut self, request: RequestId) -> TurnId {
        let turn = self.type_in(Some(request), "go");
        self.take_up(turn);
        self.start_reply();
        turn
    }

    /// A call of the open turn waits for the user, so the turn waits for the model: only a
    /// decision or steering ends it from here, never a Cancel, which finds work to cancel.
    fn waiting_call(&mut self) -> ItemId {
        let mut call = None;
        self.commit(None, |draft| {
            let id = draft
                .apply_decider(|s| {
                    s.append_provider_tool_call("fc_1", "call_1", "shell", r#"{"command":"pwd"}"#)
                })
                .unwrap();
            let approval = miso_core::tool::ApprovalRequest {
                subject: miso_core::tool::ApprovalSubject::Other,
                title: "Run shell command".into(),
                details: serde_json::json!({}),
            };
            let mut gate = miso_core::tool::GateRequest::new(serde_json::json!({"command": "pwd"}));
            gate.approval = Some(approval);
            draft
                .apply_decider(|s| s.prepare_provider_tool(id, gate))
                .unwrap();
            draft.apply_certain_decider(Session::await_tool_response);
            call = Some(id);
        });
        call.unwrap()
    }

    /// A decision of `request` denies the waiting `call`, and with a prompt queued the same
    /// commit ends the turn, as the loop writes it.
    fn deny_and_steer(&mut self, call: ItemId, request: RequestId) {
        self.commit(Some(request), |draft| {
            let denied = miso_core::tool::ToolResult::from_execution(
                Err(miso_core::tool::ToolError::denied("denied by user")),
                false,
            );
            draft
                .apply_decider(|s| s.settle_provider_tool(call, denied))
                .unwrap();
            draft.apply_certain_decider(|s| s.interrupt_assistant_turn(InterruptCause::Steering));
        });
    }

    /// The Daemon reports `error`, as it does right after the commit that stopped the turn.
    fn fail_with(&mut self, message: &str) {
        let error = AgentError::Other(message.into());
        self.session.live_mut().set_error(error.clone());
        self.prompts.errored(&error, &self.session);
    }
}

// ---- the outcome of the last Assistant Turn

#[test]
fn a_later_failure_is_not_the_earlier_cancel() {
    let mut scene = Scene::new();
    let first = scene.begin();
    let second = scene.begin();
    scene.streaming(first);
    let call = scene.waiting_call();
    let steering = scene.type_in(Some(second), "also lint");
    scene.deny_and_steer(call, Uuid::new_v4());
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

// ---- our Cancel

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

// ---- a stop after steering

#[test]
fn a_stop_before_the_steered_reply_begins_is_a_cancel() {
    // A stop lifts nothing; leaving Plan Mode lifts it in the request's own commit.
    for lifted in [false, true] {
        let mut scene = Scene::new();
        let id = scene.begin();
        scene.streaming(id);
        let queued = scene.type_in(None, "also lint");
        scene.commit(Some(Uuid::new_v4()), |draft| {
            draft.apply_certain_decider(|s| s.interrupt_assistant_turn(InterruptCause::Steering));
        });
        scene.submit(queued);
        scene.commit(None, |draft| {
            draft.apply_certain_decider(Session::record_stop);
        });
        scene.commit(Some(Uuid::new_v4()), |draft| {
            draft.apply_certain_decider(Session::restore_unsent_user_turns);
            if lifted {
                draft.apply_certain_decider(Session::lift_stop);
            }
        });

        assert_eq!(scene.settle(), cancelled(id), "lifted: {lifted}");
    }
}

#[test]
fn a_stop_after_steering_that_a_lag_hid_is_a_cancel() {
    let mut scene = Scene::new();
    let id = scene.begin();
    scene.streaming(id);
    scene.commit(Some(Uuid::new_v4()), |draft| {
        draft.apply_certain_decider(|s| s.interrupt_assistant_turn(InterruptCause::Steering));
    });
    let mut draft = SessionDraft::new(scene.session.clone());
    draft.apply_certain_decider(Session::record_stop);
    let (stopped, _, _) = draft.into_parts();

    scene
        .prompts
        .snapshotted(&scene.session, &stopped, 9, RootLoop::Same);
    scene.session = stopped;

    assert_eq!(scene.settle(), cancelled(id));
}

/// As `/reload` ends a turn when it leaves Plan Mode.
#[test]
fn a_user_stop_with_no_request_behind_it_is_a_cancel() {
    let mut scene = Scene::new();
    let id = scene.begin();
    scene.streaming(id);
    scene.commit(None, |draft| {
        draft.apply_certain_decider(|s| s.interrupt_assistant_turn(InterruptCause::UserStop));
    });

    assert_eq!(scene.settle(), cancelled(id));
}

// ---- a turn that falls back to the queue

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

    let failure = miso_core::protocol::PreparationFailure {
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

#[test]
fn a_ready_turn_and_a_submitting_turn_another_client_took_back_are_cancelled() {
    let mut scene = Scene::new();
    let first = scene.begin();
    let second = scene.begin();
    let a = scene.type_in(Some(first), "one");
    scene.submit(a);
    let b = scene.type_in(Some(second), "two");
    scene.commit(None, |draft| {
        draft.apply_decider(|s| s.mark_user_turn_ready(b)).unwrap();
    });
    scene.commit(Some(Uuid::new_v4()), |draft| {
        draft.apply_certain_decider(Session::restore_unsent_user_turns);
    });

    assert_eq!(
        scene.settle(),
        vec![(first, Answer::Cancelled), (second, Answer::Cancelled)]
    );
}

// ---- restorations

#[test]
fn a_restoration_that_holds_only_our_items_is_acknowledged_once_the_root_has_a_turn() {
    let mut scene = Scene::new();
    let id = scene.begin();
    let turn = scene.type_in(Some(id), "mine");
    scene.commit(Some(Uuid::new_v4()), |draft| {
        draft.apply_decider(|s| s.reject_user_turn(turn)).unwrap();
    });
    assert!(
        scene.prompts.acknowledgeable(&scene.session).is_empty(),
        "the last one of a root with no turns deletes its log, which closes the Session"
    );

    scene.type_in(None, "next");

    assert_eq!(scene.prompts.acknowledgeable(&scene.session), vec![turn]);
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

// ---- a Cancel the Daemon refused

#[test]
fn a_cancel_is_not_sent_again_after_a_refusal_other_than_the_turn_having_moved() {
    let mut scene = Scene::new();
    let id = scene.begin();
    scene.streaming(id);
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
