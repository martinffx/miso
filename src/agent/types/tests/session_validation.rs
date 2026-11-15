use super::*;

#[test]
fn user_turn_sidecar_defaults_when_deserializing_legacy_records() {
    let now = Utc::now();
    let session = Session::from_value_for_test(serde_json::json!({
        "kind": { "Root": {} },
        "id": Uuid::new_v4(),
        "turns": [{
            "User": {
                "id": Uuid::new_v4(),
                "started_at": now,
                "ended_at": now,
                "items": [{ "text": "hello" }],
                "status": "Done"
            }
        }]
    }))
    .unwrap();

    let value = serde_json::to_value(session).unwrap();

    assert_eq!(
        value["turns"][0]["User"]["tool_items"],
        serde_json::json!([])
    );
}

#[test]
fn validate_accepts_completed_user_owned_read_tool_items() {
    let session = Session::from_value_for_test(session_json_with_user_tool_item(
        &user_read_tool_item("user_read_1"),
    ))
    .unwrap();

    assert!(session.validate().is_ok());
    assert_eq!(
        serde_json::to_value(session).unwrap()["turns"][0]["User"]["tool_items"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );
}

#[test]
fn validate_rejects_duplicate_user_owned_tool_call_ids() {
    let now = Utc::now();
    let session = Session {
        turns: arcs(vec![Turn::User(UserTurn {
            id: Uuid::new_v4(),
            started_at: now,
            ended_at: now,
            items: arcs(vec![UserItem {
                skill_request: None,
                text: "hello".to_string(),
            }]),
            tool_items: arcs(vec![
                ToolItem::fixture(
                    "read",
                    "{}",
                    ToolItemStatus::Completed,
                    Some(crate::agent::types::fixture_tool_result(
                        ToolItemStatus::Completed,
                        "first".to_string(),
                    )),
                )
                .with_origin(ToolItemOrigin::user_context("user_read_1")),
                ToolItem::fixture(
                    "read",
                    "{}",
                    ToolItemStatus::Completed,
                    Some(crate::agent::types::fixture_tool_result(
                        ToolItemStatus::Completed,
                        "second".to_string(),
                    )),
                )
                .with_origin(ToolItemOrigin::user_context("user_read_1")),
            ]),
            status: UserTurnStatus::Ready,
        })]),
        ..Session::default()
    };

    assert!(matches!(
        session.validate(),
        Err(SessionValidationError::InvalidUserToolItem)
    ));
}

#[test]
fn validate_rejects_duplicate_tool_call_ids_across_user_turns() {
    let now = Utc::now();
    let session = Session {
        turns: arcs(vec![
            Turn::User(UserTurn {
                id: Uuid::new_v4(),
                started_at: now,
                ended_at: now,
                items: imbl::Vector::new(),
                tool_items: arcs(vec![user_read_tool_item("call_1")]),
                status: UserTurnStatus::Done,
            }),
            Turn::User(UserTurn {
                id: Uuid::new_v4(),
                started_at: now,
                ended_at: now,
                items: imbl::Vector::new(),
                tool_items: arcs(vec![user_read_tool_item("call_1")]),
                status: UserTurnStatus::Done,
            }),
        ]),
        ..Session::default()
    };

    assert!(matches!(
        session.validate(),
        Err(SessionValidationError::DuplicateToolCorrelation)
    ));
}

#[test]
fn validate_rejects_duplicate_tool_call_ids_across_user_and_assistant_turns() {
    let now = Utc::now();
    let session = Session {
        turns: arcs(vec![
            Turn::User(UserTurn {
                id: Uuid::new_v4(),
                started_at: now,
                ended_at: now,
                items: imbl::Vector::new(),
                tool_items: arcs(vec![user_read_tool_item("call_1")]),
                status: UserTurnStatus::Done,
            }),
            assistant_turn(TurnStatus::Finalized, vec![provider_tool_item("call_1")]),
        ]),
        ..Session::default()
    };

    assert!(matches!(
        session.validate(),
        Err(SessionValidationError::DuplicateToolCorrelation)
    ));
}

#[test]
fn validate_rejects_invalid_user_owned_tool_items() {
    let wrong_name = {
        let mut tool = user_read_tool_item("user_read_1");
        tool.name = "write".into();
        tool
    };
    let still_open = {
        let mut tool = user_read_tool_item("user_read_1");
        tool.lifecycle = ToolLifecycle::pending();
        tool
    };
    let failed = {
        let mut tool = user_read_tool_item("user_read_1");
        tool.lifecycle = ToolItemLifecycle::fixture_lifecycle(
            ToolItemStatus::Failed,
            Some(crate::agent::types::fixture_tool_result(
                ToolItemStatus::Failed,
                "boom".into(),
            )),
        )
        .into();
        tool
    };
    // Provider-origin items are legal values, but the placement rule rejects
    // them inside a user turn.
    let provider_origin = user_read_tool_item("user_read_1")
        .with_origin(ToolItemOrigin::provider("fc_1", "user_read_1"));
    for tool_item in [wrong_name, still_open, failed, provider_origin] {
        // The placement rule runs inside `Session`'s parse boundary, so these
        // shapes never become a `Session` at all.
        let error =
            Session::from_value_for_test(session_json_with_user_tool_item(&tool_item)).unwrap_err();
        assert!(
            error.contains("user-owned tool items must be completed read or skill results"),
            "{error}"
        );
    }
}

#[test]
fn durable_snapshot_drops_streamed_text_but_keeps_tool_checkpoints() {
    let mut text_only = Session::default();
    text_only.start_assistant_turn().unwrap();
    text_only.append_response_text("partial");
    assert!(text_only.durable_snapshot().turns().is_empty());
    assert_eq!(text_only.turns().len(), 1, "the live session is untouched");

    let mut with_tool = Session::default();
    with_tool.start_assistant_turn().unwrap();
    with_tool.append_response_text("partial");
    with_tool
        .append_provider_tool_call("fc_1", "call_1", "read", "{\"path\":\"README.md\"}")
        .unwrap();
    let durable = with_tool.durable_snapshot();
    let assistant = durable.turns()[0].as_assistant().unwrap();
    assert!(matches!(
        assistant
            .items()
            .iter()
            .map(|item| &**item)
            .collect::<Vec<_>>()[..],
        [Item::Tool(_)]
    ));
    durable.assert_round_trips_for_test();
}

#[test]
fn durable_eq_sees_a_tool_change_in_a_streaming_turn_that_a_queued_user_turn_follows() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();
    let tool_id = session
        .append_provider_tool_call("fc_1", "call_1", "read", "{\"path\":\"README.md\"}")
        .unwrap();
    session.append_response_text("partial");
    // A queued User Turn follows the Streaming turn, so the Streaming turn is mid-list.
    session
        .create_pending_user_turn(UserMessage::new("queued"))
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

    let before = session.clone();
    session.append_response_text(" more streamed text");
    assert!(
        session.durable_eq(&before),
        "streamed text is not durable, even with a turn after it"
    );

    session
        .prepare_provider_tool(
            tool_id,
            crate::tool::GateRequest::new(serde_json::json!({})),
        )
        .unwrap();
    assert!(
        !session.durable_eq(&before),
        "a changed Tool Item is durable, even with a turn after it"
    );

    // The record builder agrees with `durable_eq` and passes the store's validation.
    let dir = tempfile::tempdir().unwrap();
    let store = crate::session_store::SessionStore::for_test(
        dir.path().into(),
        crate::project::Project::from_cwd(dir.path()).unwrap(),
    );
    let now = chrono::Utc::now();
    let snapshot = session.durable_snapshot();
    store
        .write(&crate::session_store::SessionRecord::new(
            crate::session_store::test_origin(),
            None,
            now,
            now,
            snapshot.clone(),
        ))
        .unwrap();
    assert_eq!(
        serde_json::to_value(&store.read(session.id()).unwrap().session).unwrap(),
        serde_json::to_value(&snapshot).unwrap()
    );
    assert!(session.durable_eq(&session.clone()));
}

#[test]
fn validate_accepts_multiple_done_user_turns() {
    let session = Session {
        turns: arcs(vec![
            user_turn(UserTurnStatus::Done),
            user_turn(UserTurnStatus::Done),
        ]),
        ..Session::default()
    };

    assert!(session.validate().is_ok());
}

#[test]
fn validate_rejects_multiple_streaming_assistant_turns() {
    let session = Session {
        turns: arcs(vec![
            assistant_turn(TurnStatus::Streaming, vec![]),
            assistant_turn(TurnStatus::Streaming, vec![]),
        ]),
        ..Session::default()
    };

    assert!(matches!(
        session.validate(),
        Err(SessionValidationError::MultipleActiveAssistantTurns)
    ));
}

#[test]
fn validate_rejects_multiple_awaiting_assistant_turns() {
    let session = Session {
        turns: arcs(vec![
            assistant_turn(TurnStatus::AwaitingToolResponse, vec![]),
            assistant_turn(TurnStatus::AwaitingToolResponse, vec![]),
        ]),
        ..Session::default()
    };

    assert!(matches!(
        session.validate(),
        Err(SessionValidationError::MultipleActiveAssistantTurns)
    ));
}

#[test]
fn validate_rejects_mixed_active_assistant_turns() {
    let session = Session {
        turns: arcs(vec![
            assistant_turn(TurnStatus::Streaming, vec![]),
            assistant_turn(TurnStatus::AwaitingToolResponse, vec![]),
        ]),
        ..Session::default()
    };

    assert!(matches!(
        session.validate(),
        Err(SessionValidationError::MultipleActiveAssistantTurns)
    ));
}

#[test]
fn validate_accepts_domain_specific_failure_codes() {
    let (_, item) = tool_item(
        ToolItemStatus::Failed,
        Some(r#"{"status":"error","code":"surprise","message":"bad input"}"#),
    );
    let Item::Tool(mut tool) = item else {
        panic!("expected tool item");
    };
    tool.name = "shell".to_string();
    let session = Session {
        turns: arcs(vec![assistant_turn(
            TurnStatus::Finalized,
            vec![Item::Tool(tool)],
        )]),
        ..Session::default()
    };

    assert!(session.validate().is_ok());
}

#[test]
fn validate_rejects_open_shell_state_in_a_terminal_assistant_turn() {
    let (_, item) = tool_item(ToolItemStatus::Approved, None);
    let Item::Tool(mut tool) = item else {
        panic!("expected tool item");
    };
    tool.name = "shell".to_string();
    let session = Session {
        turns: arcs(vec![assistant_turn(
            TurnStatus::Finalized,
            vec![Item::Tool(tool)],
        )]),
        ..Session::default()
    };

    assert!(matches!(
        session.validate(),
        Err(SessionValidationError::InvalidToolLifecycle)
    ));
}

#[test]
fn validate_accepts_denial_for_any_tool() {
    let (_, mut item) = tool_item(
        ToolItemStatus::Denied,
        Some(r#"{"status":"denied","message":"no"}"#),
    );
    let Item::Tool(tool) = &mut item else {
        unreachable!()
    };
    // A denial always carries the gate it was denied at.
    assert!(tool.approval().is_some() && tool.canonical_arguments().is_some());
    let session = Session {
        turns: arcs(vec![assistant_turn(TurnStatus::Finalized, vec![item])]),
        ..Session::default()
    };

    assert!(session.validate().is_ok());
}
