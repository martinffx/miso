use super::*;

#[test]
fn awaiting_approvals_waits_for_the_whole_response_to_be_prepared() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();
    let first = session
        .append_provider_tool_call("fc_1", "call_1", "shell", r#"{"command":"pwd"}"#)
        .unwrap();
    let second = session
        .append_provider_tool_call("fc_2", "call_2", "shell", r#"{"command":"pwd"}"#)
        .unwrap();
    session
        .prepare_provider_tool(first, gate_request())
        .unwrap();

    // Still streaming: nothing is offered for decision.
    assert!(session.awaiting_approvals().is_empty());

    // The response is complete but the second call is not prepared yet.
    assert!(session.await_tool_response());
    assert!(session.awaiting_approvals().is_empty());

    // A call that finishes preparing late appears, in call order.
    session
        .prepare_provider_tool(second, gate_request())
        .unwrap();
    let ids: Vec<_> = session
        .awaiting_approvals()
        .iter()
        .map(|t| t.id())
        .collect();
    assert_eq!(ids, vec![first, second]);

    // A decided call leaves the list.
    session
        .approve_provider_tool(first, Approver::Auto)
        .unwrap();
    let ids: Vec<_> = session
        .awaiting_approvals()
        .iter()
        .map(|t| t.id())
        .collect();
    assert_eq!(ids, vec![second]);
}
