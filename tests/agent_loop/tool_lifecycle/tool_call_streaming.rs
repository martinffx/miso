use super::*;

#[tokio::test]
async fn plain_text_turn_completes_as_user_and_assistant_turns() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![
            ProviderEvent::TextDelta("hello".to_string()),
            ProviderEvent::TextDelta(" world".to_string()),
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ])],
        ProviderObservations::default(),
    );

    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, session, runtime));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "test".into(),
        })
        .unwrap();

    let session = wait_for_snapshot(500, |session| {
        session.turns().len() == 2
            && session
                .turns()
                .get(1)
                .map(|turn| &**turn)
                .and_then(assistant_turn_status)
                == Some(TurnStatus::Finalized)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(session.turns().len(), 2);
    assert_eq!(user_turn_text(&session.turns()[0]).as_deref(), Some("test"));
    assert_eq!(
        assistant_turn_text(&session.turns()[1]).as_deref(),
        Some("hello world")
    );
    assert_eq!(
        assistant_turn_status(&session.turns()[1]),
        Some(TurnStatus::Finalized)
    );
}

#[tokio::test]
async fn fragmented_tool_call_is_executed_after_durable_lifecycle_checkpoints() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![
            ProviderEvent::ToolCallStarted {
                item_id: "fc_1".to_string(),
                call_id: "call_1".to_string(),
                name: "read".to_string(),
            },
            ProviderEvent::ToolCallArgumentsDelta {
                item_id: "fc_1".to_string(),
                delta: r#"{"path":"src/"#.to_string(),
            },
            ProviderEvent::ToolCallArgumentsDone {
                item_id: "fc_1".to_string(),
                arguments: r#"{"path":"src/lib.rs"}"#.to_string(),
            },
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ])],
        ProviderObservations::default(),
    );
    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, session, runtime));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "test".into(),
        })
        .unwrap();

    let session = wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            .is_some()
            && provider_tool_items(&session.turns()[1])
                .first()
                .is_some_and(|tool| tool.status() == ToolItemStatus::Completed)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert!(!session.has_open_tool_item());
    let tools = provider_tool_items(&session.turns()[1]);
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].provider_item_id(), Some("fc_1"));
    assert_eq!(tools[0].call_id(), "call_1");
    assert_eq!(tools[0].name(), "read");
    assert_eq!(tools[0].input(), r#"{"path":"src/lib.rs"}"#);
    assert_eq!(tools[0].status(), ToolItemStatus::Completed);
    assert!(tools[0].output().is_some());
    // The settled call continues the turn at once, so the view may already show the
    // continuation rather than the wait for the tool response.
    assert!(matches!(
        assistant_turn_status(&session.turns()[1]),
        Some(TurnStatus::AwaitingToolResponse | TurnStatus::Streaming | TurnStatus::Finalized)
    ));
    flush_store(&store).await;
    let persisted = store.read(session.id()).unwrap();
    assert_eq!(
        provider_tool_items(&persisted.session.turns()[1])[0].status(),
        ToolItemStatus::Completed
    );
}

#[tokio::test]
async fn settled_provider_tool_calls_start_one_native_continuation() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Finite(vec![
                ProviderEvent::ToolCallStarted {
                    item_id: "fc_1".to_string(),
                    call_id: "call_1".to_string(),
                    name: "read".to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "fc_1".to_string(),
                    arguments: r#"{"path":"src/lib.rs"}"#.to_string(),
                },
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
            StreamScript::Finite(vec![
                ProviderEvent::ToolCallStarted {
                    item_id: "fc_2".to_string(),
                    call_id: "call_2".to_string(),
                    name: "read".to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "fc_2".to_string(),
                    arguments: r#"{"path":"README.md"}"#.to_string(),
                },
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
            StreamScript::Finite(vec![
                ProviderEvent::TextDelta("continued".to_string()),
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
        ],
        observations.clone(),
    );
    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());
    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, session, runtime));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "test".into(),
        })
        .unwrap();

    let session = wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
            && assistant_turn_text(&session.turns()[1]).as_deref() == Some("continued")
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(session.turns().len(), 2);
    assert_eq!(observations.prompts.lock().unwrap().len(), 3);
    assert!(matches!(
        observations.prompts.lock().unwrap()[2].as_slice(),
        [
            PromptTurn::User { content },
            PromptTurn::ToolCall { call_id: first_call_id, name: first_name, .. },
            PromptTurn::ToolOutput { call_id: first_output_call_id, .. },
            PromptTurn::ToolCall { call_id: second_call_id, name: second_name, .. },
            PromptTurn::ToolOutput { call_id: second_output_call_id, .. },
        ] if content == "test"
            && first_call_id == "call_1"
            && first_name == "read"
            && first_output_call_id == "call_1"
            && second_call_id == "call_2"
            && second_name == "read"
            && second_output_call_id == "call_2"
    ));
}
