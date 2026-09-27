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
    let mut result = ToolResult::from_execution(Ok("done".into()), true);
    result.output = None;
    assert!(session.settle_provider_tool(id, result).is_err());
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
            tool.status = status;
            tool.canonical_arguments = (!missing_approval).then(|| json!({}));
            tool.approval = missing_approval.then(|| ToolApproval {
                title: "approve".into(),
                details: json!({}),
            });
            if status == ToolItemStatus::Denied {
                tool.output = Some(ToolResult::from_execution(
                    Err(ToolError::denied("no")),
                    false,
                ));
            }
            assert!(
                session.validate().is_err(),
                "{status:?}, missing canonical: {missing_approval}"
            );
        }
    }
}

#[test]
fn contradictory_terminal_result_fields_are_rejected_atomically() {
    for status in [
        crate::tool::ToolStatus::Completed,
        crate::tool::ToolStatus::Failed,
        crate::tool::ToolStatus::Denied,
        crate::tool::ToolStatus::Cancelled,
        crate::tool::ToolStatus::Interrupted,
    ] {
        let mut session = Session::default();
        session.start_assistant_turn();
        let id = session
            .append_provider_tool_call("p", "c", "runtime", "{}")
            .unwrap();
        let mut request = GateRequest::new(json!({}));
        request.approval = Some(ToolApproval {
            title: "approve".into(),
            details: json!({}),
        });
        session.prepare_provider_tool(id, request).unwrap();
        if !matches!(
            status,
            crate::tool::ToolStatus::Denied | crate::tool::ToolStatus::Cancelled
        ) {
            session.approve_provider_tool(id).unwrap();
            session.start_provider_tool_item(id).unwrap();
        }
        let before = session.clone();
        let result = ToolResult {
            status,
            output: Some("misleading success".into()),
            code: Some("failure".into()),
            message: Some("failed".into()),
        };
        assert!(
            session.settle_provider_tool(id, result).is_err(),
            "{status:?}"
        );
        assert_eq!(session, before);
    }
}

#[test]
fn tool_records_require_the_new_format_even_when_unfinished() {
    let record = json!({"id":Uuid::new_v4(),"provider_item_id":"p","call_id":"c","name":"read","status":"Pending","input":"{}","output":null});
    let error = serde_json::from_value::<ToolItem>(record).unwrap_err();
    assert!(error.to_string().contains("format"));
}
