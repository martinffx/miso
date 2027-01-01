//! The `update` call and the `update/status` notification on the wire.

use super::*;

#[test]
fn the_self_update_messages_are_pinned() {
    let call = ClientCall::SelfUpdate(SelfUpdateParams::Skip {
        version: version("0.3.0"),
    });
    assert_eq!(
        wire(&message(call))["params"],
        json!({ "action": "skip", "version": "0.3.0" })
    );
    assert_eq!(
        wire(&message(ClientCall::SelfUpdate(SelfUpdateParams::Check)))["method"],
        "update"
    );
    let status = SelfUpdateStatus::Failed {
        version: version("0.3.0"),
        reason: "no room".into(),
    };
    assert_eq!(
        wire(&ServerMessage::SelfUpdateStatus(status)),
        json!({ "jsonrpc": "2.0", "method": "update/status",
            "params": { "state": "failed", "version": "0.3.0", "reason": "no room" } })
    );
}

/// What a Client that predates a notification makes of it: a fault naming no request, which every
/// Client only logs.
#[test]
fn an_unknown_notification_is_a_fault_that_answers_no_request() {
    let line = r#"{"jsonrpc":"2.0","method":"later/status","params":{}}"#;

    let fault = ServerMessage::parse(line).unwrap_err();

    assert_eq!(fault.id, None);
}
