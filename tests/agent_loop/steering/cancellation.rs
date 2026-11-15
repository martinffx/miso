use super::*;

#[tokio::test]
async fn idle_command_channel_closure_cancels_open_tool_items_before_exit() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(vec![], observations.clone());

    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let (session, tool_item_id) =
        paused_tool_session("first", "assistant asks: ", ToolItemStatus::Running);

    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, session, runtime));

    let _ = next_snapshot().await;

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "second".into(),
        })
        .unwrap();

    let session = wait_for_snapshot(500, |session| {
        session.turns().len() == 3
            && session.has_ready_user_turn()
            && session.tool_item_status(tool_item_id) == Some(ToolItemStatus::Running)
    })
    .await;

    tokio::time::sleep(tokio::time::Duration::from_millis(50)).await;

    drop(cmd_tx);
    handle.await.unwrap().unwrap();

    flush_store(&store).await;
    let persisted = store.read(session.id()).unwrap();

    assert!(session.has_ready_user_turn());
    assert_eq!(
        session.tool_item_status(tool_item_id),
        Some(ToolItemStatus::Running)
    );
    assert_eq!(
        persisted.session.tool_item_status(tool_item_id),
        Some(ToolItemStatus::Interrupted)
    );
    assert_eq!(
        assistant_turn_status(&persisted.session.turns()[1]),
        Some(TurnStatus::Interrupted)
    );
    assert!(!persisted.session.has_open_tool_item());
    assert!(observations.prompts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn cancel_during_running_tool_marks_the_tool_item_cancelled_and_then_promotes_pending_steering()
 {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(vec![StreamScript::Hanging(vec![])], observations.clone());

    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let (session, tool_item_id) =
        paused_tool_session("first", "assistant asks: ", ToolItemStatus::Running);

    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, session, runtime));

    let _ = next_snapshot().await;

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "second".into(),
        })
        .unwrap();
    let _ = wait_for_snapshot(500, |session| session.has_ready_user_turn()).await;

    cmd_tx.send(Command::Cancel).unwrap();

    let session = wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Interrupted)
            && session.tool_item_status(tool_item_id) == Some(ToolItemStatus::Interrupted)
    })
    .await;

    wait_for_prompt_count(&observations, 1).await;

    drop(cmd_tx);
    handle.abort();
    let _ = handle.await;

    assert_eq!(
        session.tool_item_status(tool_item_id),
        Some(ToolItemStatus::Interrupted)
    );
    flush_store(&store).await;
    let persisted = store.read(session.id()).unwrap();
    assert_eq!(
        persisted.session.tool_item_status(tool_item_id),
        Some(ToolItemStatus::Interrupted)
    );
}

#[tokio::test]
async fn cancel_during_pending_tool_marks_the_tool_item_cancelled() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let provider = ScriptedProvider::new(vec![], ProviderObservations::default());

    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let (session, tool_item_id) =
        paused_tool_session("first", "assistant asks: ", ToolItemStatus::Pending);

    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, session, runtime));

    let _ = next_snapshot().await;

    cmd_tx.send(Command::Cancel).unwrap();

    let session = wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Interrupted)
            && session.tool_item_status(tool_item_id) == Some(ToolItemStatus::Cancelled)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        session.tool_item_status(tool_item_id),
        Some(ToolItemStatus::Cancelled)
    );
    flush_store(&store).await;
    let persisted = store.read(session.id()).unwrap();
    assert_eq!(
        persisted.session.tool_item_status(tool_item_id),
        Some(ToolItemStatus::Cancelled)
    );
}

#[tokio::test]
async fn cancel_drains_admitted_tools_and_agent_remains_usable() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let workspace = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Hanging(hanging_write_events(8)),
            StreamScript::Finite(vec![
                ProviderEvent::TextDelta("still usable".to_string()),
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
        ],
        ProviderObservations::default(),
    );
    let settings = CallSettings::default();
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let handle = tokio::spawn(agent_task_with_modes(
        cmd_rx,
        provider,
        settings,
        session,
        runtime,
        PromptModeRegistry::built_in(),
        "code".to_string(),
        InstructionSet::default(),
        workspace.path().to_path_buf(),
        ToolLimits {
            concurrent_tools: NonZeroUsize::new(1).unwrap(),
            ..ToolLimits::default()
        },
    ));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "write repeatedly".into(),
        })
        .unwrap();
    let _ = wait_for_snapshot(500, |session| {
        session.turns().get(1).is_some_and(|turn| {
            provider_tool_items(turn).len() == 8
                && provider_tool_items(turn).iter().any(|tool| {
                    matches!(
                        tool.status(),
                        ToolItemStatus::Pending | ToolItemStatus::Running
                    )
                })
        })
    })
    .await;
    cmd_tx.send(Command::Cancel).unwrap();
    let cancelled = wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Interrupted)
            && provider_tools_are_terminal(session, 1, 8)
    })
    .await;

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "continue".into(),
        })
        .unwrap();
    let recovered = wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(3)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
            && assistant_turn_text(&session.turns()[3]).as_deref() == Some("still usable")
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert!(
        provider_tool_items(&cancelled.turns()[1])
            .iter()
            .any(|tool| tool.status() == ToolItemStatus::Cancelled)
    );
    flush_store(&store).await;
    assert!(provider_tools_are_terminal(
        &store.read(cancelled.id()).unwrap().session,
        1,
        8
    ));
    assert_eq!(
        assistant_turn_status(&recovered.turns()[3]),
        Some(TurnStatus::Finalized)
    );
}

#[tokio::test]
async fn cancel_when_idle_is_no_op() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let provider = ScriptedProvider::new(vec![], ProviderObservations::default());

    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, session, runtime));

    cmd_tx.send(Command::Cancel).unwrap();
    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "hello".into(),
        })
        .unwrap();

    let session = wait_for_snapshot(500, |session| !session.turns().is_empty()).await;

    drop(cmd_tx);
    let _ = handle.await;

    assert!(!session.turns().is_empty());
}
