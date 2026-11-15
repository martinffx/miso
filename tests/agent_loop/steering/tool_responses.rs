use super::*;

#[tokio::test]
async fn tool_response_completes_the_matching_tool_item_output() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![
            ProviderEvent::TextDelta("continued".to_string()),
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ])],
        observations.clone(),
    );

    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());
    let (session, tool_item_id) =
        paused_tool_session("first", "assistant asks: ", ToolItemStatus::Pending);

    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, session, runtime));

    let _ = next_snapshot().await;

    cmd_tx
        .send(Command::ToolResponse {
            tool_item_id,
            response: UserMessage::new("approved"),
        })
        .unwrap();

    let session = wait_for_snapshot(500, |session| {
        session.turns().len() == 2
            && session.tool_item_status(tool_item_id) == Some(ToolItemStatus::Completed)
            && session.tool_item_output(tool_item_id) == Some("approved")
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
    assert!(session.pending_user_turn_id().is_none());
    assert_eq!(
        session.tool_item_status(tool_item_id),
        Some(ToolItemStatus::Completed)
    );
    assert_eq!(session.tool_item_output(tool_item_id), Some("approved"));
    assert_eq!(
        assistant_turn_text(&session.turns()[1]).as_deref(),
        Some("assistant asks: continued")
    );
    let prompts = observations.prompts.lock().unwrap().clone();
    assert_eq!(prompts.len(), 1);
    assert_eq!(
        prompts[0],
        vec![
            PromptTurn::User {
                content: "first".to_string(),
            },
            PromptTurn::Assistant {
                content: "assistant asks: ".to_string(),
            },
            PromptTurn::ToolCall {
                call_id: format!("call_append_{tool_item_id}"),
                name: "approval".to_string(),
                arguments: "Need approval?".to_string(),
            },
            PromptTurn::ToolOutput {
                call_id: format!("call_append_{tool_item_id}"),
                output: "approved".to_string(),
            },
        ]
    );
}

#[tokio::test]
async fn tool_response_rejects_unknown_tool_item_ids() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let provider = ScriptedProvider::new(vec![], ProviderObservations::default());

    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());
    let (session, _tool_item_id) =
        paused_tool_session("first", "assistant asks: ", ToolItemStatus::Pending);

    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, session, runtime));

    let _ = next_snapshot().await;

    cmd_tx
        .send(Command::ToolResponse {
            tool_item_id: Uuid::new_v4(),
            response: UserMessage::new("approved"),
        })
        .unwrap();

    wait_for_error(500, |err| err.contains("unknown tool item")).await;

    drop(cmd_tx);
    let _ = handle.await;
}

#[tokio::test]
async fn tool_response_rejects_terminal_tool_items() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let provider = ScriptedProvider::new(vec![], ProviderObservations::default());

    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());
    let (session, tool_item_id) =
        paused_tool_session("first", "assistant asks: ", ToolItemStatus::Completed);

    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, session, runtime));

    let _ = next_snapshot().await;

    cmd_tx
        .send(Command::ToolResponse {
            tool_item_id,
            response: UserMessage::new("approved"),
        })
        .unwrap();

    wait_for_error(500, |err| err.contains("terminal tool item")).await;

    drop(cmd_tx);
    let _ = handle.await;
}

#[tokio::test]
async fn tool_response_rejects_running_tool_items() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let provider = ScriptedProvider::new(vec![], ProviderObservations::default());

    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());
    let (session, tool_item_id) =
        paused_tool_session("first", "assistant asks: ", ToolItemStatus::Running);

    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, session, runtime));

    let _ = next_snapshot().await;

    cmd_tx
        .send(Command::ToolResponse {
            tool_item_id,
            response: UserMessage::new("approved"),
        })
        .unwrap();

    wait_for_error(500, |err| {
        err.contains("running tool item cannot accept a response")
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;
}
