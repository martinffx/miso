use super::*;
use crate::tool::{GateRequest, ToolApproval, ToolError, ToolResult};
use serde_json::json;

#[test]
fn generic_approval_and_terminal_result_preserve_domain_errors() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();
    let id = session
        .append_provider_tool_call("provider", "call", "runtime_action", "{}")
        .unwrap();
    let mut request = GateRequest::new(json!({"resolved":true}));
    request.approval = Some(ToolApproval {
        title: "Review runtime action".into(),
        details: json!({"resource":"record"}),
    });
    session.prepare_provider_tool(id, request).unwrap();
    session.approve_provider_tool(id).unwrap();
    session.start_provider_tool_item(id).unwrap();
    let result =
        ToolResult::from_execution(Err(ToolError::failure("service_busy", "try later")), true);
    session.settle_provider_tool(id, result.clone()).unwrap();
    assert_eq!(
        session.provider_tool_item(id).unwrap().result(),
        Some(&result)
    );
    assert!(session.settle_provider_tool(id, result).is_err());
}

#[test]
fn generic_settlement_rejects_invalid_transitions_and_payloads_atomically() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();
    let id = session
        .append_provider_tool_call("p", "c", "runtime", "{}")
        .unwrap();
    let before = session.clone();
    assert!(
        session
            .settle_provider_tool(
                id,
                ToolResult::from_execution(Err(ToolError::denied("no")), false)
            )
            .is_err()
    );
    assert_eq!(session, before);
    session
        .prepare_provider_tool(id, GateRequest::new(json!({})))
        .unwrap();
    session.start_provider_tool_item(id).unwrap();
    let before = session.clone();
    assert!(
        session
            .settle_provider_tool(
                id,
                ToolResult::from_execution(Err(ToolError::cancelled()), false)
            )
            .is_err()
    );
    assert_eq!(session, before);
}

/// Approval facts that don't fit a tool item's status are rejected when the
/// record is parsed, not later by `Session::validate`.
#[test]
fn malformed_approval_facts_are_rejected_at_the_parse_boundary() {
    let denied = json!({"status":"denied","output":null,"code":null,"message":"no"});
    let completed = json!({"status":"completed","output":{"text":"ok"},"code":null,"message":null});
    let approval = json!({"title":"approve","details":{}});
    let record = |status: &str,
                  output: serde_json::Value,
                  canonical: serde_json::Value,
                  approval: serde_json::Value,
                  provider: bool| {
        json!({
            "format": "miso-tool-v1",
            "canonical_arguments": canonical,
            "approval": approval,
            "id": Uuid::new_v4(),
            "provider_item_id": provider.then_some("p"),
            "call_id": provider.then_some("c"),
            "name": "runtime",
            "status": status,
            "input": "{}",
            "output": output,
        })
    };
    let null = serde_json::Value::Null;
    let args = json!({});
    let rejected = [
        // Approval-gated statuses need both the approval and canonical arguments.
        record(
            "AwaitingApproval",
            null.clone(),
            args.clone(),
            null.clone(),
            true,
        ),
        record(
            "AwaitingApproval",
            null.clone(),
            null.clone(),
            approval.clone(),
            true,
        ),
        record(
            "AwaitingApproval",
            null.clone(),
            null.clone(),
            null.clone(),
            false,
        ),
        record("Approved", null.clone(), args.clone(), null.clone(), true),
        record(
            "Approved",
            null.clone(),
            null.clone(),
            approval.clone(),
            true,
        ),
        record("Denied", denied.clone(), args.clone(), null.clone(), true),
        record(
            "Denied",
            denied.clone(),
            null.clone(),
            approval.clone(),
            true,
        ),
        // An approval never exists without canonical arguments.
        record(
            "Running",
            null.clone(),
            null.clone(),
            approval.clone(),
            false,
        ),
        record(
            "Pending",
            null.clone(),
            null.clone(),
            approval.clone(),
            false,
        ),
        // A provider call needs canonical arguments once it runs or completes.
        record("Running", null.clone(), null.clone(), null.clone(), true),
        record(
            "Completed",
            completed.clone(),
            null.clone(),
            null.clone(),
            true,
        ),
    ];
    for (index, raw) in rejected.into_iter().enumerate() {
        assert!(
            serde_json::from_value::<ToolItem>(raw).is_err(),
            "malformed record {index} was accepted"
        );
    }
    let accepted = [
        record(
            "AwaitingApproval",
            null.clone(),
            args.clone(),
            approval.clone(),
            true,
        ),
        record("Denied", denied, args.clone(), approval, true),
        record("Running", null.clone(), args.clone(), null.clone(), true),
        record("Running", null.clone(), null.clone(), null.clone(), false),
        record("Completed", completed, null.clone(), null, false),
    ];
    for (index, raw) in accepted.into_iter().enumerate() {
        assert!(
            serde_json::from_value::<ToolItem>(raw).is_ok(),
            "well-formed record {index} was rejected"
        );
    }
}

#[test]
fn provider_transitions_cannot_reach_a_state_missing_approval_facts() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();
    let id = session
        .append_provider_tool_call("p", "c", "runtime", "{}")
        .unwrap();
    // Unprepared: cannot be approved, started, or denied.
    assert!(session.approve_provider_tool(id).is_err());
    assert!(session.start_provider_tool_item(id).is_err());
    assert!(
        session
            .settle_provider_tool(
                id,
                ToolResult::from_execution(Err(ToolError::denied("no")), false)
            )
            .is_err()
    );
    session.assert_round_trips_for_test();
}

// `contradictory_terminal_result_fields_are_rejected_atomically` used to
// construct a `ToolResult { status, output, code, message }` with a status
// that disagreed with its output/code/message combination and assert that
// `settle_provider_tool` rejected it. `ToolResult` becoming an outcome enum
// (miso-0ff.20) makes that combination impossible to construct in the first
// place — there is no longer a struct literal with independently settable
// fields. The equivalent coverage now lives at the parse boundary:
// `tool::protocol::tests::malformed_raw_shapes_are_rejected_at_the_parse_boundary`.

#[test]
fn tool_records_require_the_new_format_even_when_unfinished() {
    let record = json!({"id":Uuid::new_v4(),"provider_item_id":"p","call_id":"c","name":"read","status":"Pending","input":"{}","output":null});
    let error = serde_json::from_value::<ToolItem>(record).unwrap_err();
    assert!(error.to_string().contains("format"));
}
