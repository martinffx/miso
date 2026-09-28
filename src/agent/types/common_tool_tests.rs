use super::*;
use crate::tool::{GateRequest, ToolApproval, ToolError, ToolResult};
use serde_json::json;

#[test]
fn generic_approval_and_terminal_result_preserve_domain_errors() {
    let mut session = Session::default();
    session.start_assistant_turn();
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
    session.start_assistant_turn();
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

#[test]
fn malformed_approval_facts_are_rejected() {
    for status in [
        ToolItemStatus::AwaitingApproval,
        ToolItemStatus::Approved,
        ToolItemStatus::Running,
        ToolItemStatus::Denied,
    ] {
        for missing_approval in [false, true] {
            if status == ToolItemStatus::Running && !missing_approval {
                continue;
            }
            let mut session = Session::default();
            session.start_assistant_turn();
            let id = session
                .append_provider_tool_call("p", "c", "runtime", "{}")
                .unwrap();
            let tool = session.provider_tool_item_mut(id).unwrap();
            tool.lifecycle = match status {
                ToolItemStatus::AwaitingApproval => ToolItemLifecycle::AwaitingApproval,
                ToolItemStatus::Approved => ToolItemLifecycle::Approved,
                ToolItemStatus::Running => ToolItemLifecycle::Running,
                ToolItemStatus::Denied => {
                    ToolResult::from_execution(Err(ToolError::denied("no")), false).into()
                }
                _ => unreachable!("status is one of the four cases listed above"),
            };
            tool.canonical_arguments = (!missing_approval).then(|| json!({}));
            tool.approval = missing_approval.then(|| ToolApproval {
                title: "approve".into(),
                details: json!({}),
            });
            assert!(
                session.validate().is_err(),
                "{status:?}, missing canonical: {missing_approval}"
            );
        }
    }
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
