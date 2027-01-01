//! A Delegated Result that steers the turn in progress: where the turn is cut, where the result and
//! the turns around it sit, and what the Session says about itself meanwhile.
use super::*;
use crate::projection::{PromptTurn, prompt_turns_for_pending_call};
use crate::turn::{SessionTurn, TurnSummary};
use crate::types::draft_turns::Settled;
use crate::types::event::SessionDraft;
use crate::types::event::SessionEvent;

fn result_of(parent: &Session, outcome: RunOutcome) -> Session {
    let metadata = DelegationMetadata::new(
        parent.id(),
        "spawn".into(),
        "general".into(),
        None,
        DelegatedAssignment {
            provenance: AssignmentProvenance::DelegatingAssistant,
            text: "Inspect".into(),
        },
        "Inspection".into(),
    );
    Session::delegated(Default::default(), metadata.settled(outcome))
}

fn completed(response: &str) -> RunOutcome {
    RunOutcome::Completed {
        response: response.into(),
    }
}

fn cancelled(response: &str) -> RunOutcome {
    RunOutcome::Cancelled {
        incomplete_response: response.into(),
    }
}

fn import(draft: &mut SessionDraft, outcome: RunOutcome) {
    let child = result_of(draft.session(), outcome);
    assert!(draft.apply_certain_decider(|s| s.import_child_result(&child)));
}

/// A response that ended with one `shell` call, waiting for approval or running.
fn call_waiting(draft: &mut SessionDraft, call: &str, approval: bool) -> ItemId {
    let arguments = serde_json::json!({ "command": "true" });
    let id = draft
        .apply_decider(|s| {
            s.append_provider_tool_call(
                format!("fc_{call}"),
                format!("call_{call}"),
                "shell",
                arguments.to_string(),
            )
        })
        .unwrap();
    let request = crate::tool::GateRequest {
        arguments: arguments.clone(),
        approval: approval.then(|| crate::tool::ApprovalRequest {
            subject: crate::tool::ApprovalSubject::Other,
            title: "approve".into(),
            details: arguments,
        }),
        exclusive_resource: None,
    };
    draft
        .apply_decider(|s| s.prepare_provider_tool(id, request))
        .unwrap();
    if !approval {
        draft
            .apply_decider(|s| s.start_provider_tool_item(id))
            .unwrap();
    }
    id
}

fn finish_call(draft: &mut SessionDraft, id: ItemId) {
    let output = crate::tool::ToolOutput::from("done");
    let result = crate::tool::ToolResult::from_execution(Ok(output), false);
    draft
        .apply_decider(|s| s.settle_provider_tool(id, result))
        .unwrap();
}

fn awaiting(draft: &mut SessionDraft) {
    draft.apply_certain_decider(Session::await_tool_response);
}

/// An open turn that waits for one running call.
fn running_turn() -> (SessionDraft, ItemId) {
    let mut draft = SessionDraft::new(Session::default());
    draft.start_assistant_turn().unwrap();
    let id = call_waiting(&mut draft, "a", false);
    awaiting(&mut draft);
    (draft, id)
}

fn kinds(session: &Session) -> Vec<&'static str> {
    session
        .turns()
        .iter()
        .map(|turn| match &**turn {
            Turn::User(_) => "user",
            Turn::Assistant(_) => "assistant",
            Turn::DelegatedResult(result) => match result.attribution().delivery {
                ResultDeliveryState::Pending => "pending",
                ResultDeliveryState::Submitting => "submitting",
                ResultDeliveryState::Accepted => "accepted",
                ResultDeliveryState::Interrupted => "interrupted",
            },
            Turn::DelegatedMessage(_) | Turn::Summary(_) => "other",
        })
        .collect()
}

fn cause(session: &Session) -> Option<InterruptCause> {
    session
        .turns()
        .iter()
        .find_map(|turn| turn.as_assistant())
        .and_then(AssistantTurn::interrupt_cause)
}

#[test]
fn a_waiting_result_ends_the_turn_once_its_calls_settle_and_goes_with_the_next_call() {
    for outcome in [completed("answer"), cancelled("answer")] {
        let (mut draft, id) = running_turn();
        import(&mut draft, outcome);
        assert_eq!(
            draft.settle_turn(InterruptCause::Steering),
            Settled::Waiting
        );
        finish_call(&mut draft, id);
        assert_eq!(
            draft.settle_turn(InterruptCause::Steering),
            Settled::Interrupted
        );
        assert_eq!(kinds(draft.session()), ["assistant", "submitting"]);
        assert_eq!(cause(draft.session()), Some(InterruptCause::Steering));

        let prompt = prompt_turns_for_pending_call(draft.session());
        assert!(
            matches!(
                &prompt[..],
                [
                    PromptTurn::ToolCall { .. },
                    PromptTurn::ToolOutput { .. },
                    PromptTurn::User { content },
                ] if content.contains("answer")
            ),
            "{prompt:?}"
        );
    }
}

#[test]
fn an_open_approval_is_waited_for_and_a_streaming_reply_is_not_cut() {
    let mut draft = SessionDraft::new(Session::default());
    draft.start_assistant_turn().unwrap();
    let running = call_waiting(&mut draft, "a", false);
    import(&mut draft, completed("answer"));
    finish_call(&mut draft, running);
    // The stream is still open: the call that settled under it ends nothing.
    assert_eq!(
        draft.settle_turn(InterruptCause::Steering),
        Settled::Waiting
    );
    assert!(draft.session().is_in_flight());

    let gated = call_waiting(&mut draft, "b", true);
    awaiting(&mut draft);
    assert_eq!(
        draft.settle_turn(InterruptCause::Steering),
        Settled::Waiting
    );
    draft
        .apply_decider(|s| {
            s.approve_provider_tool(gated, crate::types::Approver::Manual { note: None })
        })
        .unwrap();
    draft
        .apply_decider(|s| s.start_provider_tool_item(gated))
        .unwrap();
    finish_call(&mut draft, gated);
    assert_eq!(
        draft.settle_turn(InterruptCause::Steering),
        Settled::Interrupted
    );
}

#[test]
fn a_stop_or_a_failure_that_drains_the_calls_is_not_steered_by_a_result() {
    for drain in [
        InterruptCause::UserStop,
        InterruptCause::ProviderFailure,
        InterruptCause::Restart,
    ] {
        let (mut draft, id) = running_turn();
        import(&mut draft, completed("answer"));
        finish_call(&mut draft, id);
        assert_eq!(draft.settle_turn(drain), Settled::Continue, "{drain:?}");
        assert_eq!(kinds(draft.session()), ["assistant", "pending"]);
    }
}

#[test]
fn a_result_that_arrives_before_the_reply_begins_stays_below_it_and_nothing_moves() {
    let (mut draft, id) = running_turn();
    import(&mut draft, completed("first"));
    finish_call(&mut draft, id);
    draft.settle_turn(InterruptCause::Steering);
    import(&mut draft, completed("second"));
    let logged = draft.session().clone();
    draft
        .accept_submitting_turn_on_first_provider_event()
        .unwrap();
    assert_eq!(
        kinds(draft.session()),
        ["assistant", "accepted", "assistant", "pending"]
    );

    // The reply reaches the log after the result did, and still replays ahead of it.
    let reply = draft.session().finalize_assistant_turn().unwrap();
    let accepted = logged.accept_child_results().events;
    let order = |session: &Session| {
        session
            .turns()
            .iter()
            .map(|turn| turn.id())
            .collect::<Vec<_>>()
    };
    let replayed = accepted
        .iter()
        .chain(&reply.events)
        .fold(logged.clone(), |session, event| {
            session.fold(event).unwrap()
        });
    assert_eq!(order(&replayed), order(draft.session()));

    // The call after the reply takes it, where it is.
    let reply_id = draft.session().turns()[2].id();
    draft
        .apply_decider(Session::finalize_assistant_turn)
        .unwrap();
    let decided = draft.session().select_child_results();
    assert!(
        !decided
            .events
            .iter()
            .any(|event| matches!(event, SessionEvent::TurnRemoved { .. })),
        "{:?}",
        decided.events
    );
    draft.apply_certain_decider(Session::select_child_results);
    assert_eq!(draft.session().turns()[2].id(), reply_id);
}

#[test]
fn a_session_steered_by_a_result_is_still_at_work_in_the_same_run() {
    let (mut draft, id) = running_turn();
    let started = SessionTurn::of(draft.session()).current.unwrap().first;
    import(&mut draft, completed("first"));
    finish_call(&mut draft, id);
    draft.settle_turn(InterruptCause::Steering);
    std::thread::sleep(std::time::Duration::from_millis(5));
    import(&mut draft, completed("second"));

    let turn = SessionTurn::of(draft.session());
    assert_eq!(turn.summary, TurnSummary::Streaming);
    assert_eq!(turn.current.map(|run| run.first), Some(started));

    draft
        .accept_submitting_turn_on_first_provider_event()
        .unwrap();
    assert_eq!(
        SessionTurn::of(draft.session())
            .current
            .map(|run| run.first),
        Some(started)
    );

    // A delivery that failed leaves nothing in flight: the turn reads as interrupted.
    let (mut draft, id) = running_turn();
    import(&mut draft, completed("first"));
    finish_call(&mut draft, id);
    draft.settle_turn(InterruptCause::Steering);
    draft.apply_certain_decider(Session::revert_child_results);
    let turn = SessionTurn::of(draft.session());
    assert_eq!(turn.summary, TurnSummary::Interrupted);
    assert_eq!(turn.current, None);
}

fn queue(draft: &mut SessionDraft, status: UserTurnStatus) {
    let finish = |draft: &mut SessionDraft, turn| {
        let result = crate::types::fixture_tool_result(ToolItemStatus::Completed, "ok".into());
        draft
            .apply_decider(|s| s.settle_user_shell_call(turn, result))
            .unwrap();
    };
    let message = |draft: &mut SessionDraft| {
        draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("two")))
            .unwrap()
    };
    match status {
        UserTurnStatus::Pending => {
            message(draft);
        }
        UserTurnStatus::Ready => {
            let id = message(draft);
            draft.apply_decider(|s| s.mark_user_turn_ready(id)).unwrap();
        }
        UserTurnStatus::Materializing => {
            draft.apply_certain_decider(|s| s.begin_user_shell_call("make"));
        }
        UserTurnStatus::Recorded => {
            let (turn, _) = draft.apply_certain_decider(|s| s.begin_user_shell_call("make"));
            finish(draft, turn);
        }
        UserTurnStatus::Submitting | UserTurnStatus::Done => unreachable!("sent with the call"),
    }
}

#[test]
fn a_message_the_call_did_not_take_stays_below_the_reply() {
    for status in [
        UserTurnStatus::Pending,
        UserTurnStatus::Materializing,
        UserTurnStatus::Ready,
        UserTurnStatus::Recorded,
    ] {
        let mut draft = SessionDraft::new(Session::default());
        draft.start_assistant_turn().unwrap();
        draft.apply_certain_decider(|s| s.finalize_assistant_turn().unwrap());
        queue(&mut draft, status);

        draft.start_assistant_turn().unwrap();

        assert_eq!(
            kinds(draft.session()),
            ["assistant", "assistant", "user"],
            "{status:?}"
        );
    }
}

#[test]
fn messages_being_sent_beside_a_result_stay_above_the_reply() {
    let mut draft = SessionDraft::new(Session::default());
    import(&mut draft, completed("answer"));
    draft.apply_certain_decider(Session::select_child_results);
    queue(&mut draft, UserTurnStatus::Ready);
    draft.apply_certain_decider(Session::select_ready_user_turns);

    draft
        .accept_submitting_turn_on_first_provider_event()
        .unwrap();

    assert_eq!(kinds(draft.session()), ["accepted", "user", "assistant"]);
}
