use super::*;

#[tokio::test]
async fn shell_calls_continue_once_after_denial_failure_and_gated_success_settle() {
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let agent = ShellTestAgent::start(
        &store,
        workspace.path(),
        StartupSessionMode::New,
        vec![shell_calls(&[
            ("denied", "printf forbidden > denied-marker"),
            ("failure", "printf failed; exit 7"),
            (
                "success",
                "printf ready; while [ ! -f release ]; do sleep 0.01; done; printf settled > success-marker",
            ),
        ])],
    );
    agent
        .commands
        .send(Command::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "run batch".into(),
        })
        .unwrap();
    let waiting = wait_for_awaiting_approvals().await;
    for (index, call) in waiting.calls.iter().enumerate() {
        agent
            .commands
            .send(Command::ToolApproval {
                tool_item_id: call.tool_item_id,
                decision: if index != 0 {
                    Decision::Approve { note: None }
                } else {
                    Decision::Deny { note: None }
                },
            })
            .unwrap();
    }
    wait_for_snapshot(500, |session| {
        session.tool_item_status(waiting.calls[1].tool_item_id) == Some(ToolItemStatus::Completed)
            && session.tool_item_status(waiting.calls[2].tool_item_id)
                == Some(ToolItemStatus::Running)
    })
    .await;
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(100),
            wait_for_prompt_count(&agent.observations, 2),
        )
        .await
        .is_err(),
        "provider continued before the gated shell call settled"
    );
    assert!(!workspace.path().join("success-marker").exists());
    assert!(!workspace.path().join("denied-marker").exists());
    fs::write(workspace.path().join("release"), "go").unwrap();
    let session = wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
    })
    .await;
    let observations = agent.observations.clone();
    agent.shutdown().await;

    flush_store(&store).await;
    let stored = store.read(session.id()).unwrap();
    let tools = provider_tool_items(&stored.session.turns()[1]);
    assert_eq!(
        tools.iter().map(|tool| tool.call_id()).collect::<Vec<_>>(),
        ["call_denied", "call_failure", "call_success"]
    );
    assert_eq!(tools[0].status(), ToolItemStatus::Denied);
    assert_eq!(tools[1].status(), ToolItemStatus::Completed);
    assert_eq!(tools[2].status(), ToolItemStatus::Completed);
    let failed = tools[1]
        .result()
        .unwrap()
        .output()
        .unwrap()
        .data
        .as_ref()
        .unwrap();
    assert_eq!(failed["exit_code"], 7);
    assert_eq!(
        fs::read_to_string(workspace.path().join("success-marker")).unwrap(),
        "settled"
    );
    assert!(!workspace.path().join("denied-marker").exists());
    let prompts = observations.prompts.lock().unwrap();
    assert_eq!(prompts.len(), 2);
    let outputs = prompts[1]
        .iter()
        .filter_map(|turn| match turn {
            PromptTurn::ToolOutput { call_id, output } => Some((call_id.as_str(), output.clone())),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        outputs,
        tools
            .iter()
            .map(|tool| (tool.call_id(), tool.model_output().unwrap()))
            .collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn denied_shell_call_does_not_execute_and_starts_native_continuation() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let observations = ProviderObservations::default();
    let workspace = tempfile::tempdir().unwrap();
    let marker = workspace.path().join("denied-marker");
    let arguments = serde_json::json!({
        "command": format!("printf denied > {}", marker.display())
    })
    .to_string();
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Finite(vec![
                ProviderEvent::ToolCallStarted {
                    item_id: "shell_1".to_string(),
                    call_id: "call_shell".to_string(),
                    name: "shell".to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "shell_1".to_string(),
                    arguments,
                },
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
            StreamScript::Finite(vec![
                ProviderEvent::TextDelta("continued after denial".to_string()),
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
        ],
        observations.clone(),
    );
    let settings = CallSettings::default();
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let handle = tokio::spawn(agent_task_with_modes_and_shell(
        cmd_rx,
        provider,
        settings,
        session,
        runtime,
        PromptModeRegistry::built_in(),
        "code".to_string(),
        InstructionSet::default(),
        workspace.path().to_path_buf(),
        PathBuf::from("/bin/sh"),
        ToolLimits::default(),
    ));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "do not run command".into(),
        })
        .unwrap();
    let awaiting = wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::AwaitingToolResponse)
            && provider_tool_items(&session.turns()[1])
                .first()
                .is_some_and(|tool| tool.status() == ToolItemStatus::AwaitingApproval)
    })
    .await;
    let tool_item_id = provider_tool_items(&awaiting.turns()[1])[0].id();

    cmd_tx
        .send(Command::ToolApproval {
            tool_item_id,
            decision: Decision::Deny { note: None },
        })
        .unwrap();
    let _ = wait_for_snapshot(500, |session| {
        session.tool_item_status(tool_item_id) == Some(ToolItemStatus::Denied)
    })
    .await;

    let session = wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
            && assistant_turn_text(&session.turns()[1]).as_deref() == Some("continued after denial")
    })
    .await;

    drop(cmd_tx);
    handle.await.unwrap().unwrap();

    let tool = &provider_tool_items(&session.turns()[1])[0];
    assert_eq!(tool.status(), ToolItemStatus::Denied);
    assert_eq!(
        tool.result().unwrap().status(),
        miso::tool::ToolStatus::Denied
    );
    assert!(!marker.exists());
    assert!(matches!(
        observations.prompts.lock().unwrap()[1].as_slice(),
        [
            PromptTurn::User { .. },
            PromptTurn::ToolCall { call_id, .. },
            PromptTurn::ToolOutput { call_id: output_call_id, output },
        ] if call_id == "call_shell"
            && output_call_id == "call_shell"
            && output == "Denied: denied by user"
    ));
    flush_store(&store).await;
    assert_eq!(
        provider_tool_items(&store.read(session.id()).unwrap().session.turns()[1])[0].status(),
        ToolItemStatus::Denied
    );
}

#[tokio::test]
async fn interrupted_shell_call_persists_partial_output_without_continuation() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![
            ProviderEvent::ToolCallStarted {
                item_id: "shell_1".to_string(),
                call_id: "call_shell".to_string(),
                name: "shell".to_string(),
            },
            ProviderEvent::ToolCallArgumentsDone {
                item_id: "shell_1".to_string(),
                arguments: r#"{"command":"printf run >> executions; printf partial; sleep 30"}"#
                    .to_string(),
            },
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ])],
        observations.clone(),
    );
    let settings = CallSettings::default();
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let handle = tokio::spawn(agent_task_with_modes_and_shell(
        cmd_rx,
        provider,
        settings,
        session,
        runtime,
        PromptModeRegistry::built_in(),
        "code".to_string(),
        InstructionSet::default(),
        workspace.path().to_path_buf(),
        PathBuf::from("/bin/sh"),
        ToolLimits::default(),
    ));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "start command".into(),
        })
        .unwrap();
    let awaiting = wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::AwaitingToolResponse)
            && provider_tool_items(&session.turns()[1])
                .first()
                .is_some_and(|tool| tool.status() == ToolItemStatus::AwaitingApproval)
    })
    .await;
    let tool_item_id = provider_tool_items(&awaiting.turns()[1])[0].id();
    cmd_tx
        .send(Command::ToolApproval {
            tool_item_id,
            decision: Decision::Approve { note: None },
        })
        .unwrap();

    let live_output = wait_for_shell_output(tool_item_id).await;
    assert!(
        live_output
            .iter()
            .any(|chunk| matches!(chunk, ShellOutputChunk::Stdout(output) if output == "partial"))
    );
    cmd_tx.send(Command::Cancel).unwrap();

    let session = wait_for_snapshot(5_000, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Interrupted)
            && session.tool_item_status(tool_item_id) == Some(ToolItemStatus::Interrupted)
    })
    .await;
    assert!(
        session.live().tool_progress().is_empty(),
        "progress is dropped when the tool is interrupted"
    );

    cmd_tx
        .send(Command::ToolApproval {
            tool_item_id,
            decision: Decision::Approve { note: None },
        })
        .unwrap();
    // A decision for a call that is no longer waiting is a no-op.
    drop(cmd_tx);
    handle.await.unwrap().unwrap();
    assert_eq!(
        fs::read_to_string(workspace.path().join("executions")).unwrap(),
        "run"
    );

    let output = provider_tool_items(&session.turns()[1])[0]
        .result()
        .unwrap()
        .output()
        .unwrap()
        .data
        .as_ref()
        .unwrap();
    assert_eq!(output["status"], "interrupted");
    assert_eq!(output["stdout"], "partial");
    assert_eq!(observations.prompts.lock().unwrap().len(), 1);
    flush_store(&store).await;
    let persisted = store.read(session.id()).unwrap();
    assert_eq!(
        persisted.session.tool_item_status(tool_item_id),
        Some(ToolItemStatus::Interrupted)
    );
    flush_store(&store).await;
    let (_runtime, restored_view) =
        LiveSession::start_mode(store, StartupSessionMode::Resume(session.id())).unwrap();
    let restored = restored_view.observe();
    assert_eq!(
        restored.tool_item_output(tool_item_id),
        session.tool_item_output(tool_item_id)
    );
}
