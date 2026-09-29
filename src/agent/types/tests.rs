use super::*;
use chrono::Duration;

fn user_turn(status: UserTurnStatus) -> Turn {
    let now = Utc::now();
    Turn::User(UserTurn {
        id: Uuid::new_v4(),
        started_at: now,
        ended_at: now,
        items: vec![UserItem {
            skill_request: None,
            text: "hello".to_string(),
        }],
        tool_items: Vec::new(),
        status,
    })
}

fn session_with_user_tool_item(tool_item: serde_json::Value) -> Session {
    serde_json::from_value(session_json_with_user_tool_item(tool_item)).unwrap()
}

fn session_json_with_user_tool_item(mut tool_item: serde_json::Value) -> serde_json::Value {
    let now = Utc::now();
    tool_item["id"] = serde_json::json!(Uuid::new_v4());
    tool_item["format"] = serde_json::json!("miso-tool-v1");
    if let Some(text) = tool_item["output"].as_str() {
        let result = fixture_tool_result(
            serde_json::from_value(tool_item["status"].clone()).unwrap(),
            text.to_string(),
        );
        tool_item["output"] = serde_json::to_value(result).unwrap();
    }
    serde_json::json!({
        "id": Uuid::new_v4(),
        "turns": [{
            "User": {
                "id": Uuid::new_v4(),
                "started_at": now,
                "ended_at": now,
                "items": [{ "text": "hello" }],
                "tool_items": [tool_item],
                "status": "Ready"
            }
        }]
    })
}

fn assistant_turn(status: TurnStatus, items: Vec<Item>) -> Turn {
    let started_at = Utc::now();
    Turn::Assistant(AssistantTurn {
        id: Uuid::new_v4(),
        started_at,
        items,
        status: status.at(started_at),
    })
}

fn response_item(text: &str) -> Item {
    Item::Response(ResponseItem {
        id: Uuid::new_v4(),
        text: text.to_string(),
    })
}

fn tool_item(status: ToolItemStatus, output: Option<&str>) -> (ItemId, Item) {
    let output = output
        .map(str::to_string)
        .map(|text| crate::agent::types::fixture_tool_result(status, text));
    let tool = ToolItem::fixture("approval", "Need approval?", status, output);
    (tool.id, Item::Tool(tool))
}

fn user_read_tool_item(call_id: &str) -> ToolItem {
    ToolItem::fixture(
        "read",
        "{}",
        ToolItemStatus::Completed,
        Some(crate::agent::types::fixture_tool_result(
            ToolItemStatus::Completed,
            "done".to_string(),
        )),
    )
    .with_origin(ToolItemOrigin::user_context(call_id.to_string()))
}

fn provider_tool_item(call_id: &str) -> Item {
    Item::Tool(
        ToolItem::fixture(
            "read",
            "{}",
            ToolItemStatus::Completed,
            Some(crate::agent::types::fixture_tool_result(
                ToolItemStatus::Completed,
                "done".to_string(),
            )),
        )
        .with_origin(ToolItemOrigin::provider("fc_1", call_id.to_string())),
    )
}

fn reasoning_item(text: &str) -> Item {
    Item::Reasoning(ReasoningItem::new(text, ReasoningItemStatus::Running))
}

#[test]
fn skill_request_round_trips_and_legacy_items_remain_unchanged() {
    let legacy = serde_json::json!({"text":"hello"});
    let item: UserItem = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(serde_json::to_value(item).unwrap(), legacy);
    let requested = serde_json::json!({"text":"/review @src", "skill_request":{"name":"review", "arguments":"@src"}});
    let item: UserItem = serde_json::from_value(requested.clone()).unwrap();
    assert_eq!(serde_json::to_value(item).unwrap(), requested);
}

#[test]
fn user_skill_results_attach_and_replay_without_catalog() {
    let mut session = Session::default();
    let turn = session
        .create_pending_user_turn(UserMessage::new("/review @src"))
        .unwrap();
    session.start_user_turn_materialization(turn).unwrap();
    let mut skill = user_read_tool_item("skill_1");
    skill.name = "skill".into();
    skill.input = r#"{"name":"review","arguments":"@src"}"#.into();
    session
        .attach_user_turn_snapshots(turn, vec![skill])
        .unwrap();
    session.validate().unwrap();
    let replay: Session = serde_json::from_slice(&serde_json::to_vec(&session).unwrap()).unwrap();
    replay.validate().unwrap();
    assert_eq!(session.turns(), replay.turns());
}

#[test]
fn user_skill_results_reject_invalid_ownership_status_and_correlation() {
    for variant in 0..4 {
        let mut session = Session::default();
        let turn = session
            .create_pending_user_turn(UserMessage::new("/review"))
            .unwrap();
        session.start_user_turn_materialization(turn).unwrap();
        let mut tool = user_read_tool_item("skill_1");
        tool.name = "skill".into();
        match variant {
            0 => tool.origin = ToolItemOrigin::provider("provider", "skill_1"),
            1 => tool.origin = ToolItemOrigin::Legacy,
            // A settled-but-not-Completed result: `ToolItemLifecycle`
            // (miso-0ff.27) no longer lets a `status` tag disagree with the
            // actual result it carries, so "Failed instead of Completed" is
            // now exercised via a genuine `Failed` result rather than a
            // status field poked independently of its output.
            2 => {
                tool.lifecycle = tool
                    .lifecycle
                    .settled(crate::tool::ToolResult::from_execution(
                        Err(crate::tool::ToolError::failure("test_failure", "boom")),
                        true,
                    ))
                    .unwrap();
            }
            // A still-open lifecycle (no result yet) is likewise invalid for
            // a user-owned snapshot, for the same reason `output = None`
            // used to be: `is_user_context_result` requires a settled
            // `Completed` result.
            _ => tool.lifecycle = ToolItemLifecycle::pending(),
        }
        assert_eq!(
            session.attach_user_turn_snapshots(turn, vec![tool]),
            Err(UserTurnUpdateError::InvalidUserSnapshot)
        );
    }
}

#[test]
fn skill_messages_preserve_requests_on_initial_and_steering_items() {
    let request = SkillRequest {
        name: "review".into(),
        arguments: "@src".into(),
    };
    let mut session = Session::default();
    let turn = session
        .create_pending_user_turn(UserMessage::with_skill("/review @src", request.clone()))
        .unwrap();
    session
        .append_to_user_turn(
            turn,
            UserMessage::with_skill("/skill:review @src", request.clone()),
        )
        .unwrap();
    let Turn::User(user) = &session.turns[0] else {
        panic!("expected user turn");
    };
    assert_eq!(user.items[0].text, "/review @src");
    assert_eq!(user.items[1].text, "/skill:review @src");
    assert!(
        user.items
            .iter()
            .all(|item| item.skill_request.as_ref() == Some(&request))
    );
}

#[test]
fn user_message_new() {
    let msg = UserMessage::new("hello");

    assert_eq!(msg.content, "hello");
}

#[test]
fn session_default_is_empty() {
    let session = Session::default();
    assert_ne!(session.id, Uuid::nil());
    assert!(session.turns.is_empty());
    assert!(session.pending_user_turn_id().is_none());
    assert_eq!(session.settings.model, "gpt-4o-mini");
}

#[test]
fn session_default_ids_are_unique() {
    let first = Session::default();
    let second = Session::default();

    assert_ne!(first.id, second.id);
}

#[test]
fn with_settings_preserves_requested_model() {
    let session = Session::with_settings(CallSettings::with_model("custom/model"));

    assert_eq!(session.settings().model, "custom/model");
}

#[test]
fn create_pending_user_turn_creates_pending_user_turn() {
    let mut session = Session::default();

    let turn_id = session
        .create_pending_user_turn(UserMessage::new("hello"))
        .unwrap();

    assert_eq!(session.pending_user_turn_id(), Some(turn_id));
    assert_eq!(session.turns.len(), 1);
    assert_eq!(user_turn_items(&session.turns[0]), Some(vec!["hello"]));
    let Turn::User(user) = &session.turns[0] else {
        panic!("expected user turn");
    };
    assert_eq!(user.started_at(), user.ended_at());
    assert_eq!(user.status(), UserTurnStatus::Pending);
}

#[test]
fn session_serde_omits_runtime_settings() {
    let base = Utc::now();
    let session = Session {
        delegation: SessionKind::Root,
        todos: Vec::new(),
        id: Uuid::new_v4(),
        turns: vec![
            Turn::User(UserTurn {
                id: Uuid::new_v4(),
                started_at: base,
                ended_at: base,
                items: vec![UserItem {
                    skill_request: None,
                    text: "hello".to_string(),
                }],
                tool_items: Vec::new(),
                status: UserTurnStatus::Done,
            }),
            Turn::Assistant(AssistantTurn {
                id: Uuid::new_v4(),
                started_at: base,
                items: vec![response_item("world")],
                status: AssistantTurnStatus::Finalized {
                    ended_at: base + Duration::seconds(1),
                },
            }),
        ],
        settings: CallSettings::with_model("openai/gpt-5.5"),
        accumulation: Accumulation::Closed,
        pending_restorations: Vec::new(),
    };

    let json = serde_json::to_string(&session).unwrap();
    let round_trip: Session = serde_json::from_str(&json).unwrap();

    assert!(!json.contains("settings"));
    assert_eq!(round_trip.id(), session.id());
    assert_eq!(round_trip.turns(), session.turns());
    assert_eq!(round_trip.settings(), &CallSettings::default());
}

#[test]
fn session_serde_accepts_records_without_runtime_settings() {
    let json = serde_json::json!({
        "id": Uuid::nil(),
        "turns": []
    });

    let session: Session = serde_json::from_value(json).unwrap();

    assert_eq!(session.id(), Uuid::nil());
    assert_eq!(session.settings(), &CallSettings::default());
}

#[test]
fn select_ready_user_turns_transitions_all_ready_turns_in_order() {
    let mut session = Session::default();
    let first = session
        .create_pending_user_turn(UserMessage::new("first"))
        .unwrap();
    session.mark_user_turn_ready(first).unwrap();
    let second = session
        .create_pending_user_turn(UserMessage::new("second"))
        .unwrap();
    session.mark_user_turn_ready(second).unwrap();

    assert_eq!(session.select_ready_user_turns(), vec![first, second]);
    assert_eq!(session.pending_user_turn_id(), None);
}

#[test]
fn append_to_user_turn_accumulates_an_exact_open_turn() {
    let mut session = Session::default();
    let first = session
        .create_pending_user_turn(UserMessage::new("first"))
        .unwrap();
    session
        .append_to_user_turn(first, UserMessage::new("second"))
        .unwrap();

    assert_eq!(session.turns.len(), 1);
    assert_eq!(session.pending_user_turn_id(), Some(first));
    assert_eq!(
        user_turn_items(&session.turns[0]),
        Some(vec!["first", "second"])
    );
}

#[test]
fn materialization_attaches_snapshots_atomically_and_marks_ready() {
    let mut session = Session::default();
    let id = session
        .create_pending_user_turn(UserMessage::new("hello"))
        .unwrap();
    session.start_user_turn_materialization(id).unwrap();

    session
        .attach_user_turn_snapshots(id, vec![user_read_tool_item("read_1")])
        .unwrap();

    assert_eq!(
        user_turn_status(&session.turns[0]),
        Some(UserTurnStatus::Ready)
    );
}

#[test]
fn selecting_ready_batch_preserves_unselected_materializing_accumulation() {
    let mut session = Session::default();
    let ready = session
        .create_pending_user_turn(UserMessage::new("ready"))
        .unwrap();
    session.mark_user_turn_ready(ready).unwrap();
    let preparing = session
        .create_pending_user_turn(UserMessage::new("@context.txt"))
        .unwrap();
    session.start_user_turn_materialization(preparing).unwrap();
    assert_eq!(session.select_ready_user_turns(), vec![ready]);
    assert_eq!(session.open_accumulation_turn_id(), Some(preparing));
    session
        .append_to_user_turn(preparing, UserMessage::new("more context"))
        .unwrap();
}

#[test]
fn submitting_batch_transitions_to_done_without_merging_turns() {
    let mut session = Session::default();
    let first = session
        .create_pending_user_turn(UserMessage::new("first"))
        .unwrap();
    session.mark_user_turn_ready(first).unwrap();
    let second = session
        .create_pending_user_turn(UserMessage::new("second"))
        .unwrap();
    session.mark_user_turn_ready(second).unwrap();
    let batch = session.select_ready_user_turns();

    session.mark_submitting_user_turns_done(&batch).unwrap();

    assert_eq!(session.submitting_user_turn_id(), None);
    assert_eq!(user_turn_items(&session.turns[0]), Some(vec!["first"]));
    assert_eq!(user_turn_items(&session.turns[1]), Some(vec!["second"]));
}

#[test]
fn submitting_batch_rolls_back_to_ready_without_merging_turns() {
    let mut session = Session::default();
    let first = session
        .create_pending_user_turn(UserMessage::new("first"))
        .unwrap();
    session.mark_user_turn_ready(first).unwrap();
    let second = session
        .create_pending_user_turn(UserMessage::new("second"))
        .unwrap();
    session.mark_user_turn_ready(second).unwrap();
    let batch = session.select_ready_user_turns();

    session
        .revert_submitting_user_turns_to_ready(&batch)
        .unwrap();

    assert_eq!(
        user_turn_status(&session.turns[0]),
        Some(UserTurnStatus::Ready)
    );
    assert_eq!(
        user_turn_status(&session.turns[1]),
        Some(UserTurnStatus::Ready)
    );
}

#[test]
fn selected_turn_remains_closed_after_startup_rollback() {
    let mut session = Session::default();
    let turn_id = session
        .create_pending_user_turn(UserMessage::new("first"))
        .unwrap();
    session.mark_user_turn_ready(turn_id).unwrap();
    let batch = session.select_ready_user_turns();
    session
        .revert_submitting_user_turns_to_ready(&batch)
        .unwrap();

    let result = session.append_to_user_turn(turn_id, UserMessage::new("second"));

    assert_eq!(result, Err(UserTurnUpdateError::ClosedUserTurn));
}

#[test]
fn submitting_batch_transition_rejects_a_nonmatching_batch() {
    let mut session = Session::default();
    let first = session
        .create_pending_user_turn(UserMessage::new("first"))
        .unwrap();
    session.mark_user_turn_ready(first).unwrap();
    let batch = session.select_ready_user_turns();
    let second = session
        .create_pending_user_turn(UserMessage::new("second"))
        .unwrap();
    session.mark_user_turn_ready(second).unwrap();

    let result = session.mark_submitting_user_turns_done(&[batch[0], second]);

    assert_eq!(result, Err(UserTurnUpdateError::InvalidUserTurnBatch));
}

#[test]
fn appendable_ready_turn_returns_to_materializing_for_incremental_preparation() {
    let mut session = Session::default();
    let turn_id = session
        .create_pending_user_turn(UserMessage::new("first"))
        .unwrap();
    session.mark_user_turn_ready(turn_id).unwrap();
    session
        .append_to_user_turn(turn_id, UserMessage::new("second"))
        .unwrap();

    session.start_user_turn_materialization(turn_id).unwrap();

    assert_eq!(
        user_turn_status(&session.turns[0]),
        Some(UserTurnStatus::Materializing)
    );
}

#[test]
fn snapshot_attachment_leaves_turn_unchanged_when_any_snapshot_is_invalid() {
    let mut session = Session::default();
    let turn_id = session
        .create_pending_user_turn(UserMessage::new("hello"))
        .unwrap();
    session.start_user_turn_materialization(turn_id).unwrap();
    let mut invalid = user_read_tool_item("read_2");
    // A still-open lifecycle (no result yet) is invalid for a user-owned
    // snapshot, the same as the pre-lifecycle `output = None` it replaces:
    // `is_user_context_result` requires a settled `Completed` result.
    invalid.lifecycle = ToolItemLifecycle::pending();

    let result =
        session.attach_user_turn_snapshots(turn_id, vec![user_read_tool_item("read_1"), invalid]);

    assert_eq!(result, Err(UserTurnUpdateError::InvalidUserSnapshot));
    let Turn::User(user) = &session.turns[0] else {
        panic!("expected user turn");
    };
    assert!(user.tool_items.is_empty());
    assert_eq!(user.status, UserTurnStatus::Materializing);
}

#[test]
fn snapshot_attachment_rejects_duplicate_call_ids_atomically() {
    let mut session = Session::default();
    let turn_id = session
        .create_pending_user_turn(UserMessage::new("hello"))
        .unwrap();
    session.start_user_turn_materialization(turn_id).unwrap();

    let result = session.attach_user_turn_snapshots(
        turn_id,
        vec![user_read_tool_item("read_1"), user_read_tool_item("read_1")],
    );

    assert_eq!(result, Err(UserTurnUpdateError::InvalidUserSnapshot));
    let Turn::User(user) = &session.turns[0] else {
        panic!("expected user turn");
    };
    assert!(user.tool_items.is_empty());
    assert_eq!(user.status, UserTurnStatus::Materializing);
}

#[test]
fn snapshot_attachment_rejects_call_ids_already_in_session_history() {
    let mut session = Session::default();
    let first = session
        .create_pending_user_turn(UserMessage::new("first"))
        .unwrap();
    session.start_user_turn_materialization(first).unwrap();
    session
        .attach_user_turn_snapshots(first, vec![user_read_tool_item("read_1")])
        .unwrap();
    let second = session
        .create_pending_user_turn(UserMessage::new("second"))
        .unwrap();
    session.start_user_turn_materialization(second).unwrap();

    let result = session.attach_user_turn_snapshots(second, vec![user_read_tool_item("read_1")]);

    assert_eq!(result, Err(UserTurnUpdateError::InvalidUserSnapshot));
    let Turn::User(user) = &session.turns[1] else {
        panic!("expected user turn");
    };
    assert!(user.tool_items.is_empty());
    assert_eq!(user.status, UserTurnStatus::Materializing);
}

#[test]
fn rejection_removes_the_complete_materializing_turn_and_returns_its_items() {
    let mut session = Session::default();
    let turn_id = session
        .create_pending_user_turn(UserMessage::new("first"))
        .unwrap();
    session
        .append_to_user_turn(turn_id, UserMessage::new("second"))
        .unwrap();
    session.start_user_turn_materialization(turn_id).unwrap();

    let items = session.reject_user_turn(turn_id).unwrap();

    assert_eq!(
        items.into_iter().map(|item| item.text).collect::<Vec<_>>(),
        ["first", "second"]
    );
    assert!(session.turns.is_empty());
}

#[test]
fn recovery_removes_materializing_turns_and_returns_their_items_in_order() {
    let first = user_turn(UserTurnStatus::Materializing);
    let second = user_turn(UserTurnStatus::Materializing);
    let Turn::User(first_user) = &first else {
        unreachable!();
    };
    let Turn::User(second_user) = &second else {
        unreachable!();
    };
    let first_id = first_user.id;
    let second_id = second_user.id;
    let mut session = Session {
        turns: vec![first, user_turn(UserTurnStatus::Ready), second],
        ..Session::default()
    };

    let restored = session.recover_materializing_user_turns();

    assert_eq!(
        restored,
        vec![
            RestoredUserTurn {
                turn_id: first_id,
                items: vec!["hello".to_string()],
            },
            RestoredUserTurn {
                turn_id: second_id,
                items: vec!["hello".to_string()],
            },
        ]
    );
    assert_eq!(session.turns.len(), 1);
    assert_eq!(
        user_turn_status(&session.turns[0]),
        Some(UserTurnStatus::Ready)
    );
}

#[test]
fn invalid_batch_does_not_partially_transition_submitting_turns() {
    let mut session = Session::default();
    let turn_id = session
        .create_pending_user_turn(UserMessage::new("hello"))
        .unwrap();
    session.mark_user_turn_ready(turn_id).unwrap();
    let batch = session.select_ready_user_turns();

    let result = session.mark_submitting_user_turns_done(&[batch[0], Uuid::new_v4()]);

    assert_eq!(result, Err(UserTurnUpdateError::InvalidUserTurnBatch));
    assert_eq!(
        user_turn_status(&session.turns[0]),
        Some(UserTurnStatus::Submitting)
    );
}

#[test]
fn validate_rejects_multiple_pending_user_turns() {
    let session = Session {
        turns: vec![
            user_turn(UserTurnStatus::Pending),
            user_turn(UserTurnStatus::Pending),
        ],
        ..Session::default()
    };

    assert!(matches!(
        session.validate(),
        Err(SessionValidationError::MultiplePendingUserTurns)
    ));
}

#[test]
fn validate_accepts_multiple_submitting_user_turns() {
    let session = Session {
        turns: vec![
            user_turn(UserTurnStatus::Submitting),
            user_turn(UserTurnStatus::Submitting),
        ],
        ..Session::default()
    };

    assert!(session.validate().is_ok());
}

#[test]
fn user_turn_sidecar_defaults_when_deserializing_legacy_records() {
    let now = Utc::now();
    let session: Session = serde_json::from_value(serde_json::json!({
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
    let session = session_with_user_tool_item(serde_json::json!({
        "id": Uuid::new_v4(),
        "provider_item_id": null,
        "call_id": "user_read_1",
        "name": "read",
        "status": "Completed",
        "input": "{\"path\":\"README.md\"}",
        "output": "Read lines 1-1 from README.md."
    }));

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
        turns: vec![Turn::User(UserTurn {
            id: Uuid::new_v4(),
            started_at: now,
            ended_at: now,
            items: vec![UserItem {
                skill_request: None,
                text: "hello".to_string(),
            }],
            tool_items: vec![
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
            ],
            status: UserTurnStatus::Ready,
        })],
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
        turns: vec![
            Turn::User(UserTurn {
                id: Uuid::new_v4(),
                started_at: now,
                ended_at: now,
                items: vec![],
                tool_items: vec![user_read_tool_item("call_1")],
                status: UserTurnStatus::Done,
            }),
            Turn::User(UserTurn {
                id: Uuid::new_v4(),
                started_at: now,
                ended_at: now,
                items: vec![],
                tool_items: vec![user_read_tool_item("call_1")],
                status: UserTurnStatus::Done,
            }),
        ],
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
        turns: vec![
            Turn::User(UserTurn {
                id: Uuid::new_v4(),
                started_at: now,
                ended_at: now,
                items: vec![],
                tool_items: vec![user_read_tool_item("call_1")],
                status: UserTurnStatus::Done,
            }),
            assistant_turn(TurnStatus::Finalized, vec![provider_tool_item("call_1")]),
        ],
        ..Session::default()
    };

    assert!(matches!(
        session.validate(),
        Err(SessionValidationError::DuplicateToolCorrelation)
    ));
}

#[test]
fn validate_rejects_invalid_user_owned_tool_items() {
    for tool_item in [
        serde_json::json!({ "provider_item_id": null, "call_id": "user_read_1", "name": "write", "status": "Completed", "input": "{}", "output": "done" }),
        serde_json::json!({ "provider_item_id": null, "call_id": "user_read_1", "name": "read", "status": "Pending", "input": "{}", "output": null }),
        // A terminal status other than Completed -- covers the "not
        // Completed" case a status of `Completed` with `output: null` used
        // to cover before `ToolItemLifecycle` made that combination
        // unconstructable (parse now rejects it before `Session::validate`
        // ever runs; see `malformed_tool_item_lifecycle_raw_shapes_are_
        // rejected_at_the_parse_boundary`).
        serde_json::json!({ "provider_item_id": null, "call_id": "user_read_1", "name": "read", "status": "Failed", "input": "{}", "output": "done" }),
        // Provider-origin items carry canonical arguments once completed
        // (else they fail to parse at all); the placement rule still rejects
        // them inside a user turn.
        serde_json::json!({ "provider_item_id": "fc_1", "call_id": "user_read_1", "canonical_arguments": {}, "name": "read", "status": "Completed", "input": "{}", "output": "done" }),
    ] {
        // The placement rule now runs inside `Session`'s parse boundary, so
        // these shapes never become a `Session` at all.
        let error = serde_json::from_value::<Session>(session_json_with_user_tool_item(tool_item))
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("user-owned tool items must be completed read or skill results"),
            "{error}"
        );
    }
}

/// A raw tool-item shape carrying a `provider_item_id` without a `call_id`
/// (the one combination `ToolItemOrigin` cannot represent), or either id
/// present but empty, is rejected at the parse boundary instead of loading
/// successfully and only failing later when `Session::validate()` happens
/// to run. This is the type-level replacement for the runtime checks
/// `Session::validate()` used to perform on `provider_item_id`/`call_id`
/// (miso-0ff.22) — including the case previously covered by
/// `validate_rejects_invalid_user_owned_tool_items`'s empty-`call_id` entry,
/// which a `session_with_user_tool_item(...).validate()` call can no longer
/// reach (deserialization now fails first).
#[test]
fn malformed_tool_item_origin_raw_shapes_are_rejected_at_the_parse_boundary() {
    let base = serde_json::json!({
        "format": "miso-tool-v1",
        "canonical_arguments": null,
        "approval": null,
        "id": Uuid::new_v4(),
        "name": "read",
        "status": "Pending",
        "input": "{}",
        "output": null,
    });
    let malformed = [
        {
            let mut raw = base.clone();
            raw["provider_item_id"] = serde_json::json!("fc_1");
            raw
        },
        {
            let mut raw = base.clone();
            raw["call_id"] = serde_json::json!("");
            raw
        },
        {
            let mut raw = base.clone();
            raw["provider_item_id"] = serde_json::json!("");
            raw["call_id"] = serde_json::json!("call_1");
            raw
        },
    ];
    for raw in malformed {
        let error = serde_json::from_value::<ToolItem>(raw.clone())
            .expect_err(&format!("expected {raw} to be rejected"));
        assert!(
            error.to_string().contains("call_id") || error.to_string().contains("provider_item_id"),
            "unexpected error for {raw}: {error}"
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
    assert!(matches!(assistant.items(), [Item::Tool(_)]));
    durable.validate().unwrap();
}

#[test]
fn validate_accepts_multiple_done_user_turns() {
    let session = Session {
        turns: vec![
            user_turn(UserTurnStatus::Done),
            user_turn(UserTurnStatus::Done),
        ],
        ..Session::default()
    };

    assert!(session.validate().is_ok());
}

#[test]
fn validate_rejects_multiple_streaming_assistant_turns() {
    let session = Session {
        turns: vec![
            assistant_turn(TurnStatus::Streaming, vec![]),
            assistant_turn(TurnStatus::Streaming, vec![]),
        ],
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
        turns: vec![
            assistant_turn(TurnStatus::AwaitingToolResponse, vec![]),
            assistant_turn(TurnStatus::AwaitingToolResponse, vec![]),
        ],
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
        turns: vec![
            assistant_turn(TurnStatus::Streaming, vec![]),
            assistant_turn(TurnStatus::AwaitingToolResponse, vec![]),
        ],
        ..Session::default()
    };

    assert!(matches!(
        session.validate(),
        Err(SessionValidationError::MultipleActiveAssistantTurns)
    ));
}

/// A raw tool-item shape whose `status` disagrees with its `output` -- an
/// open status carrying a result, a terminal status carrying none, or a
/// terminal status wrapping a mismatched `ToolResult` variant (e.g.
/// `Completed` wrapping a `Denied` result) -- is rejected at the parse
/// boundary instead of loading successfully and only failing later when
/// `Session::validate()` happens to run. This is the type-level replacement
/// for the runtime "tool status and output do not agree" check
/// `ToolItem::validate_result` used to perform, mirroring the
/// `ToolItemOrigin` precedent (miso-0ff.22, b6a486c).
#[test]
fn malformed_tool_item_lifecycle_raw_shapes_are_rejected_at_the_parse_boundary() {
    let base = serde_json::json!({
        "format": "miso-tool-v1",
        "canonical_arguments": null,
        "approval": null,
        "id": Uuid::new_v4(),
        "provider_item_id": null,
        "call_id": null,
        "name": "runtime_tool",
        "input": "{}",
    });
    let completed_output =
        serde_json::json!({"status":"completed","output":{"text":"ok"},"code":null,"message":null});
    let denied_output = serde_json::json!({
        "status":"denied","output":null,"code":null,"message":"denied by user"
    });
    let malformed = [
        // Open status (Pending) carrying a result.
        {
            let mut raw = base.clone();
            raw["status"] = serde_json::json!("Pending");
            raw["output"] = completed_output.clone();
            raw
        },
        // Terminal status (Completed) carrying no result.
        {
            let mut raw = base.clone();
            raw["status"] = serde_json::json!("Completed");
            raw["output"] = serde_json::Value::Null;
            raw
        },
        // Terminal status (Completed) wrapping a mismatched result variant
        // (Denied) -- the exact contradiction this test used to construct by
        // hand before `ToolItemLifecycle` made it unconstructable.
        {
            let mut raw = base.clone();
            raw["status"] = serde_json::json!("Completed");
            raw["output"] = denied_output.clone();
            raw
        },
    ];
    for raw in malformed {
        let error = serde_json::from_value::<ToolItem>(raw.clone())
            .expect_err(&format!("expected {raw} to be rejected"));
        assert!(
            error.to_string().contains("disagrees with its output"),
            "unexpected error for {raw}: {error}"
        );
    }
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
        turns: vec![assistant_turn(
            TurnStatus::Finalized,
            vec![Item::Tool(tool)],
        )],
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
        turns: vec![assistant_turn(
            TurnStatus::Finalized,
            vec![Item::Tool(tool)],
        )],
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
        turns: vec![assistant_turn(TurnStatus::Finalized, vec![item])],
        ..Session::default()
    };

    assert!(session.validate().is_ok());
}

/// A raw assistant-turn shape whose `status` disagrees with whether
/// `ended_at` is set is rejected at the parse boundary instead of loading
/// successfully and only failing later when `Session::validate()` happens to
/// run. This is the type-level replacement for the runtime "assistant turn
/// status and ended_at do not agree" check `Session::validate()` used to
/// perform (miso-0ff.21).
#[test]
fn malformed_assistant_turn_raw_shapes_are_rejected_at_the_parse_boundary() {
    let base = serde_json::json!({
        "id": Uuid::new_v4(),
        "started_at": Utc::now(),
        "items": [],
    });
    let malformed = ["Streaming", "AwaitingToolResponse"]
        .into_iter()
        .map(|status| {
            let mut raw = base.clone();
            raw["status"] = serde_json::json!(status);
            raw["ended_at"] = serde_json::json!(Utc::now());
            raw
        })
        .chain(["Finalized", "Interrupted"].into_iter().map(|status| {
            let mut raw = base.clone();
            raw["status"] = serde_json::json!(status);
            raw["ended_at"] = serde_json::Value::Null;
            raw
        }));
    for raw in malformed {
        let error = serde_json::from_value::<AssistantTurn>(raw.clone())
            .expect_err(&format!("expected {raw} to be rejected"));
        assert!(
            error.to_string().contains("disagrees with ended_at"),
            "unexpected error for {raw}: {error}"
        );
    }
}

#[test]
fn assistant_turn_start_append_finalize_and_in_flight_detection() {
    let mut session = Session::default();

    assert!(!session.is_in_flight());
    session.start_assistant_turn().unwrap();
    assert!(session.is_in_flight());

    let Turn::Assistant(assistant) = &session.turns[0] else {
        panic!("expected assistant turn");
    };
    assert_eq!(assistant.status(), TurnStatus::Streaming);
    assert_eq!(assistant.response_text(), "");
    assert!(assistant.ended_at().is_none());

    session.append_response_text("hello");
    session.append_response_text(" world");
    session.finalize_assistant_turn().unwrap();

    let Turn::Assistant(assistant) = &session.turns[0] else {
        panic!("expected assistant turn");
    };
    assert_eq!(assistant.response_text(), "hello world");
    assert_eq!(assistant.status(), TurnStatus::Finalized);
    assert!(assistant.ended_at().is_some());
    assert!(!session.is_in_flight());
}

#[test]
fn interrupt_keeps_partial_text_even_when_pending_user_turns_follow() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();
    session.append_response_text("partial");
    let user_turn_id = session
        .create_pending_user_turn(UserMessage::new("follow up"))
        .unwrap();

    session.interrupt_assistant_turn();

    let Turn::Assistant(assistant) = &session.turns[0] else {
        panic!("expected assistant turn");
    };
    assert_eq!(assistant.response_text(), "partial");
    assert_eq!(assistant.status(), TurnStatus::Interrupted);
    assert!(assistant.ended_at().is_some());
    assert!(session.last_turn_interrupted());
    assert_eq!(session.pending_user_turn_id(), Some(user_turn_id));
}

#[test]
fn multiple_response_items_concatenate_without_separator() {
    let assistant = AssistantTurn {
        id: Uuid::new_v4(),
        started_at: Utc::now(),
        items: vec![response_item("hello"), response_item(" world")],
        status: AssistantTurnStatus::Finalized {
            ended_at: Utc::now(),
        },
    };

    assert_eq!(assistant.response_text(), "hello world");
}

#[test]
fn complete_tool_item_updates_matching_output_and_status() {
    let (tool_id, tool) = tool_item(ToolItemStatus::Pending, None);
    let mut session = Session {
        turns: vec![assistant_turn(TurnStatus::AwaitingToolResponse, vec![tool])],
        ..Session::default()
    };

    session
        .complete_tool_item(tool_id, UserMessage::new("approved"))
        .unwrap();

    assert_eq!(
        session.tool_item_status(tool_id),
        Some(ToolItemStatus::Completed)
    );
    assert_eq!(session.tool_item_output(tool_id), Some("approved"));
}

#[test]
fn provider_tool_items_retain_correlation_and_lifecycle() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();

    let tool_id = session
        .append_provider_tool_call("fc_1", "call_1", "read", "{\"path\":\"src/lib.rs\"}")
        .unwrap();

    session
        .prepare_provider_tool(
            tool_id,
            crate::tool::GateRequest::new(serde_json::json!({})),
        )
        .unwrap();
    session.start_provider_tool_item(tool_id).unwrap();
    session
        .settle_provider_tool(
            tool_id,
            crate::tool::ToolResult::from_execution(Ok("Read lines 1-1.".into()), true),
        )
        .unwrap();

    let tool = session.provider_tool_item(tool_id).unwrap();
    assert_eq!(tool.provider_item_id(), Some("fc_1"));
    assert_eq!(tool.call_id(), Some("call_1"));
    assert_eq!(tool.status(), ToolItemStatus::Completed);
    assert_eq!(tool.output(), Some("Read lines 1-1."));
}

#[test]
fn successful_result_cannot_bypass_approval() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();
    let tool_id = session
        .append_provider_tool_call("fc_shell", "call_shell", "shell", r#"{"command":"pwd"}"#)
        .unwrap();

    session
        .prepare_provider_tool(
            tool_id,
            crate::tool::GateRequest {
                arguments: serde_json::from_str(
                    session.provider_tool_item(tool_id).unwrap().input(),
                )
                .unwrap(),
                approval: Some(crate::tool::ToolApproval {
                    title: "Run shell command".into(),
                    details: serde_json::json!({}),
                }),
                exclusive_resource: None,
            },
        )
        .unwrap();
    let result = session.settle_provider_tool(
        tool_id,
        crate::tool::ToolResult::from_execution(Ok("unauthorized output".into()), true),
    );

    assert_eq!(result, Err(ToolItemUpdateError::InvalidToolStatus));
    assert_eq!(
        session.tool_item_status(tool_id),
        Some(ToolItemStatus::AwaitingApproval)
    );
    assert_eq!(session.tool_item_output(tool_id), None);
}

#[test]
fn provider_tool_items_can_be_found_and_updated_by_provider_item_id() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();
    let tool_id = session
        .append_provider_tool_call("fc_1", "call_1", "read", "")
        .unwrap();

    session
        .set_provider_tool_item_input_by_provider_item_id("fc_1", "{\"path\":\"src/lib.rs\"}")
        .unwrap();

    let tool = session
        .provider_tool_item_by_provider_item_id("fc_1")
        .unwrap();
    assert_eq!(tool.id, tool_id);
    assert_eq!(tool.input, "{\"path\":\"src/lib.rs\"}");
}

#[test]
fn provider_tool_call_reusing_a_session_call_id_is_refused() {
    let mut session = Session::default();
    let user = session
        .create_pending_user_turn(UserMessage::new("hello"))
        .unwrap();
    session.start_user_turn_materialization(user).unwrap();
    session
        .attach_user_turn_snapshots(
            user,
            vec![user_read_tool_item("call_miso_read_0123456789abcdef")],
        )
        .unwrap();
    session.start_assistant_turn().unwrap();
    let first = session
        .append_provider_tool_call("fc_1", "call_1", "read", "")
        .unwrap();
    session
        .prepare_provider_tool(first, crate::tool::GateRequest::new(serde_json::json!({})))
        .unwrap();
    session.start_provider_tool_item(first).unwrap();
    session
        .settle_provider_tool(
            first,
            crate::tool::ToolResult::from_execution(Ok("done".into()), true),
        )
        .unwrap();
    session.finalize_assistant_turn().unwrap();

    session.start_assistant_turn().unwrap();
    for reused in ["call_1", "call_miso_read_0123456789abcdef"] {
        assert!(matches!(
            session.append_provider_tool_call("fc_2", reused, "read", ""),
            Err(AssistantTurnUpdateError::InvalidToolCall)
        ));
    }
    session
        .append_provider_tool_call("fc_2", "call_2", "read", "")
        .unwrap();
    session.validate().unwrap();
}

#[test]
fn provider_tool_item_lookup_uses_the_open_assistant_turn() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();
    let first = session
        .append_provider_tool_call("fc_1", "call_1", "read", "first")
        .unwrap();
    session
        .prepare_provider_tool(first, crate::tool::GateRequest::new(serde_json::json!({})))
        .unwrap();
    session.start_provider_tool_item(first).unwrap();
    session
        .settle_provider_tool(
            first,
            crate::tool::ToolResult::from_execution(Ok("done".into()), true),
        )
        .unwrap();
    session.finalize_assistant_turn().unwrap();

    session.start_assistant_turn().unwrap();
    let second = session
        .append_provider_tool_call("fc_1", "call_2", "read", "second")
        .unwrap();

    assert_eq!(
        session
            .provider_tool_item_by_provider_item_id("fc_1")
            .map(|tool| tool.id),
        Some(second)
    );
}

#[test]
fn unfinished_legacy_tool_records_are_rejected() {
    let error = serde_json::from_value::<ToolItem>(serde_json::json!({
        "id": Uuid::nil(),
        "name": "approval",
        "status": "Pending",
        "input": "approve?",
        "output": null
    }))
    .unwrap_err();

    assert!(error.to_string().contains("format"));
}

#[test]
fn append_tool_call_rejects_non_streaming_turns() {
    let mut session = Session::default();

    let result = session.append_tool_call("approval", "Need approval?", ToolItemStatus::Pending);

    assert_eq!(
        result,
        Err(AssistantTurnUpdateError::NoStreamingAssistantTurn)
    );
}

#[test]
fn finalize_assistant_turn_rejects_awaiting_tool_response_turns() {
    let mut session = Session {
        turns: vec![assistant_turn(TurnStatus::AwaitingToolResponse, vec![])],
        ..Session::default()
    };

    let result = session.finalize_assistant_turn();

    assert_eq!(
        result,
        Err(AssistantTurnUpdateError::NoStreamingAssistantTurn)
    );
}

#[test]
fn complete_tool_item_rejects_unknown_tool_item() {
    let mut session = Session {
        turns: vec![assistant_turn(
            TurnStatus::AwaitingToolResponse,
            vec![response_item("assistant")],
        )],
        ..Session::default()
    };

    let result = session.complete_tool_item(Uuid::new_v4(), UserMessage::new("approved"));

    assert_eq!(result, Err(ToolItemUpdateError::UnknownToolItem));
}

#[test]
fn complete_tool_item_rejects_terminal_tool_item() {
    let (tool_id, tool) = tool_item(ToolItemStatus::Completed, Some("approved"));
    let mut session = Session {
        turns: vec![assistant_turn(TurnStatus::AwaitingToolResponse, vec![tool])],
        ..Session::default()
    };

    let result = session.complete_tool_item(tool_id, UserMessage::new("second answer"));

    assert_eq!(result, Err(ToolItemUpdateError::TerminalToolItem));
}

#[test]
fn complete_tool_item_rejects_running_tool_item() {
    let (tool_id, tool) = tool_item(ToolItemStatus::Running, None);
    let mut session = Session {
        turns: vec![assistant_turn(TurnStatus::AwaitingToolResponse, vec![tool])],
        ..Session::default()
    };

    let result = session.complete_tool_item(tool_id, UserMessage::new("approved"));

    assert_eq!(result, Err(ToolItemUpdateError::RunningToolItem));
}

#[test]
fn cancel_running_tool_items_marks_running_tools_cancelled() {
    let (running_id, running_tool) = tool_item(ToolItemStatus::Running, None);
    let (pending_id, pending_tool) = tool_item(ToolItemStatus::Pending, None);
    let mut session = Session {
        turns: vec![assistant_turn(
            TurnStatus::Streaming,
            vec![running_tool, pending_tool],
        )],
        ..Session::default()
    };

    assert!(session.cancel_running_tool_items());

    assert_eq!(
        session.tool_item_status(running_id),
        Some(ToolItemStatus::Interrupted)
    );
    assert_eq!(
        session.tool_item_status(pending_id),
        Some(ToolItemStatus::Cancelled)
    );
    assert!(!session.has_running_tool_item());
}

#[test]
fn recover_awaiting_tool_response_turns_interrupts_and_cancels_open_tools_only() {
    let (pending_id, pending_tool) = tool_item(ToolItemStatus::Pending, None);
    let (running_id, running_tool) = tool_item(ToolItemStatus::Running, None);
    let (completed_id, completed_tool) = tool_item(ToolItemStatus::Completed, Some("done"));
    let mut session = Session {
        turns: vec![assistant_turn(
            TurnStatus::AwaitingToolResponse,
            vec![pending_tool, running_tool, completed_tool],
        )],
        ..Session::default()
    };

    assert!(session.recover_awaiting_tool_response_turns());

    let Turn::Assistant(assistant) = &session.turns[0] else {
        panic!("expected assistant turn");
    };
    assert_eq!(assistant.status(), TurnStatus::Interrupted);
    assert!(assistant.ended_at().is_some());
    assert_eq!(
        session.tool_item_status(pending_id),
        Some(ToolItemStatus::Cancelled)
    );
    assert_eq!(
        session.tool_item_status(running_id),
        Some(ToolItemStatus::Interrupted)
    );
    assert_eq!(
        session.tool_item_status(completed_id),
        Some(ToolItemStatus::Completed)
    );
    assert_eq!(session.tool_item_output(completed_id), Some("done"));
}

#[test]
fn user_turn_text_joins_user_items_with_blank_lines() {
    let user = UserTurn {
        id: Uuid::new_v4(),
        started_at: Utc::now(),
        ended_at: Utc::now(),
        items: vec![
            UserItem {
                skill_request: None,
                text: "hello".to_string(),
            },
            UserItem {
                skill_request: None,
                text: " world".to_string(),
            },
        ],
        tool_items: Vec::new(),
        status: UserTurnStatus::Done,
    };

    assert_eq!(user.text(), "hello\n\n world");
}

#[test]
fn append_response_text_updates_streaming_assistant_before_later_user_turns() {
    let mut session = Session {
        turns: vec![assistant_turn(
            TurnStatus::Streaming,
            vec![response_item("hello")],
        )],
        ..Session::default()
    };
    session
        .create_pending_user_turn(UserMessage::new("follow up"))
        .unwrap();

    session.append_response_text(" world");

    let Turn::Assistant(assistant) = &session.turns[0] else {
        panic!("expected assistant turn");
    };
    assert_eq!(assistant.response_text(), "hello world");
}

#[test]
fn append_response_text_creates_new_response_after_non_response_items() {
    let mut session = Session {
        turns: vec![assistant_turn(
            TurnStatus::Streaming,
            vec![
                response_item("hello"),
                Item::Tool(ToolItem::fixture(
                    "bash",
                    "pwd",
                    ToolItemStatus::Completed,
                    Some(crate::agent::types::fixture_tool_result(
                        ToolItemStatus::Completed,
                        "/tmp".to_string(),
                    )),
                )),
            ],
        )],
        ..Session::default()
    };

    session.append_response_text(" world");

    let Turn::Assistant(assistant) = &session.turns[0] else {
        panic!("expected assistant turn");
    };
    assert_eq!(assistant.response_text(), "hello world");
    assert!(matches!(assistant.items.last(), Some(Item::Response(_))));
    assert!(matches!(
        assistant.items.as_slice(),
        [Item::Response(_), Item::Tool(_), Item::Response(_)]
    ));
}

#[test]
fn append_reasoning_summary_delta_creates_and_appends_distinct_reasoning_item() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();

    session.append_reasoning_summary_delta(Some("rs_1".to_string()), "I ");
    session.append_response_text("answer");
    session.append_reasoning_summary_delta(Some("rs_2".to_string()), "think");

    let Turn::Assistant(assistant) = &session.turns[0] else {
        panic!("expected assistant turn");
    };
    assert_eq!(assistant.response_text(), "answer");
    assert_eq!(assistant.items.len(), 3);
    let Item::Reasoning(reasoning) = &assistant.items[0] else {
        panic!("expected reasoning item");
    };
    assert_eq!(reasoning.summary, "I ");
    assert_eq!(reasoning.provider_id.as_deref(), Some("rs_1"));
    let Item::Response(response) = &assistant.items[1] else {
        panic!("expected response item");
    };
    assert_eq!(response.text, "answer");
    let Item::Reasoning(reasoning) = &assistant.items[2] else {
        panic!("expected reasoning item");
    };
    assert_eq!(reasoning.summary, "think");
}

#[test]
fn append_reasoning_summary_delta_updates_streaming_assistant_before_later_user_turns() {
    let mut session = Session {
        turns: vec![assistant_turn(
            TurnStatus::Streaming,
            vec![response_item("hello"), reasoning_item("I")],
        )],
        ..Session::default()
    };
    session
        .create_pending_user_turn(UserMessage::new("follow up"))
        .unwrap();

    session.append_reasoning_summary_delta(None, " think");

    let Turn::Assistant(assistant) = &session.turns[0] else {
        panic!("expected assistant turn");
    };
    let Item::Reasoning(reasoning) = &assistant.items[1] else {
        panic!("expected reasoning item");
    };
    assert_eq!(reasoning.summary, "I think");
    assert_eq!(assistant.response_text(), "hello");
}

#[test]
fn start_reasoning_item_creates_empty_running_reasoning_item() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();

    session.start_reasoning_item(Some("rs_1".to_string()));

    let Turn::Assistant(assistant) = &session.turns[0] else {
        panic!("expected assistant turn");
    };
    let Item::Reasoning(reasoning) = &assistant.items[0] else {
        panic!("expected reasoning item");
    };

    assert_eq!(reasoning.status, ReasoningItemStatus::Running);
    assert_eq!(reasoning.provider_id.as_deref(), Some("rs_1"));
    assert!(reasoning.summary.is_empty());
}

#[test]
fn start_reasoning_item_deduplicates_running_provider_id() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();

    session.start_reasoning_item(Some("rs_1".to_string()));
    session.start_reasoning_item(Some("rs_1".to_string()));

    let Turn::Assistant(assistant) = &session.turns[0] else {
        panic!("expected assistant turn");
    };

    assert_eq!(assistant.items.len(), 1);
}

#[test]
fn append_reasoning_summary_delta_updates_started_reasoning_by_provider_id() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();

    session.start_reasoning_item(Some("rs_1".to_string()));
    session.append_response_text("answer");
    session.append_reasoning_summary_delta(Some("rs_1".to_string()), "checked");

    let Turn::Assistant(assistant) = &session.turns[0] else {
        panic!("expected assistant turn");
    };
    let Item::Reasoning(reasoning) = &assistant.items[0] else {
        panic!("expected reasoning item");
    };

    assert_eq!(assistant.items.len(), 2);
    assert_eq!(reasoning.summary, "checked");
}

#[test]
fn complete_reasoning_item_stores_encrypted_content_for_replay() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();

    session.complete_reasoning_item(
        Some("rs_1".to_string()),
        vec!["summary".to_string()],
        vec!["visible".to_string()],
        Some("encrypted".to_string()),
    );

    let Turn::Assistant(assistant) = &session.turns[0] else {
        panic!("expected assistant turn");
    };
    let Item::Reasoning(reasoning) = &assistant.items[0] else {
        panic!("expected reasoning item");
    };

    assert_eq!(reasoning.status, ReasoningItemStatus::Completed);
    assert_eq!(reasoning.provider_id.as_deref(), Some("rs_1"));
    assert_eq!(reasoning.summary, "summary");
    assert_eq!(reasoning.content, vec!["visible".to_string()]);
    assert_eq!(reasoning.encrypted_content.as_deref(), Some("encrypted"));
    assert!(reasoning.started_at.is_some());
    assert!(reasoning.ended_at.is_some());
}

fn user_turn_items(turn: &Turn) -> Option<Vec<&str>> {
    turn.as_user()
        .map(|user| user.items.iter().map(|item| item.text.as_str()).collect())
}

fn user_turn_status(turn: &Turn) -> Option<UserTurnStatus> {
    turn.as_user().map(|user| user.status())
}
#[test]
fn tool_items_serialize_provider_call_ids_and_shell_lifecycle_states() {
    let item = ToolItem::fixture("shell", "pwd", ToolItemStatus::AwaitingApproval, None)
        .with_id(Uuid::nil())
        .with_origin(ToolItemOrigin::user_context("call_123"));

    let json = serde_json::to_string(&item).unwrap();
    let round_trip: ToolItem = serde_json::from_str(&json).unwrap();

    assert!(json.contains("call_123"));
    assert_eq!(round_trip, item);
}

#[test]
fn approving_a_shell_call_creates_a_durable_approved_state() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();
    let tool_id = session
        .append_provider_tool_call("fc_shell", "call_shell", "shell", r#"{"command":"pwd"}"#)
        .unwrap();
    session
        .prepare_provider_tool(
            tool_id,
            crate::tool::GateRequest {
                arguments: serde_json::from_str(
                    session.provider_tool_item(tool_id).unwrap().input(),
                )
                .unwrap(),
                approval: Some(crate::tool::ToolApproval {
                    title: "Run shell command".into(),
                    details: serde_json::json!({}),
                }),
                exclusive_resource: None,
            },
        )
        .unwrap();

    session.approve_provider_tool(tool_id).unwrap();

    assert_eq!(
        session.tool_item_status(tool_id),
        Some(ToolItemStatus::Approved)
    );
}

#[test]
fn cancellation_settles_each_open_state_through_the_common_result() {
    for source_status in [
        ToolItemStatus::AwaitingApproval,
        ToolItemStatus::Approved,
        ToolItemStatus::Running,
    ] {
        let mut session = Session::default();
        session.start_assistant_turn().unwrap();
        let tool_id = session
            .append_provider_tool_call("fc_shell", "call_shell", "shell", r#"{"command":"pwd"}"#)
            .unwrap();
        session
            .prepare_provider_tool(
                tool_id,
                crate::tool::GateRequest {
                    arguments: serde_json::from_str(
                        session.provider_tool_item(tool_id).unwrap().input(),
                    )
                    .unwrap(),
                    approval: Some(crate::tool::ToolApproval {
                        title: "Run shell command".into(),
                        details: serde_json::json!({}),
                    }),
                    exclusive_resource: None,
                },
            )
            .unwrap();
        if source_status != ToolItemStatus::AwaitingApproval {
            session.approve_provider_tool(tool_id).unwrap();
        }
        if source_status == ToolItemStatus::Running {
            session.start_provider_tool_item(tool_id).unwrap();
        }

        let running = source_status == ToolItemStatus::Running;
        session
            .settle_provider_tool(
                tool_id,
                crate::tool::ToolResult::from_execution(
                    Err(crate::tool::ToolError::cancelled()),
                    running,
                ),
            )
            .unwrap();
        assert_eq!(
            session.tool_item_status(tool_id),
            Some(if running {
                ToolItemStatus::Interrupted
            } else {
                ToolItemStatus::Cancelled
            })
        );
        assert_eq!(
            session
                .provider_tool_item(tool_id)
                .unwrap()
                .result()
                .unwrap()
                .status(),
            if running {
                crate::tool::ToolStatus::Interrupted
            } else {
                crate::tool::ToolStatus::Cancelled
            }
        );
    }
}

#[test]
fn interrupting_shell_items_settles_each_open_shell_state() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();
    let awaiting_id = session
        .append_provider_tool_call(
            "fc_awaiting",
            "call_awaiting",
            "shell",
            r#"{"command":"pwd"}"#,
        )
        .unwrap();
    let approved_id = session
        .append_provider_tool_call(
            "fc_approved",
            "call_approved",
            "shell",
            r#"{"command":"pwd"}"#,
        )
        .unwrap();
    let running_id = session
        .append_provider_tool_call(
            "fc_running",
            "call_running",
            "shell",
            r#"{"command":"pwd"}"#,
        )
        .unwrap();
    for tool_id in [awaiting_id, approved_id, running_id] {
        session
            .prepare_provider_tool(
                tool_id,
                crate::tool::GateRequest {
                    arguments: serde_json::from_str(
                        session.provider_tool_item(tool_id).unwrap().input(),
                    )
                    .unwrap(),
                    approval: Some(crate::tool::ToolApproval {
                        title: "Run shell command".into(),
                        details: serde_json::json!({}),
                    }),
                    exclusive_resource: None,
                },
            )
            .unwrap();
    }
    session.approve_provider_tool(approved_id).unwrap();
    session.approve_provider_tool(running_id).unwrap();
    session.start_provider_tool_item(running_id).unwrap();

    assert!(session.interrupt_open_tool_items());

    for (tool_id, expected) in [
        (awaiting_id, ToolItemStatus::Cancelled),
        (approved_id, ToolItemStatus::Cancelled),
        (running_id, ToolItemStatus::Interrupted),
    ] {
        assert_eq!(session.tool_item_status(tool_id), Some(expected));
        assert!(
            session
                .provider_tool_item(tool_id)
                .unwrap()
                .result()
                .is_some()
        );
    }
    session.validate().unwrap();
}

#[test]
fn completed_legacy_tool_records_are_rejected() {
    let error = serde_json::from_value::<ToolItem>(serde_json::json!({
        "id": Uuid::nil(),
        "name": "shell",
        "status": "Completed",
        "input": "pwd",
        "output": null
    }))
    .unwrap_err();

    assert!(error.to_string().contains("format"));
}
