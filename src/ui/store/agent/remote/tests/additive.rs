//! The protocol is additive-only: a line from a newer Daemon that this build cannot read is
//! ignored, and what follows it still applies.

use super::*;
use crate::protocol::Incoming;
use serde_json::json;

/// What the reader thread hands the store for `line`.
fn read(line: serde_json::Value) -> Inbound {
    match ServerMessage::parse(&line.to_string()) {
        Ok(message) => Inbound::Message(message),
        Err(fault) => Inbound::Malformed(fault),
    }
}

#[test]
fn an_unknown_notification_or_update_is_ignored_and_the_next_line_applies() {
    let mut rig = Rig::new();
    let session_id = rig.root;
    let before = rig.session();

    rig.receive(read(json!({
        "jsonrpc": "2.0", "method": "session/elsewhere", "params": {"session_id": session_id},
    })));
    rig.receive(read(json!({
        "jsonrpc": "2.0", "method": "session/update",
        "params": {"session_id": session_id, "update": {"Rewound": {"to": 3}}},
    })));
    assert!(before.same(&rig.session()));

    rig.commit(vec![line(1, todos(&["after"]))]);

    assert_eq!(todo_texts(&rig.session()), ["after"]);
}

#[test]
fn an_update_with_an_extra_field_still_applies() {
    let mut rig = Rig::new();
    let mut update = serde_json::to_value(Update::Committed {
        lines: vec![line(1, todos(&["kept"]))],
    })
    .unwrap();
    update["Committed"]["from_the_future"] = json!(true);

    rig.receive(read(json!({
        "jsonrpc": "2.0", "method": "session/update", "extra": 1,
        "params": {"session_id": rig.root, "update": update, "also": "new"},
    })));

    assert_eq!(todo_texts(&rig.session()), ["kept"]);
}

#[test]
fn an_unknown_result_settles_the_search_that_asked_for_it() {
    let mut rig = Rig::new();
    rig.store.search_files();
    let asked = rig.calls().pop().expect("a call was sent");

    rig.receive(read(json!({
        "jsonrpc": "2.0", "id": asked.id, "result": {"Teleport": {}},
    })));

    assert_eq!(rig.store.take_files(), Some(Vec::new()));
}
