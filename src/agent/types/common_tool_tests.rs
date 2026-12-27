use super::tool_item::ToolItemLifecycle;
use super::*;
use crate::miso_core::tool::{ApprovalRequest, GateRequest, ToolError, ToolResult};
use serde_json::json;

#[test]
fn generic_approval_and_terminal_result_preserve_domain_errors() {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let id = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("provider", "call", "runtime_action", "{}")
    })
    .unwrap();
    let mut request = GateRequest::new(json!({"resolved":true}));
    request.approval = Some(ApprovalRequest {
        subject: crate::miso_core::tool::ApprovalSubject::Other,
        title: "Review runtime action".into(),
        details: json!({"resource":"record"}),
    });
    apply_decider(&mut session, |s| s.prepare_provider_tool(id, request)).unwrap();
    apply_decider(&mut session, |s| {
        s.approve_provider_tool(id, Approver::Auto)
    })
    .unwrap();
    apply_decider(&mut session, |s| s.start_provider_tool_item(id)).unwrap();
    let result =
        ToolResult::from_execution(Err(ToolError::failure("service_busy", "try later")), true);
    apply_decider(&mut session, |s| s.settle_provider_tool(id, result.clone())).unwrap();
    assert_eq!(
        session.provider_tool_item(id).unwrap().result(),
        Some(&result)
    );
    assert!(apply_decider(&mut session, |s| s.settle_provider_tool(id, result)).is_err());
}

#[test]
fn generic_settlement_rejects_invalid_transitions_and_payloads_atomically() {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let id = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("p", "c", "runtime", "{}")
    })
    .unwrap();
    let before = session.clone();
    assert!(
        apply_decider(&mut session, |s| s.settle_provider_tool(
            id,
            ToolResult::from_execution(Err(ToolError::denied("no")), false)
        ))
        .is_err()
    );
    assert_eq!(session, before);
    apply_decider(&mut session, |s| {
        s.prepare_provider_tool(id, GateRequest::new(json!({})))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.start_provider_tool_item(id)).unwrap();
    let before = session.clone();
    assert!(
        apply_decider(&mut session, |s| s.settle_provider_tool(
            id,
            ToolResult::from_execution(Err(ToolError::cancelled()), false)
        ))
        .is_err()
    );
    assert_eq!(session, before);
}

/// A session with one provider tool item in an open assistant turn, as JSON
/// whose `lifecycle` the caller replaces.
fn session_json_with_lifecycle(lifecycle: serde_json::Value) -> serde_json::Value {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    apply_decider(&mut session, |s| {
        s.append_provider_tool_call("p", "c", "runtime", "{}")
    })
    .unwrap();
    let mut value = serde_json::to_value(&session).unwrap();
    value["turns"][0]["Assistant"]["items"][0]["Tool"]["lifecycle"] = json!({"Exec": lifecycle});
    value
}

fn completed_settlement(preparation: serde_json::Value) -> serde_json::Value {
    json!({"Settled": {
        "result": {"status": "completed", "output": {"text": "ok"}},
        "clearance": {"Ungated": preparation},
    }})
}

fn denied_settlement(clearance: serde_json::Value) -> serde_json::Value {
    json!({"Settled": {
        "result": {"status": "denied", "message": "no"},
        "clearance": clearance,
    }})
}

fn gated() -> serde_json::Value {
    json!({"arguments": {}, "approval": {"title": "approve", "details": {}}})
}

/// The two rules derived deserialization cannot express are enforced when a
/// stored session is parsed.
#[test]
fn a_provider_call_that_ran_without_canonical_arguments_is_rejected_at_parse() {
    for lifecycle in [
        completed_settlement(json!("Unprepared")),
        json!({"Settled": {
            "result": {"status": "interrupted"},
            "clearance": {"Ungated": "Unprepared"},
        }}),
    ] {
        let error = Session::from_value_for_test(session_json_with_lifecycle(lifecycle.clone()))
            .expect_err(&format!("{lifecycle} was accepted"));
        assert!(error.contains("canonical arguments"), "{error}");
    }
    for lifecycle in [
        json!({"Running": {"Ungated": {}}}),
        completed_settlement(json!({"Prepared": {}})),
        // Not every status needs the facts: a pending call has none yet.
        json!({"Pending": "Unprepared"}),
    ] {
        Session::from_value_for_test(session_json_with_lifecycle(lifecycle.clone()))
            .unwrap_or_else(|error| panic!("{lifecycle} was rejected: {error}"));
    }
}

#[test]
fn a_denied_result_without_a_denial_clearance_is_rejected_at_parse() {
    for clearance in [
        json!({"Ungated": "Unprepared"}),
        json!({"Ungated": {"Prepared": {}}}),
        json!({"Unanswered": gated()}),
    ] {
        let lifecycle = denied_settlement(clearance);
        let error = Session::from_value_for_test(session_json_with_lifecycle(lifecycle.clone()))
            .expect_err(&format!("{lifecycle} was accepted"));
        assert!(
            error.contains("denied call needs an approval gate"),
            "{error}"
        );
    }
    Session::from_value_for_test(session_json_with_lifecycle(denied_settlement(
        json!({"Denied": gated()}),
    )))
    .unwrap();
}

#[test]
fn a_call_that_never_left_its_prompt_can_only_be_cancelled_or_failed() {
    let settled = |result: serde_json::Value| json!({"Settled": {"result": result, "clearance": {"Unanswered": gated()}}});
    for result in [
        json!({"status": "completed", "output": {"text": "ok"}}),
        json!({"status": "interrupted"}),
    ] {
        let lifecycle = settled(result);
        let error = Session::from_value_for_test(session_json_with_lifecycle(lifecycle.clone()))
            .expect_err(&format!("{lifecycle} was accepted"));
        assert!(error.contains("never left its approval prompt"), "{error}");
    }
    for result in [
        json!({"status": "cancelled"}),
        json!({"status": "failed", "code": "x", "message": "y"}),
    ] {
        let lifecycle = settled(result);
        Session::from_value_for_test(session_json_with_lifecycle(lifecycle.clone()))
            .unwrap_or_else(|error| panic!("{lifecycle} was rejected: {error}"));
    }
}

fn session_violating_provider_arguments_rule() -> Session {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let id = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("p", "c", "runtime", "{}")
    })
    .unwrap();
    let Some(Turn::Assistant(assistant)) = session.turns.back_mut().map(Arc::make_mut) else {
        unreachable!()
    };
    let Item::Tool(tool) = Arc::make_mut(&mut assistant.items_mut_for_test()[0]) else {
        unreachable!()
    };
    assert_eq!(tool.id, id);
    // Completed without ever being prepared: no canonical arguments.
    tool.lifecycle = ToolItemLifecycle::pending()
        .settled(ToolResult::Completed {
            output: "ok".into(),
        })
        .unwrap()
        .into();
    session
}

fn session_violating_denied_gate_rule() -> Session {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    apply_decider(&mut session, |s| {
        s.append_provider_tool_call("p", "c", "runtime", "{}")
    })
    .unwrap();
    let Some(Turn::Assistant(assistant)) = session.turns.back_mut().map(Arc::make_mut) else {
        unreachable!()
    };
    let Item::Tool(tool) = Arc::make_mut(&mut assistant.items_mut_for_test()[0]) else {
        unreachable!()
    };
    tool.lifecycle = ToolItemLifecycle::ungated_denial_for_test().into();
    session
}

#[test]
#[should_panic(expected = "session violates an invariant")]
fn debug_assert_valid_catches_a_provider_call_that_ran_without_arguments() {
    session_violating_provider_arguments_rule().debug_assert_valid();
}

#[test]
#[should_panic(expected = "session violates an invariant")]
fn debug_assert_valid_catches_a_denied_result_without_a_gate() {
    session_violating_denied_gate_rule().debug_assert_valid();
}

/// Shapes the lifecycle types make impossible are rejected by derive alone.
#[test]
fn a_gated_lifecycle_without_its_approval_is_rejected_at_parse() {
    let error = Session::from_value_for_test(session_json_with_lifecycle(
        json!({"AwaitingApproval": {"arguments": {}}}),
    ))
    .unwrap_err();
    assert!(error.contains("approval"), "{error}");
}

#[test]
fn provider_transitions_cannot_reach_a_state_missing_approval_facts() {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let id = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("p", "c", "runtime", "{}")
    })
    .unwrap();
    // Unprepared: cannot be approved, started, or denied.
    assert!(
        apply_decider(&mut session, |s| s
            .approve_provider_tool(id, Approver::Auto))
        .is_err()
    );
    assert!(apply_decider(&mut session, |s| s.start_provider_tool_item(id)).is_err());
    assert!(
        apply_decider(&mut session, |s| s.settle_provider_tool(
            id,
            ToolResult::from_execution(Err(ToolError::denied("no")), false)
        ))
        .is_err()
    );
    session.assert_round_trips_for_test();
}

#[test]
fn tool_items_reject_unknown_keys_and_empty_correlation_ids() {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    apply_decider(&mut session, |s| {
        s.append_provider_tool_call("p", "c", "read", "{}")
    })
    .unwrap();
    let item = serde_json::to_value(&session).unwrap()["turns"][0]["Assistant"]["items"][0]["Tool"]
        .clone();
    serde_json::from_value::<ToolItem>(item.clone()).unwrap();

    // A key from the removed per-item format is not silently ignored.
    let mut with_format = item.clone();
    with_format["format"] = json!("miso-tool-v1");
    let error = serde_json::from_value::<ToolItem>(with_format).unwrap_err();
    assert!(
        error.to_string().contains("unknown field `format`"),
        "{error}"
    );

    for (key, origin) in [
        (
            "call_id",
            json!({"kind": "provider", "provider_item_id": "p", "call_id": ""}),
        ),
        (
            "provider_item_id",
            json!({"kind": "provider", "provider_item_id": "", "call_id": "c"}),
        ),
        ("call_id", json!({"kind": "user_context", "call_id": ""})),
    ] {
        let mut empty = item.clone();
        empty["origin"] = origin;
        let error = serde_json::from_value::<ToolItem>(empty).unwrap_err();
        assert!(
            error
                .to_string()
                .contains(&format!("{key} is present but empty")),
            "{error}"
        );
    }

    let mut foreign_origin_key = item;
    foreign_origin_key["origin"]["extra"] = json!(true);
    assert!(serde_json::from_value::<ToolItem>(foreign_origin_key).is_err());
}

#[test]
fn complete_tool_item_refuses_a_provider_call_that_was_never_prepared() {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let id = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("fc_1", "call_1", "read", "{}")
    })
    .unwrap();
    apply_certain_decider(&mut session, |s| s.await_tool_response());
    let before = session.clone();

    let result = apply_decider(&mut session, |s| {
        s.complete_tool_item(id, UserMessage::new("done"))
    });

    assert_eq!(result, Err(ToolItemUpdateError::InvalidToolStatus));
    assert_eq!(session, before);
    session.assert_round_trips_for_test();

    apply_decider(&mut session, |s| {
        s.prepare_provider_tool(id, GateRequest::new(json!({})))
    })
    .unwrap();
    apply_decider(&mut session, |s| {
        s.complete_tool_item(id, UserMessage::new("done"))
    })
    .unwrap();
    session.assert_round_trips_for_test();
}

#[test]
fn only_a_call_waiting_for_a_decision_can_be_approved() {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let id = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("provider", "call", "runtime_action", "{}")
    })
    .unwrap();
    let mut request = GateRequest::new(json!({"resolved": true}));
    request.approval = Some(ApprovalRequest {
        subject: crate::miso_core::tool::ApprovalSubject::Other,
        title: "Review runtime action".into(),
        details: json!({"resource": "record"}),
    });
    apply_decider(&mut session, |s| s.prepare_provider_tool(id, request)).unwrap();
    apply_decider(&mut session, |s| {
        s.approve_provider_tool(id, Approver::Auto)
    })
    .unwrap();
    let approved = session.clone();

    // The loop filters decisions to waiting calls, so a second approval is refused and changes
    // nothing.
    assert!(
        apply_decider(&mut session, |s| s
            .approve_provider_tool(id, Approver::Auto))
        .is_err()
    );
    assert_eq!(session, approved);
    session.assert_round_trips_for_test();

    // Nor does a running call become approvable.
    apply_decider(&mut session, |s| s.start_provider_tool_item(id)).unwrap();
    assert!(
        apply_decider(&mut session, |s| s
            .approve_provider_tool(id, Approver::Auto))
        .is_err()
    );
}

/// A session with one provider `question` call, as JSON whose `lifecycle` the caller replaces.
fn question_session_json_with_lifecycle(lifecycle: serde_json::Value) -> serde_json::Value {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    apply_decider(&mut session, |s| {
        s.append_provider_tool_call("p", "c", "question", "{}")
    })
    .unwrap();
    let mut value = serde_json::to_value(&session).unwrap();
    value["turns"][0]["Assistant"]["items"][0]["Tool"]["lifecycle"] = lifecycle;
    value
}

#[test]
fn a_question_result_that_contradicts_its_lifecycle_is_rejected_at_parse() {
    let completed = json!({"status": "completed", "output": {"text": "ok"}});
    let failed = json!({"status": "failed", "code": "x", "message": "y"});
    let interrupted = json!({"status": "interrupted"});
    for lifecycle in [
        json!({"Question": {"Answered": failed}}),
        json!({"Question": {"Answered": interrupted}}),
        json!({"Question": {"Withdrawn": completed}}),
    ] {
        let value = question_session_json_with_lifecycle(lifecycle.clone());
        assert!(
            Session::from_value_for_test(value).is_err(),
            "{lifecycle} was accepted"
        );
    }
    for lifecycle in [
        json!({"Question": "Asked"}),
        json!({"Question": {"Answered": completed}}),
        json!({"Question": {"Withdrawn": interrupted}}),
    ] {
        Session::from_value_for_test(question_session_json_with_lifecycle(lifecycle.clone()))
            .unwrap_or_else(|error| panic!("{lifecycle} was rejected: {error}"));
    }
}
