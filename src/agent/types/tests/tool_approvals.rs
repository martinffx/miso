use super::*;

#[test]
fn awaiting_approvals_waits_for_the_whole_response_to_be_prepared() {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let first = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("fc_1", "call_1", "shell", r#"{"command":"pwd"}"#)
    })
    .unwrap();
    let second = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("fc_2", "call_2", "shell", r#"{"command":"pwd"}"#)
    })
    .unwrap();
    apply_decider(&mut session, |s| {
        s.prepare_provider_tool(first, gate_request())
    })
    .unwrap();

    // Still streaming: nothing is offered for decision.
    assert!(session.awaiting_approvals().is_empty());

    // The response is complete but the second call is not prepared yet.
    assert!(apply_certain_decider(&mut session, |s| s.await_tool_response()));
    assert!(session.awaiting_approvals().is_empty());

    // A call that finishes preparing late appears, in call order.
    apply_decider(&mut session, |s| {
        s.prepare_provider_tool(second, gate_request())
    })
    .unwrap();
    let ids: Vec<_> = session
        .awaiting_approvals()
        .iter()
        .map(|t| t.id())
        .collect();
    assert_eq!(ids, vec![first, second]);

    // A decided call leaves the list.
    apply_decider(&mut session, |s| {
        s.approve_provider_tool(first, Approver::Auto)
    })
    .unwrap();
    let ids: Vec<_> = session
        .awaiting_approvals()
        .iter()
        .map(|t| t.id())
        .collect();
    assert_eq!(ids, vec![second]);
}

#[test]
fn begin_review_and_escalate_review_deciders_enforce_review_state_machine() {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let shell_id = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("fc_1", "call_1", "shell", r#"{"command":"pwd"}"#)
    })
    .unwrap();
    let pending_id = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("fc_2", "call_2", "shell", r#"{"command":"ls"}"#)
    })
    .unwrap();
    let question_id = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("fc_q", "call_q", "question", QUESTION_INPUT)
    })
    .unwrap();

    // Non-waiting and question calls cannot begin or escalate review.
    assert!(apply_decider(&mut session, |s| s.begin_review(pending_id)).is_err());
    assert!(
        apply_decider(&mut session, |s| {
            s.escalate_review(pending_id, ReviewReason::parse("why").unwrap())
        })
        .is_err()
    );
    apply_decider(&mut session, |s| s.ask_provider_question(question_id)).unwrap();
    assert!(apply_decider(&mut session, |s| s.begin_review(question_id)).is_err());
    assert!(
        apply_decider(&mut session, |s| {
            s.escalate_review(question_id, ReviewReason::parse("why").unwrap())
        })
        .is_err()
    );
    assert!(apply_decider(&mut session, |s| s.begin_review(Uuid::new_v4())).is_err());

    apply_decider(&mut session, |s| {
        s.prepare_provider_tool(shell_id, gate_request())
    })
    .unwrap();
    assert_eq!(
        session.provider_tool_item(shell_id).unwrap().review(),
        Some(&GateReview::Manual)
    );
    // Cannot escalate directly from Manual.
    let reason = ReviewReason::parse("needs human check").unwrap();
    assert!(
        apply_decider(&mut session, |s| s
            .escalate_review(shell_id, reason.clone()))
        .is_err()
    );

    // Manual -> Reviewing.
    apply_decider(&mut session, |s| s.begin_review(shell_id)).unwrap();
    let tool = session.provider_tool_item(shell_id).unwrap();
    assert_eq!(tool.review(), Some(&GateReview::Reviewing));
    assert!(tool.is_reviewing());
    // Refused when already Reviewing.
    assert!(apply_decider(&mut session, |s| s.begin_review(shell_id)).is_err());

    // Reviewing -> Escalated.
    apply_decider(&mut session, |s| {
        s.escalate_review(shell_id, reason.clone())
    })
    .unwrap();
    let tool = session.provider_tool_item(shell_id).unwrap();
    assert_eq!(tool.review(), Some(&GateReview::Escalated(reason.clone())));
    assert!(!tool.is_reviewing());
    // Refused from Escalated.
    assert!(apply_decider(&mut session, |s| s.begin_review(shell_id)).is_err());
    assert!(apply_decider(&mut session, |s| s.escalate_review(shell_id, reason)).is_err());
}

#[test]
fn gated_calls_includes_all_waiting_calls_while_awaiting_approvals_excludes_reviewing() {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let first = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("fc_1", "call_1", "shell", r#"{"command":"pwd"}"#)
    })
    .unwrap();
    let second = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("fc_2", "call_2", "shell", r#"{"command":"ls"}"#)
    })
    .unwrap();
    let third = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("fc_3", "call_3", "shell", r#"{"command":"id"}"#)
    })
    .unwrap();
    for id in [first, second, third] {
        apply_decider(&mut session, |s| {
            s.prepare_provider_tool(id, gate_request())
        })
        .unwrap();
    }
    assert!(apply_certain_decider(&mut session, |s| s.await_tool_response()));

    // second -> Reviewing; third -> Escalated; first remains Manual.
    apply_decider(&mut session, |s| s.begin_review(second)).unwrap();
    apply_decider(&mut session, |s| s.begin_review(third)).unwrap();
    apply_decider(&mut session, |s| {
        s.escalate_review(third, ReviewReason::parse("check id").unwrap())
    })
    .unwrap();

    let gated_ids: Vec<_> = session.gated_calls().iter().map(|t| t.id()).collect();
    assert_eq!(gated_ids, vec![first, second, third]);

    let prompt_ids: Vec<_> = session
        .awaiting_approvals()
        .iter()
        .map(|t| t.id())
        .collect();
    assert_eq!(prompt_ids, vec![first, third]);

    // Approving a Reviewing call or denying an Escalated call drops the review.
    apply_decider(&mut session, |s| {
        s.approve_provider_tool(second, Approver::Model)
    })
    .unwrap();
    assert_eq!(session.provider_tool_item(second).unwrap().review(), None);

    let denied = crate::miso_core::tool::ToolResult::from_execution(
        Err(crate::miso_core::tool::ToolError::denied("no")),
        false,
    );
    apply_decider(&mut session, |s| s.settle_provider_tool(third, denied)).unwrap();
    assert_eq!(session.provider_tool_item(third).unwrap().review(), None);

    let remaining_gated: Vec<_> = session.gated_calls().iter().map(|t| t.id()).collect();
    let remaining_prompt: Vec<_> = session
        .awaiting_approvals()
        .iter()
        .map(|t| t.id())
        .collect();
    assert_eq!(remaining_gated, vec![first]);
    assert_eq!(remaining_prompt, vec![first]);
}

#[test]
fn session_saved_with_reviewing_call_recovers_as_cancelled_unanswered() {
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
    assert!(apply_certain_decider(&mut session, |s| s.await_tool_response()));
    apply_decider(&mut session, |s| s.begin_review(id)).unwrap();

    let saved = session.durable_value().unwrap();
    let mut restored = Session::from_value_for_test(saved).unwrap();
    assert_eq!(
        restored.provider_tool_item(id).unwrap().review(),
        Some(&GateReview::Reviewing)
    );

    assert!(apply_certain_decider(&mut restored, |s| {
        s.recover_open_tool_response_turns()
    }));
    let tool = restored.provider_tool_item(id).unwrap();
    assert_eq!(tool.status(), ToolItemStatus::Cancelled);
    assert_eq!(tool.review(), None);

    let recovered_json = serde_json::to_string(tool).unwrap();
    assert!(recovered_json.contains("Unanswered"), "{recovered_json}");
    assert!(!recovered_json.contains("Approved"), "{recovered_json}");
}

#[test]
fn is_executing_counts_reviewing_as_executing_but_not_manual_or_escalated() {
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
    assert!(apply_certain_decider(&mut session, |s| s.await_tool_response()));

    // Manual waiting call is parked, not executing.
    assert!(!session.is_executing());

    // Reviewing counts as executing.
    apply_decider(&mut session, |s| s.begin_review(id)).unwrap();
    assert!(session.is_executing());

    // Escalated is parked on the user again, not executing.
    apply_decider(&mut session, |s| {
        s.escalate_review(id, ReviewReason::parse("needs user").unwrap())
    })
    .unwrap();
    assert!(!session.is_executing());
}
