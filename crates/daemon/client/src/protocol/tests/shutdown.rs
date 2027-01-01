//! `shutdown`, its answer, the `daemon/stopped` notice, and how a peer that predates them reads
//! each.

use super::*;

#[test]
fn shutdown_takes_an_empty_object_and_answers_a_unit() {
    let id = RequestId::nil();
    assert_eq!(
        wire(&ClientMessage {
            id,
            call: ClientCall::Shutdown(ShutdownParams::default()),
        }),
        json!({"jsonrpc": "2.0", "id": id, "method": "shutdown", "params": {}})
    );
    let sent = json!({"jsonrpc": "2.0", "id": id, "method": "shutdown", "params": {"later": 1}});
    assert_eq!(
        ClientMessage::parse(&sent.to_string()).unwrap().call,
        ClientCall::Shutdown(ShutdownParams::default())
    );
    assert_eq!(
        wire(&ServerMessage::ok(id, ServerResult::Shutdown)),
        json!({"jsonrpc": "2.0", "id": id, "result": "Shutdown"})
    );
}

/// A plain shutdown is the bytes it always was: a peer of any version reads the line as it did.
#[test]
fn a_plain_shutdown_request_and_its_answer_are_pinned() {
    let id = "00000000-0000-0000-0000-000000000002";
    let request = r#"{"jsonrpc":"2.0","id":"00000000-0000-0000-0000-000000000002","method":"shutdown","params":{}}"#;
    let sent = ClientMessage {
        id: id.parse().unwrap(),
        call: ClientCall::Shutdown(ShutdownParams::default()),
    };
    assert_eq!(serde_json::to_string(&sent).unwrap(), request);
    assert_eq!(ClientMessage::parse(request).unwrap(), sent);

    let answer =
        r#"{"jsonrpc":"2.0","id":"00000000-0000-0000-0000-000000000002","result":"Shutdown"}"#;
    let answered = ServerMessage::ok(id.parse().unwrap(), ServerResult::Shutdown);
    assert_eq!(serde_json::to_string(&answered).unwrap(), answer);
    assert_eq!(
        wire(&ServerMessage::parse(answer).unwrap()),
        wire(&answered)
    );
}

#[test]
fn a_shutdown_with_empty_params_is_not_deliberate() {
    let id = RequestId::nil();
    for params in [json!({}), json!({"deliberate": false}), json!({"later": 1})] {
        let line = json!({"jsonrpc": "2.0", "id": id, "method": "shutdown", "params": params});
        assert_eq!(
            ClientMessage::parse(&line.to_string()).unwrap().call,
            ClientCall::Shutdown(ShutdownParams { deliberate: false }),
            "{line}"
        );
    }
}

#[test]
fn a_deliberate_shutdown_round_trips() {
    let id = RequestId::nil();
    let sent = ClientMessage {
        id,
        call: ClientCall::Shutdown(ShutdownParams { deliberate: true }),
    };

    assert_eq!(
        wire(&sent),
        json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "shutdown",
            "params": {"deliberate": true},
        })
    );
    assert_eq!(
        ClientMessage::parse(&serde_json::to_string(&sent).unwrap()).unwrap(),
        sent
    );
}

#[test]
fn stopping_carries_how_many_roots_had_unfinished_work() {
    let id = RequestId::nil();
    for unfinished in [0, 3] {
        let sent = ServerMessage::ok(id, ServerResult::Stopping { unfinished });

        assert_eq!(
            wire(&sent),
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {"Stopping": {"unfinished": unfinished}},
            })
        );
        let read = ServerMessage::parse(&serde_json::to_string(&sent).unwrap()).unwrap();
        assert_eq!(wire(&read), wire(&sent));
    }
}

/// The notice is the bytes a peer must read, and a peer may add to its params or send none.
#[test]
fn the_daemon_stopped_notice_is_pinned_and_tolerates_its_params() {
    let notice = r#"{"jsonrpc":"2.0","method":"daemon/stopped","params":{}}"#;
    assert_eq!(
        serde_json::to_string(&ServerMessage::DaemonStopped).unwrap(),
        notice
    );
    assert!(matches!(
        ServerMessage::parse(notice).unwrap(),
        ServerMessage::DaemonStopped
    ));
    for line in [
        json!({"jsonrpc": "2.0", "method": "daemon/stopped", "params": {"later": 1}}),
        json!({"jsonrpc": "2.0", "method": "daemon/stopped"}),
        json!({"jsonrpc": "2.0", "method": "daemon/stopped", "params": null}),
    ] {
        assert!(
            matches!(
                ServerMessage::parse(&line.to_string()).unwrap(),
                ServerMessage::DaemonStopped
            ),
            "{line}"
        );
    }
}

/// What an older Client does with the notice: an unknown notification method is an id-less
/// fault, which it logs and ignores without settling any request.
#[test]
fn an_unknown_notification_method_is_an_id_less_fault() {
    let fault = ServerMessage::parse(r#"{"jsonrpc":"2.0","method":"later/notice","params":{}}"#)
        .unwrap_err();

    assert_eq!(fault.id, None);
    assert_eq!(fault.error, RpcError::MethodNotFound("later/notice".into()));
}
