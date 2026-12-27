use crate::agent::types::{
    Session, Turn, TurnStatus, UserMessage, apply_decider, apply_response_text,
    apply_start_assistant_turn,
};

#[test]
fn durable_snapshot_keeps_a_tool_change_in_a_streaming_turn_that_a_queued_user_turn_follows() {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let tool_id = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("fc_1", "call_1", "read", "{\"path\":\"README.md\"}")
    })
    .unwrap();
    apply_response_text(&mut session, "partial").unwrap();
    // A queued User Turn follows the Streaming turn, so the Streaming turn is mid-list.
    apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("queued"))
    })
    .unwrap();
    assert!(matches!(
        session.turns().last().map(|turn| &**turn),
        Some(Turn::User(_))
    ));
    assert_eq!(
        session
            .turns()
            .iter()
            .filter(|turn| turn
                .as_assistant()
                .is_some_and(|a| a.status() == TurnStatus::Streaming))
            .count(),
        1
    );

    apply_response_text(&mut session, " more streamed text").unwrap();

    apply_decider(&mut session, |s| {
        s.prepare_provider_tool(
            tool_id,
            crate::miso_core::tool::GateRequest::new(serde_json::json!({})),
        )
    })
    .unwrap();

    // The record builder passes the store's validation.
    let dir = tempfile::tempdir().unwrap();
    let store = crate::session_store::SessionStore::for_test(
        dir.path().into(),
        crate::project::Project::from_cwd(dir.path()).unwrap(),
    );
    let now = chrono::Utc::now();
    let snapshot = session.durable_snapshot();
    crate::session_store::seed_record(
        &store,
        &crate::session_store::StoredSession::new(
            crate::session_store::test_origin(),
            None,
            now,
            now,
            snapshot.clone(),
        ),
    );
    assert_eq!(
        serde_json::to_value(&store.read(session.id()).unwrap().session).unwrap(),
        serde_json::to_value(&snapshot).unwrap()
    );
}
