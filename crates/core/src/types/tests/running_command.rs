//! What a restart would kill or lose, which is narrower than `is_executing`.

use super::*;

/// A Session with one `shell` call, prepared and waiting, in a complete response.
fn waiting_call() -> (Session, ItemId) {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let id = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("fc_1", "call_1", "shell", r#"{"command":"pwd"}"#)
    })
    .unwrap();
    apply_decider(&mut session, |s| {
        s.prepare_provider_tool(id, gate_request())
    })
    .unwrap();
    apply_certain_decider(&mut session, |s| s.await_tool_response());
    (session, id)
}

#[test]
fn a_running_call_is_a_running_command() {
    let (mut session, id) = waiting_call();
    apply_decider(&mut session, |s| {
        s.approve_provider_tool(id, Approver::Auto)
    })
    .unwrap();
    apply_decider(&mut session, |s| s.start_provider_tool_item(id)).unwrap();

    assert!(session.is_running_command());
}

#[test]
fn a_call_under_automated_review_is_a_running_command() {
    let (mut session, id) = waiting_call();
    apply_decider(&mut session, |s| s.begin_review(id)).unwrap();

    assert!(session.is_running_command());
}

#[test]
fn a_call_waiting_for_the_users_approval_is_not() {
    let (session, _) = waiting_call();

    assert!(!session.is_running_command());
}

#[test]
fn a_user_shell_call_is_a_running_command() {
    let mut session = Session::default();
    apply_certain_decider(&mut session, |s| s.begin_user_shell_call("sleep 60"));

    assert!(session.is_running_command());
}

#[test]
fn a_prompt_still_being_accepted_is_a_running_command() {
    for status in [
        UserTurnStatus::Pending,
        UserTurnStatus::Materializing,
        UserTurnStatus::Submitting,
    ] {
        let session = Session::with_turns_for_test(vec![user_turn(status)]);

        assert!(session.is_running_command(), "{status:?}");
    }
}

#[test]
fn an_asked_question_is_not_a_running_command_while_or_after_the_response_streams() {
    let (mut session, _) = session_asking(QUESTION_INPUT);
    assert!(!session.is_running_command());

    apply_certain_decider(&mut session, |s| s.await_tool_response());

    assert!(!session.is_running_command());
}

#[test]
fn a_plan_review_is_not_a_running_command() {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let id = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("fc_1", "call_1", "plan", "{}")
    })
    .unwrap();
    apply_decider(&mut session, |s| {
        s.request_plan_review(PlanReview {
            tool_item_id: id,
            review_id: Uuid::new_v4(),
            path: "plan.md".into(),
            markdown: "Plan".into(),
        })
    })
    .unwrap();
    apply_certain_decider(&mut session, |s| s.await_tool_response());

    assert!(!session.is_running_command());
}

#[test]
fn a_streaming_answer_is_not_a_running_command() {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    apply_response_text(&mut session, "answer").unwrap();

    assert!(session.is_executing());
    assert!(!session.is_running_command());
}

#[test]
fn an_idle_session_runs_no_command() {
    assert!(!Session::default().is_running_command());
    for status in [
        UserTurnStatus::Ready,
        UserTurnStatus::Recorded,
        UserTurnStatus::Done,
    ] {
        let session = Session::with_turns_for_test(vec![user_turn(status)]);

        assert!(!session.is_running_command(), "{status:?}");
    }
}

#[test]
fn an_acp_agents_turn_is_a_running_command_until_it_ends() {
    let mut session = Session::default();
    apply_decider(&mut session, |s| {
        s.bind_acp(
            crate::config::ProviderId::new("cursor").unwrap(),
            "external".to_owned().try_into().unwrap(),
        )
    })
    .unwrap();
    assert!(!session.is_running_command());

    apply_start_assistant_turn(&mut session).unwrap();

    assert!(session.is_running_command());
}
