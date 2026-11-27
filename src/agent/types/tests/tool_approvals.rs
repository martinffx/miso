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
