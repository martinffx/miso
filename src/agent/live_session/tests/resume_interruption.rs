use super::*;
use crate::agent::types::apply_decider;
use crate::agent::types::apply_start_assistant_turn;

#[test]
fn resume_interrupts_stored_awaiting_tool_response_turn_and_cancels_open_tools() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let (session, tool_id) = awaiting_tool_response_session();
    let record = record_for(session, Utc::now());
    seed_record(&store, &record);

    let (_runtime, resumed_view) =
        LiveSession::start_mode(store, StartupSessionMode::Resume(record.id())).unwrap();
    let resumed = resumed_view.observe();

    let Turn::Assistant(assistant) = resumed.turns().back().map(|turn| &**turn).unwrap() else {
        panic!("expected assistant turn");
    };
    assert_eq!(assistant.status(), TurnStatus::Interrupted);
    assert_eq!(
        resumed.tool_item_status(tool_id),
        Some(ToolItemStatus::Cancelled)
    );
}

#[test]
fn resume_interrupts_stale_shell_calls_and_cancels_other_open_tools() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let shell_id = Uuid::new_v4();
    let other_id = Uuid::new_v4();
    let session = Session::with_turns_for_test(vec![Turn::Assistant(AssistantTurn::for_test(
        TurnStatus::AwaitingToolResponse,
        Utc::now(),
        vec![
            Item::Tool(
                ToolItem::fixture_gated(
                    "shell",
                    "pwd",
                    ToolItemStatus::AwaitingApproval,
                    serde_json::json!({"command":"pwd"}),
                    crate::tool::ApprovalRequest {
                        shell: None,
                        title: "Run shell command".into(),
                        details: serde_json::json!({}),
                    },
                )
                .with_id(shell_id)
                .with_origin(ToolItemOrigin::provider("fc_shell", "call_shell")),
            ),
            Item::Tool(
                ToolItem::fixture("approval", "Need approval?", ToolItemStatus::Pending, None)
                    .with_id(other_id),
            ),
        ],
    ))]);
    let record = record_for(session, Utc::now());
    seed_record(&store, &record);

    let (_runtime, resumed_view) =
        LiveSession::start_mode(store, StartupSessionMode::Resume(record.id())).unwrap();
    let resumed = resumed_view.observe();

    assert_eq!(
        resumed.tool_item_status(shell_id),
        Some(ToolItemStatus::Cancelled)
    );
    assert_eq!(
        resumed.tool_item_status(other_id),
        Some(ToolItemStatus::Cancelled)
    );
}

#[test]
fn resume_interrupts_every_stale_shell_state_with_a_structured_result() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let shell_ids = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
    let session = Session::with_turns_for_test(vec![Turn::Assistant(AssistantTurn::for_test(
        TurnStatus::AwaitingToolResponse,
        Utc::now(),
        [
            ToolItemStatus::AwaitingApproval,
            ToolItemStatus::Approved,
            ToolItemStatus::Running,
        ]
        .into_iter()
        .zip(shell_ids)
        .enumerate()
        .map(|(index, (status, id))| {
            let arguments = serde_json::json!({"command":"pwd"});
            let approval = crate::tool::ApprovalRequest {
                shell: None,
                title: "Run shell command".into(),
                details: serde_json::json!({}),
            };
            let item = match status {
                ToolItemStatus::Running => {
                    ToolItem::fixture("shell", r#"{"command":"pwd"}"#, status, None)
                        .with_gate(arguments, approval)
                }
                _ => ToolItem::fixture_gated(
                    "shell",
                    r#"{"command":"pwd"}"#,
                    status,
                    arguments,
                    approval,
                ),
            };
            Item::Tool(item.with_id(id).with_origin(ToolItemOrigin::provider(
                format!("fc_shell_{index}"),
                format!("call_shell_{index}"),
            )))
        })
        .collect(),
    ))]);
    let record = record_for(session, Utc::now());
    seed_record(&store, &record);

    let (_runtime, resumed_view) =
        LiveSession::start_mode(store, StartupSessionMode::Resume(record.id())).unwrap();
    let resumed = resumed_view.observe();

    for (index, shell_id) in shell_ids.into_iter().enumerate() {
        let expected = if index == 2 {
            ToolItemStatus::Interrupted
        } else {
            ToolItemStatus::Cancelled
        };
        assert_eq!(resumed.tool_item_status(shell_id), Some(expected));
    }
    resumed.assert_round_trips_for_test();
}

#[test]
fn persist_and_recover_streaming_tool_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let (_runtime, session_view) =
        LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let mut session = session_view.observe();
    apply_start_assistant_turn(&mut session).unwrap();
    let tool_id = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("fc_1", "call_1", "read", "{\"path\":\"src/lib.rs\"}")
    })
    .unwrap();

    seed(&store, &session);
    let (_, resumed_view) =
        LiveSession::start_mode(store, StartupSessionMode::Resume(session.id())).unwrap();
    let resumed = resumed_view.observe();

    let Turn::Assistant(assistant) = resumed.turns().back().map(|turn| &**turn).unwrap() else {
        panic!("expected assistant turn");
    };
    assert_eq!(assistant.status(), TurnStatus::Interrupted);
    assert_eq!(
        resumed.tool_item_status(tool_id),
        Some(ToolItemStatus::Cancelled)
    );
}

#[tokio::test]
async fn the_log_drops_text_streamed_after_a_tool_checkpoint_and_retains_the_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().to_path_buf(), project());
    let (mut runtime, session_view) =
        LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    runtime.change(|draft| {
        add_finished_user_turn(draft, "go");
        let delta = draft.session().start_assistant_turn().unwrap();
        draft.stream(&delta).unwrap();
        draft
            .apply_decider(|s| {
                s.append_provider_tool_call("fc_1", "call_1", "read", "{\"path\":\"src/lib.rs\"}")
            })
            .unwrap();
        let delta = draft
            .session()
            .response_text_delta("non-durable token")
            .unwrap();
        draft.stream(&delta).unwrap();
    });
    runtime.flush().await.unwrap();
    let id = session_view.observe().id();
    let stored = store.read(id).unwrap();

    let Turn::Assistant(assistant) = stored.session.turns().back().map(|turn| &**turn).unwrap()
    else {
        panic!("expected assistant turn");
    };
    assert_eq!(assistant.items().len(), 1);
    assert!(matches!(&*assistant.items()[0], Item::Tool(_)));
}
