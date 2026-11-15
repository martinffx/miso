use super::tool_item::{ToolItemLifecycle, ToolPreparation};
use super::*;
use crate::config::ProviderKind;
use chrono::Duration;

fn arcs<T: Clone>(values: Vec<T>) -> imbl::Vector<Arc<T>> {
    values.into_iter().map(Arc::new).collect()
}

fn user_turn(status: UserTurnStatus) -> Turn {
    let now = Utc::now();
    Turn::User(UserTurn {
        id: Uuid::new_v4(),
        started_at: now,
        ended_at: now,
        items: arcs(vec![UserItem {
            skill_request: None,
            text: "hello".to_string(),
        }]),
        tool_items: imbl::Vector::new(),
        status,
    })
}

fn session_json_with_user_tool_item(tool_item: &ToolItem) -> serde_json::Value {
    let now = Utc::now();
    serde_json::json!({
        "kind": { "Root": {} },
        "id": Uuid::new_v4(),
        "todos": [],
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
        items: arcs(items),
        status: status.at(started_at),
    })
}

fn response_item(text: &str) -> Item {
    Item::Response(ResponseItem {
        id: Uuid::new_v4(),
        text: text.into(),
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
    session.assert_round_trips_for_test();
    let replay = Session::from_json_for_test(&serde_json::to_string(&session).unwrap()).unwrap();
    assert_eq!(session.turns(), replay.turns());
}

#[test]
fn user_skill_results_reject_invalid_ownership_status_and_correlation() {
    for variant in 0..3 {
        let mut session = Session::default();
        let turn = session
            .create_pending_user_turn(UserMessage::new("/review"))
            .unwrap();
        session.start_user_turn_materialization(turn).unwrap();
        let mut tool = user_read_tool_item("skill_1");
        tool.name = "skill".into();
        match variant {
            0 => tool.origin = ToolItemOrigin::provider("provider", "skill_1"),
            // A settled-but-not-Completed result: `ToolItemLifecycle`
            // (miso-0ff.27) no longer lets a `status` tag disagree with the
            // actual result it carries, so "Failed instead of Completed" is
            // now exercised via a genuine `Failed` result rather than a
            // status field poked independently of its output.
            1 => {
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
            _ => tool.lifecycle = ToolLifecycle::pending(),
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
    let Turn::User(user) = &*session.turns[0] else {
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
    assert_eq!(
        session.settings.model,
        crate::config::Config::default().model
    );
}

#[test]
fn session_default_ids_are_unique() {
    let first = Session::default();
    let second = Session::default();

    assert_ne!(first.id, second.id);
}

#[test]
fn with_settings_preserves_requested_model() {
    let session = Session::with_settings(CallSettings::with_model(
        "openrouter/custom/model".parse().unwrap(),
    ));

    assert_eq!(
        session.settings().model,
        "openrouter/custom/model".parse().unwrap()
    );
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
    let Turn::User(user) = &*session.turns[0] else {
        panic!("expected user turn");
    };
    assert_eq!(user.started_at(), user.ended_at());
    assert_eq!(user.status(), UserTurnStatus::Pending);
}

#[test]
fn session_serde_omits_runtime_settings() {
    let base = Utc::now();
    let session = Session {
        kind: SessionKind::root(),
        todos: imbl::Vector::new(),
        id: Uuid::new_v4(),
        turns: arcs(vec![
            Turn::User(UserTurn {
                id: Uuid::new_v4(),
                started_at: base,
                ended_at: base,
                items: arcs(vec![UserItem {
                    skill_request: None,
                    text: "hello".to_string(),
                }]),
                tool_items: imbl::Vector::new(),
                status: UserTurnStatus::Done,
            }),
            Turn::Assistant(AssistantTurn {
                id: Uuid::new_v4(),
                started_at: base,
                items: arcs(vec![response_item("world")]),
                status: AssistantTurnStatus::Finalized {
                    ended_at: base + Duration::seconds(1),
                },
            }),
        ]),
        settings: CallSettings::with_model("openai/gpt-5.5".parse().unwrap()),
        accumulation: Accumulation::Closed,
        pending_restorations: imbl::Vector::new(),
        live: LiveState::default(),
    };

    let json = serde_json::to_string(&session).unwrap();
    let round_trip = Session::from_json_for_test(&json).unwrap();

    assert!(!json.contains("settings"));
    assert_eq!(round_trip.id(), session.id());
    assert_eq!(round_trip.turns(), session.turns());
    assert_eq!(round_trip.settings(), &CallSettings::default());
}

#[test]
fn session_serde_accepts_records_without_runtime_settings() {
    let json = serde_json::json!({
        "kind": { "Root": {} },
        "id": Uuid::nil(),
        "turns": []
    });

    let session = Session::from_value_for_test(json).unwrap();

    assert_eq!(session.id(), Uuid::nil());
    assert_eq!(session.settings(), &CallSettings::default());
}

/// `kind` is required, so a delegated child can never load as a root because
/// its `delegation` key went missing.
#[test]
fn session_without_a_kind_is_rejected() {
    let error = Session::from_value_for_test(serde_json::json!({"id": Uuid::nil(), "turns": []}))
        .unwrap_err();

    assert!(error.contains("missing field `kind`"), "{error}");
}

#[test]
fn session_kind_round_trips_every_variant() {
    use crate::agent::types::{AssignmentProvenance, DelegatedAssignment, DelegationMetadata};
    let delegated = SessionKind::Delegated(Arc::new(DelegationMetadata::new(
        Uuid::new_v4(),
        "spawn-1".into(),
        "general".into(),
        None,
        DelegatedAssignment {
            provenance: AssignmentProvenance::DelegatingAssistant,
            text: "Inspect".into(),
        },
        "Inspection".into(),
    )));
    for kind in [SessionKind::root(), delegated] {
        let encoded = serde_json::to_value(&kind).unwrap();
        assert_eq!(
            serde_json::from_value::<SessionKind>(encoded).unwrap(),
            kind
        );
    }
    assert_eq!(
        serde_json::to_value(SessionKind::root()).unwrap(),
        serde_json::json!({ "Root": {} })
    );
}

#[test]
fn assistant_turn_status_round_trips_every_variant_and_needs_ended_at_when_terminal() {
    let ended_at = Utc::now();
    for status in [
        AssistantTurnStatus::Streaming,
        AssistantTurnStatus::AwaitingToolResponse,
        AssistantTurnStatus::Finalized { ended_at },
        AssistantTurnStatus::Interrupted { ended_at },
    ] {
        let encoded = serde_json::to_value(status).unwrap();
        assert_eq!(
            serde_json::from_value::<AssistantTurnStatus>(encoded).unwrap(),
            status
        );
    }
    assert_eq!(
        serde_json::to_value(AssistantTurnStatus::Streaming).unwrap(),
        serde_json::json!("Streaming")
    );
    // A terminal status without its `ended_at` is not a value of the type.
    for raw in [
        serde_json::json!("Finalized"),
        serde_json::json!({"Interrupted": {}}),
    ] {
        serde_json::from_value::<AssistantTurnStatus>(raw.clone())
            .expect_err(&format!("expected {raw} to be rejected"));
    }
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
    invalid.lifecycle = ToolLifecycle::pending();

    let result =
        session.attach_user_turn_snapshots(turn_id, vec![user_read_tool_item("read_1"), invalid]);

    assert_eq!(result, Err(UserTurnUpdateError::InvalidUserSnapshot));
    let Turn::User(user) = &*session.turns[0] else {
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
    let Turn::User(user) = &*session.turns[0] else {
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
    let Turn::User(user) = &*session.turns[1] else {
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
        turns: arcs(vec![first, user_turn(UserTurnStatus::Ready), second]),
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
        turns: arcs(vec![
            user_turn(UserTurnStatus::Pending),
            user_turn(UserTurnStatus::Pending),
        ]),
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
        turns: arcs(vec![
            user_turn(UserTurnStatus::Submitting),
            user_turn(UserTurnStatus::Submitting),
        ]),
        ..Session::default()
    };

    assert!(session.validate().is_ok());
}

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

#[test]
fn assistant_turn_start_append_finalize_and_in_flight_detection() {
    let mut session = Session::default();

    assert!(!session.is_in_flight());
    session.start_assistant_turn().unwrap();
    assert!(session.is_in_flight());

    let Turn::Assistant(assistant) = &*session.turns[0] else {
        panic!("expected assistant turn");
    };
    assert_eq!(assistant.status(), TurnStatus::Streaming);
    assert_eq!(assistant.response_text(), "");
    assert!(assistant.ended_at().is_none());

    session.append_response_text("hello");
    session.append_response_text(" world");
    session.finalize_assistant_turn().unwrap();

    let Turn::Assistant(assistant) = &*session.turns[0] else {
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

    let Turn::Assistant(assistant) = &*session.turns[0] else {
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
        items: arcs(vec![response_item("hello"), response_item(" world")]),
        status: AssistantTurnStatus::Finalized {
            ended_at: Utc::now(),
        },
    };

    assert_eq!(assistant.response_text(), "hello world");
}

#[test]
fn complete_tool_item_updates_matching_output_and_status() {
    let (tool_id, mut tool) = tool_item(ToolItemStatus::Pending, None);
    let Item::Tool(prepared) = &mut tool else {
        unreachable!()
    };
    prepared.lifecycle =
        ToolItemLifecycle::Pending(ToolPreparation::Prepared(serde_json::json!({}))).into();
    let mut session = Session {
        turns: arcs(vec![assistant_turn(
            TurnStatus::AwaitingToolResponse,
            vec![tool],
        )]),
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
    assert_eq!(tool.call_id(), "call_1");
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
                approval: Some(crate::tool::ApprovalRequest {
                    shell: None,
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
fn a_denial_is_refused_once_the_call_is_approved() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();
    let gated = |session: &mut Session, call: &str| {
        let id = session
            .append_provider_tool_call(call, call, "shell", r#"{"command":"pwd"}"#)
            .unwrap();
        session
            .prepare_provider_tool(
                id,
                crate::tool::GateRequest {
                    arguments: serde_json::json!({"command":"pwd"}),
                    approval: Some(crate::tool::ApprovalRequest {
                        shell: None,
                        title: "Run shell command".into(),
                        details: serde_json::json!({}),
                    }),
                    exclusive_resource: None,
                },
            )
            .unwrap();
        session.approve_provider_tool(id, Approver::Auto).unwrap();
        id
    };
    let denied = || crate::tool::ToolResult::Denied {
        message: "no".into(),
    };

    // A permission rule approved it first: a later denial is stale and changes nothing.
    let approved = gated(&mut session, "fc_a");
    assert_eq!(
        session.settle_provider_tool(approved, denied()),
        Err(ToolItemUpdateError::InvalidToolStatus)
    );
    assert_eq!(
        session.tool_item_status(approved),
        Some(ToolItemStatus::Approved)
    );

    // Once running, a denial is too late.
    let running = gated(&mut session, "fc_b");
    session.start_provider_tool_item(running).unwrap();
    assert_eq!(
        session.settle_provider_tool(running, denied()),
        Err(ToolItemUpdateError::InvalidToolStatus)
    );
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
    session.assert_round_trips_for_test();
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
        turns: arcs(vec![assistant_turn(
            TurnStatus::AwaitingToolResponse,
            vec![],
        )]),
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
        turns: arcs(vec![assistant_turn(
            TurnStatus::AwaitingToolResponse,
            vec![response_item("assistant")],
        )]),
        ..Session::default()
    };

    let result = session.complete_tool_item(Uuid::new_v4(), UserMessage::new("approved"));

    assert_eq!(result, Err(ToolItemUpdateError::UnknownToolItem));
}

#[test]
fn complete_tool_item_rejects_terminal_tool_item() {
    let (tool_id, tool) = tool_item(ToolItemStatus::Completed, Some("approved"));
    let mut session = Session {
        turns: arcs(vec![assistant_turn(
            TurnStatus::AwaitingToolResponse,
            vec![tool],
        )]),
        ..Session::default()
    };

    let result = session.complete_tool_item(tool_id, UserMessage::new("second answer"));

    assert_eq!(result, Err(ToolItemUpdateError::TerminalToolItem));
}

#[test]
fn complete_tool_item_rejects_running_tool_item() {
    let (tool_id, tool) = tool_item(ToolItemStatus::Running, None);
    let mut session = Session {
        turns: arcs(vec![assistant_turn(
            TurnStatus::AwaitingToolResponse,
            vec![tool],
        )]),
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
        turns: arcs(vec![assistant_turn(
            TurnStatus::Streaming,
            vec![running_tool, pending_tool],
        )]),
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
        turns: arcs(vec![assistant_turn(
            TurnStatus::AwaitingToolResponse,
            vec![pending_tool, running_tool, completed_tool],
        )]),
        ..Session::default()
    };

    assert!(session.recover_awaiting_tool_response_turns());

    let Turn::Assistant(assistant) = &*session.turns[0] else {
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
        items: arcs(vec![
            UserItem {
                skill_request: None,
                text: "hello".to_string(),
            },
            UserItem {
                skill_request: None,
                text: " world".to_string(),
            },
        ]),
        tool_items: imbl::Vector::new(),
        status: UserTurnStatus::Done,
    };

    assert_eq!(user.text(), "hello\n\n world");
}

#[test]
fn append_response_text_updates_streaming_assistant_before_later_user_turns() {
    let mut session = Session {
        turns: arcs(vec![assistant_turn(
            TurnStatus::Streaming,
            vec![response_item("hello")],
        )]),
        ..Session::default()
    };
    session
        .create_pending_user_turn(UserMessage::new("follow up"))
        .unwrap();

    session.append_response_text(" world");

    let Turn::Assistant(assistant) = &*session.turns[0] else {
        panic!("expected assistant turn");
    };
    assert_eq!(assistant.response_text(), "hello world");
}

#[test]
fn append_response_text_creates_new_response_after_non_response_items() {
    let mut session = Session {
        turns: arcs(vec![assistant_turn(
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
        )]),
        ..Session::default()
    };

    session.append_response_text(" world");

    let Turn::Assistant(assistant) = &*session.turns[0] else {
        panic!("expected assistant turn");
    };
    assert_eq!(assistant.response_text(), "hello world");
    assert!(matches!(
        assistant.items.last().map(|item| &**item),
        Some(Item::Response(_))
    ));
    assert!(matches!(
        assistant
            .items
            .iter()
            .map(|item| &**item)
            .collect::<Vec<_>>()[..],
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

    let Turn::Assistant(assistant) = &*session.turns[0] else {
        panic!("expected assistant turn");
    };
    assert_eq!(assistant.response_text(), "answer");
    assert_eq!(assistant.items.len(), 3);
    let Item::Reasoning(reasoning) = &*assistant.items[0] else {
        panic!("expected reasoning item");
    };
    assert_eq!(reasoning.summary, "I ");
    assert_eq!(reasoning.provider_id.as_deref(), Some("rs_1"));
    let Item::Response(response) = &*assistant.items[1] else {
        panic!("expected response item");
    };
    assert_eq!(response.text, "answer");
    let Item::Reasoning(reasoning) = &*assistant.items[2] else {
        panic!("expected reasoning item");
    };
    assert_eq!(reasoning.summary, "think");
}

#[test]
fn append_reasoning_summary_delta_updates_streaming_assistant_before_later_user_turns() {
    let mut session = Session {
        turns: arcs(vec![assistant_turn(
            TurnStatus::Streaming,
            vec![response_item("hello"), reasoning_item("I")],
        )]),
        ..Session::default()
    };
    session
        .create_pending_user_turn(UserMessage::new("follow up"))
        .unwrap();

    session.append_reasoning_summary_delta(None, " think");

    let Turn::Assistant(assistant) = &*session.turns[0] else {
        panic!("expected assistant turn");
    };
    let Item::Reasoning(reasoning) = &*assistant.items[1] else {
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

    let Turn::Assistant(assistant) = &*session.turns[0] else {
        panic!("expected assistant turn");
    };
    let Item::Reasoning(reasoning) = &*assistant.items[0] else {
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

    let Turn::Assistant(assistant) = &*session.turns[0] else {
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

    let Turn::Assistant(assistant) = &*session.turns[0] else {
        panic!("expected assistant turn");
    };
    let Item::Reasoning(reasoning) = &*assistant.items[0] else {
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

    let Turn::Assistant(assistant) = &*session.turns[0] else {
        panic!("expected assistant turn");
    };
    let Item::Reasoning(reasoning) = &*assistant.items[0] else {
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
                approval: Some(crate::tool::ApprovalRequest {
                    shell: None,
                    title: "Run shell command".into(),
                    details: serde_json::json!({}),
                }),
                exclusive_resource: None,
            },
        )
        .unwrap();

    session
        .approve_provider_tool(tool_id, Approver::Auto)
        .unwrap();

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
                    approval: Some(crate::tool::ApprovalRequest {
                        shell: None,
                        title: "Run shell command".into(),
                        details: serde_json::json!({}),
                    }),
                    exclusive_resource: None,
                },
            )
            .unwrap();
        if source_status != ToolItemStatus::AwaitingApproval {
            session
                .approve_provider_tool(tool_id, Approver::Auto)
                .unwrap();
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
                    approval: Some(crate::tool::ApprovalRequest {
                        shell: None,
                        title: "Run shell command".into(),
                        details: serde_json::json!({}),
                    }),
                    exclusive_resource: None,
                },
            )
            .unwrap();
    }
    session
        .approve_provider_tool(approved_id, Approver::Auto)
        .unwrap();
    session
        .approve_provider_tool(running_id, Approver::Auto)
        .unwrap();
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
    session.assert_round_trips_for_test();
}

fn shell_rule(text: &str) -> PermissionRule {
    PermissionRule::try_from(text.to_owned()).expect("valid rule")
}

fn rule_texts(session: &Session) -> Vec<String> {
    session
        .shell_rules()
        .iter()
        .map(ToString::to_string)
        .collect()
}

fn delegated_session() -> Session {
    Session::delegated(
        Default::default(),
        DelegationMetadata::new(
            Uuid::new_v4(),
            "spawn-1".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "Inspect the code".into(),
            },
            "Inspection".into(),
        ),
    )
}

#[test]
fn legacy_session_without_permissions_deserializes_empty() {
    let json = serde_json::to_string(&Session::default()).unwrap();
    assert!(
        !json.contains("permissions"),
        "an empty rule set is omitted from the record: {json}"
    );
    let session = Session::from_json_for_test(&json).unwrap();
    assert!(session.shell_rules().is_empty());
}

#[test]
fn root_session_shell_rules_serialize_and_load() {
    let mut session = Session::default();
    session
        .add_shell_rules(&[shell_rule("cargo test *"), shell_rule("make")])
        .unwrap();

    let json = serde_json::to_value(&session).unwrap();
    assert_eq!(
        json["kind"],
        serde_json::json!({ "Root": { "shell": ["cargo test *", "make"] } })
    );
    let loaded = Session::from_value_for_test(json).unwrap();
    assert_eq!(loaded, session);
    assert_eq!(rule_texts(&loaded), ["cargo test *", "make"]);
}

#[test]
fn root_transitions_add_and_remove_rules() {
    let mut session = Session::default();
    session
        .add_shell_rules(&[shell_rule("ls *"), shell_rule("ls  *")])
        .unwrap();
    session.add_shell_rules(&[shell_rule("make")]).unwrap();
    assert_eq!(rule_texts(&session), ["ls *", "make"]);

    // Removal is exact: `make *` is not `make`.
    assert!(!session.remove_shell_rule(&shell_rule("make *")).unwrap());
    assert!(session.remove_shell_rule(&shell_rule("make")).unwrap());
    assert_eq!(rule_texts(&session), ["ls *"]);

    assert!(session.remove_shell_rule(&shell_rule("ls *")).unwrap());
    assert!(session.shell_rules().is_empty());
}

#[test]
fn add_shell_rules_over_the_bound_is_refused_and_changes_nothing() {
    use crate::agent::shell_permissions::MAX_SESSION_PERMISSION_RULES;

    let mut session = Session::default();
    let full: Vec<_> = (0..MAX_SESSION_PERMISSION_RULES)
        .map(|n| shell_rule(&format!("cmd{n}")))
        .collect();
    session.add_shell_rules(&full).unwrap();

    let result = session.add_shell_rules(&[shell_rule("one-too-many")]);
    assert!(matches!(
        result,
        Err(SessionValidationError::InvalidShellRules(_))
    ));
    assert_eq!(
        session.shell_rules().iter().count(),
        MAX_SESSION_PERMISSION_RULES
    );
    // A rule that is already present still fits.
    session.add_shell_rules(&[shell_rule("cmd0")]).unwrap();
}

#[test]
fn delegated_session_transitions_refuse_shell_rules() {
    let mut child = delegated_session();
    assert!(matches!(
        child.add_shell_rules(&[shell_rule("ls *")]),
        Err(SessionValidationError::InvalidShellRules(_))
    ));
    assert!(matches!(
        child.remove_shell_rule(&shell_rule("ls *")),
        Err(SessionValidationError::InvalidShellRules(_))
    ));
    assert!(child.shell_rules().is_empty());
    child.assert_round_trips_for_test();
}

#[test]
fn stored_shell_rules_that_do_not_load_are_dropped_not_fatal() {
    use crate::agent::shell_permissions::MAX_SESSION_PERMISSION_RULES;

    let mut value = serde_json::to_value(Session::default()).unwrap();
    let too_many: Vec<String> = (0..=MAX_SESSION_PERMISSION_RULES)
        .map(|n| format!("cmd{n}"))
        .collect();
    value["kind"] = serde_json::json!({ "Root": { "shell": too_many } });
    let session = Session::from_value_for_test(value).expect("loads");
    assert_eq!(
        session.shell_rules().iter().count(),
        MAX_SESSION_PERMISSION_RULES
    );

    let mut value = serde_json::to_value(Session::default()).unwrap();
    value["kind"] = serde_json::json!({ "Root": { "shell": ["cargo * test", "make *"] } });
    let session = Session::from_value_for_test(value).expect("loads");
    assert_eq!(session.shell_rules().iter().count(), 1);
}

fn gate_request() -> crate::tool::GateRequest {
    crate::tool::GateRequest {
        arguments: serde_json::json!({"command":"pwd"}),
        approval: Some(crate::tool::ApprovalRequest {
            shell: None,
            title: "Run shell command".into(),
            details: serde_json::json!({}),
        }),
        exclusive_resource: None,
    }
}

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

const QUESTION_INPUT: &str =
    r#"{"questions":[{"id":"q","question":"Choose?","options":[{"label":"Yes"}]}]}"#;

fn session_asking(input: &str) -> (Session, ItemId) {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();
    let id = session
        .append_provider_tool_call("fc_q", "call_q", "question", input)
        .unwrap();
    session.ask_provider_question(id).unwrap();
    (session, id)
}

#[test]
fn an_asked_question_is_offered_once_the_response_is_complete() {
    let (mut session, id) = session_asking(QUESTION_INPUT);

    // It is open and in progress, but nothing is offered while the response streams.
    assert_eq!(session.tool_item_status(id), Some(ToolItemStatus::Running));
    assert!(session.has_open_tool_item());
    assert!(session.asked_questions().is_empty());

    assert!(session.await_tool_response());
    let asked = session.asked_questions();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].0, id);
    assert_eq!(asked[0].1.questions[0].id, "q");
}

#[test]
fn an_asked_question_is_listed_while_an_approval_waits() {
    let (mut session, question) = session_asking(QUESTION_INPUT);
    let shell = session
        .append_provider_tool_call("fc_s", "call_s", "shell", r#"{"command":"pwd"}"#)
        .unwrap();
    session
        .prepare_provider_tool(shell, gate_request())
        .unwrap();
    assert!(session.await_tool_response());

    // Which to show first is the UI's rule; the Session lists both.
    assert_eq!(session.awaiting_approvals().len(), 1);
    let listed = |session: &Session| -> Vec<ItemId> {
        session
            .asked_questions()
            .iter()
            .map(|(id, _)| *id)
            .collect()
    };
    assert_eq!(listed(&session), vec![question]);

    session
        .approve_provider_tool(shell, Approver::Auto)
        .unwrap();
    assert!(session.awaiting_approvals().is_empty());
    assert_eq!(listed(&session), vec![question]);
}

#[test]
fn answering_settles_the_question_and_interrupting_withdraws_it() {
    let (mut answered, id) = session_asking(QUESTION_INPUT);
    assert!(answered.await_tool_response());
    answered
        .settle_provider_tool(
            id,
            crate::tool::ToolResult::Completed {
                output: crate::tool::ToolOutput::from("answer"),
            },
        )
        .unwrap();
    assert_eq!(
        answered.tool_item_status(id),
        Some(ToolItemStatus::Completed)
    );
    assert!(answered.asked_questions().is_empty());
    assert!(!answered.has_open_tool_item());

    let (mut withdrawn, id) = session_asking(QUESTION_INPUT);
    assert!(withdrawn.await_tool_response());
    withdrawn.interrupt_assistant_turn();
    assert_eq!(
        withdrawn.tool_item_status(id),
        Some(ToolItemStatus::Interrupted)
    );
    assert!(withdrawn.asked_questions().is_empty());
}

#[test]
fn only_a_question_call_can_be_asked_and_a_stored_one_must_be_a_question() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();
    let shell = session
        .append_provider_tool_call("fc_s", "call_s", "shell", "{}")
        .unwrap();
    assert!(session.ask_provider_question(shell).is_err());

    // A Question lifecycle on another tool is rejected when a stored session is parsed.
    let (mut stored, id) = session_asking(QUESTION_INPUT);
    let Some(Turn::Assistant(turn)) = stored.turns.back_mut().map(Arc::make_mut) else {
        unreachable!()
    };
    let Item::Tool(tool) = Arc::make_mut(&mut turn.items[0]) else {
        unreachable!()
    };
    assert_eq!(tool.id, id);
    tool.name = "shell".into();
    assert!(stored.validate().is_err());
}

#[test]
fn every_asked_question_is_listed_whatever_else_waits_and_a_withdrawn_one_is_not() {
    let (mut session, question) = session_asking(QUESTION_INPUT);
    let second = session
        .append_provider_tool_call("fc_q2", "call_q2", "question", QUESTION_INPUT)
        .unwrap();
    session.ask_provider_question(second).unwrap();
    let shell = session
        .append_provider_tool_call("fc_s", "call_s", "shell", r#"{"command":"pwd"}"#)
        .unwrap();
    session
        .prepare_provider_tool(shell, gate_request())
        .unwrap();

    // Nothing is offered while the response streams.
    assert!(session.asked_questions().is_empty());
    assert!(session.await_tool_response());

    // An approval is waiting, yet both questions can be answered, in call order.
    assert_eq!(session.awaiting_approvals().len(), 1);
    let listed: Vec<_> = session
        .asked_questions()
        .iter()
        .map(|(id, _)| *id)
        .collect();
    assert_eq!(listed, vec![question, second]);

    session.interrupt_assistant_turn();
    assert!(session.asked_questions().is_empty());
}

#[test]
fn completed_reasoning_is_tagged_with_the_session_provider() {
    let mut session = Session::with_settings(CallSettings::with_model(
        "openrouter/moonshotai/kimi-k3".parse().unwrap(),
    ));
    session.start_assistant_turn().unwrap();

    session.append_reasoning_summary_delta(Some("rs_1".into()), "thinking");
    session.complete_reasoning_item(Some("rs_1".into()), vec![], vec![], None);
    session.complete_reasoning_item(Some("rs_2".into()), vec!["late".into()], vec![], None);

    let Turn::Assistant(assistant) = &*session.turns[0] else {
        panic!("expected assistant turn");
    };
    let providers: Vec<_> = assistant
        .items
        .iter()
        .map(|item| match &**item {
            Item::Reasoning(reasoning) => reasoning.provider(),
            _ => panic!("expected reasoning items"),
        })
        .collect();
    assert_eq!(
        providers,
        [
            Some(ProviderKind::OpenRouter),
            Some(ProviderKind::OpenRouter)
        ]
    );
}

#[test]
fn durable_snapshot_of_a_root_session_carries_the_settings_model() {
    let model: ModelId = "openrouter/moonshotai/kimi-k3".parse().unwrap();
    let session = Session::with_settings(CallSettings::with_model(model.clone()));

    let json = serde_json::to_value(session.durable_snapshot()).unwrap();

    assert_eq!(json["kind"]["Root"]["model"], model.to_string());
}

#[test]
fn delegated_session_serializes_no_model() {
    let session = delegated_session();
    let json = serde_json::to_value(session.durable_snapshot()).unwrap();

    assert!(json["kind"]["Delegated"].get("model").is_none());
    assert!(json["kind"].get("Root").is_none());
}

/// A Session of finished user/assistant turn pairs ending in a Streaming
/// assistant turn, so a mutation has many untouched turns around it.
fn session_with_many_turns(pairs: usize) -> Session {
    let mut session = Session::default();
    for index in 0..pairs {
        session
            .create_pending_user_turn(UserMessage::new(format!("question {index}")))
            .unwrap();
        let ready = session.pending_user_turn_id().unwrap();
        session.mark_user_turn_ready(ready).unwrap();
        let selected = session.select_ready_user_turns();
        session.mark_submitting_user_turns_done(&selected).unwrap();
        session.start_assistant_turn().unwrap();
        session.append_response_text("answer");
        if index + 1 < pairs {
            session.finalize_assistant_turn().unwrap();
        }
    }
    session
}

/// Every turn in `before[..untouched]` is the very same allocation in `after`.
fn assert_turns_shared(before: &Session, after: &Session, untouched: usize) {
    assert!(untouched > 0);
    for index in 0..untouched {
        assert!(
            Arc::ptr_eq(&before.turns()[index], &after.turns()[index]),
            "turn {index} was copied"
        );
    }
}

#[test]
fn a_text_delta_leaves_every_untouched_turn_shared() {
    let before = session_with_many_turns(50);
    let mut after = before.clone();
    after.append_response_text(" more");

    assert_eq!(after.turns().len(), before.turns().len());
    assert_turns_shared(&before, &after, before.turns().len() - 1);
}

#[test]
fn importing_a_child_result_leaves_every_untouched_turn_shared() {
    let mut before = session_with_many_turns(50);
    before.finalize_assistant_turn().unwrap();
    let mut child = Session::delegated(
        CallSettings::default(),
        DelegationMetadata::new(
            before.id(),
            "spawn".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "look".into(),
            },
            "L".into(),
        ),
    );
    child
        .settle_delegation(RunOutcome::Completed {
            response: "done".into(),
        })
        .unwrap();

    let mut after = before.clone();
    assert!(after.import_child_result(&child));
    assert_eq!(after.turns().len(), before.turns().len() + 1);
    assert_turns_shared(&before, &after, before.turns().len());

    // Delivering the result touches only the result turn.
    let mut selected = after.clone();
    selected.test_select_child_results(true);
    assert_turns_shared(&after, &selected, after.turns().len() - 1);
    let mut accepted = selected.clone();
    assert!(accepted.test_accept_child_results());
    assert_turns_shared(&selected, &accepted, selected.turns().len() - 1);
}

#[test]
fn a_shell_rule_change_leaves_every_turn_shared() {
    let before = session_with_many_turns(50);
    let rule = crate::agent::shell_permissions::PermissionRule::try_from("make *".to_owned())
        .expect("valid rule");
    let mut after = before.clone();
    after.add_shell_rules(std::slice::from_ref(&rule)).unwrap();
    assert_turns_shared(&before, &after, before.turns().len());
    assert!(after.remove_shell_rule(&rule).unwrap());
    assert_turns_shared(&before, &after, before.turns().len());
}

#[test]
fn asked_questions_parses_each_question_once_not_once_per_call() {
    let (mut session, _) = session_asking(QUESTION_INPUT);
    assert!(session.await_tool_response());

    let before = crate::agent::question::parse_count_for_test();
    for _ in 0..5 {
        assert_eq!(session.asked_questions().len(), 1);
    }
    // A clone shares the parsed question rather than parsing again.
    assert_eq!(session.clone().asked_questions().len(), 1);
    assert_eq!(crate::agent::question::parse_count_for_test() - before, 1);
}

#[test]
fn cancelling_or_withdrawing_with_nothing_open_keeps_the_open_turn_shared() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();
    session.append_response_text("streaming");
    let before = session.turns().back().cloned().unwrap();

    assert!(!session.cancel_running_tool_items());
    session.withdraw_asked_questions();

    assert!(Arc::ptr_eq(&before, session.turns().back().unwrap()));
}

#[test]
fn a_text_delta_after_a_tool_item_keeps_the_tool_item_shared() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();
    session
        .append_provider_tool_call("p", "c", "todo", "{}")
        .unwrap();
    let tool_before = session
        .turns()
        .back()
        .and_then(|turn| turn.as_assistant())
        .unwrap()
        .items()
        .back()
        .cloned()
        .unwrap();

    session.append_response_text("after the tool");

    let items = session
        .turns()
        .back()
        .and_then(|turn| turn.as_assistant())
        .unwrap()
        .items()
        .clone();
    assert_eq!(items.len(), 2);
    assert!(Arc::ptr_eq(&tool_before, &items[0]));
}

fn only_assistant(session: &Session) -> &AssistantTurn {
    session
        .turns
        .iter()
        .find_map(|turn| turn.as_assistant())
        .expect("assistant turn")
}

fn reasoning_items(session: &Session) -> Vec<&ReasoningItem> {
    only_assistant(session)
        .items()
        .iter()
        .filter_map(|item| match &**item {
            Item::Reasoning(reasoning) => Some(reasoning),
            Item::Response(_) | Item::Tool(_) => None,
        })
        .collect()
}

#[test]
fn interrupt_completes_an_empty_running_reasoning() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();
    session.start_reasoning_item(None);
    assert_eq!(
        reasoning_items(&session)[0].status,
        ReasoningItemStatus::Running
    );

    session.interrupt_assistant_turn();

    let reasoning = reasoning_items(&session);
    assert_eq!(reasoning[0].status, ReasoningItemStatus::Completed);
    assert!(reasoning[0].ended_at().is_some());
}

#[test]
fn interrupt_completes_a_non_empty_running_reasoning() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();
    session.append_reasoning_summary_delta(None, "pondering");

    session.interrupt_assistant_turn();

    let reasoning = reasoning_items(&session);
    assert_eq!(reasoning[0].text(), "pondering");
    assert_eq!(reasoning[0].status(), ReasoningItemStatus::Completed);
    assert!(reasoning[0].ended_at().is_some());
}

#[test]
fn finalize_completes_a_running_reasoning() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();
    session.append_reasoning_summary_delta(None, "pondering");

    session.finalize_assistant_turn().unwrap();

    let reasoning = reasoning_items(&session);
    assert_eq!(reasoning[0].status(), ReasoningItemStatus::Completed);
    assert!(reasoning[0].ended_at().is_some());
}

#[test]
fn recover_completes_a_running_reasoning() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();
    session.append_reasoning_summary_delta(None, "pondering");

    assert!(session.recover_open_tool_response_turns());

    let reasoning = reasoning_items(&session);
    assert_eq!(reasoning[0].status(), ReasoningItemStatus::Completed);
    assert!(reasoning[0].ended_at().is_some());
}

#[test]
fn settling_keeps_an_already_settled_item_pointer_equal() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();
    session.append_response_text("done");
    session.append_reasoning_summary_delta(None, "pondering");
    let before = only_assistant(&session).items()[0].clone();

    session.interrupt_assistant_turn();

    assert!(Arc::ptr_eq(&before, &only_assistant(&session).items()[0]));
}
