use super::*;

#[tokio::test]
async fn plan_mode_rejects_unadvertised_write_without_filesystem_effects() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let workspace = tempfile::tempdir().unwrap();
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Finite(vec![
                ProviderEvent::ToolCallStarted {
                    item_id: "write_1".to_string(),
                    call_id: "call_write".to_string(),
                    name: "write".to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "write_1".to_string(),
                    arguments: r#"{"path":"blocked.txt","content":"blocked"}"#.to_string(),
                },
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
            StreamScript::Finite(vec![ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            }]),
        ],
        observations.clone(),
    );
    let settings = CallSettings::default();
    let state = tempfile::tempdir().unwrap();
    let (runtime, session) = start_runtime_with_settings(
        session_store(state.path()),
        StartupSessionMode::New,
        settings.clone(),
    );
    let handle = tokio::spawn(agent_task_with_modes(
        cmd_rx,
        provider,
        settings,
        session,
        runtime,
        mode_registry(),
        "plan".to_string(),
        InstructionSet::default(),
        workspace.path().to_path_buf(),
        ToolLimits::default(),
    ));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "plan".into(),
        })
        .unwrap();
    let session = wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        provider_tool_items(&session.turns()[1])[0].status(),
        ToolItemStatus::Failed
    );
    assert_eq!(
        provider_tool_items(&session.turns()[1])[0].input(),
        r#"{"path":"blocked.txt","content":"blocked"}"#
    );
    assert!(observations.prompts.lock().unwrap()[1].iter().any(|turn| {
        matches!(
            turn,
            PromptTurn::ToolCall { call_id, arguments, .. }
                if call_id == "call_write"
                    && arguments == r#"{"path":"blocked.txt","content":"blocked"}"#
        )
    }));
    assert!(!workspace.path().join("blocked.txt").exists());
}

#[tokio::test]
async fn aborted_tool_stream_does_not_affect_a_later_tool_free_response() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Finite(vec![
                ProviderEvent::ToolCallStarted {
                    item_id: "read_1".to_string(),
                    call_id: "call_read".to_string(),
                    name: "read".to_string(),
                },
                ProviderEvent::Error(ProviderError::Api {
                    message: "aborted".to_string(),
                    status_code: Some(500),
                    error_code: None,
                }),
            ]),
            StreamScript::Finite(vec![
                ProviderEvent::TextDelta("recovered".to_string()),
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
        ],
        ProviderObservations::default(),
    );
    let settings = CallSettings::default();
    let state = tempfile::tempdir().unwrap();
    let (runtime, session) = start_runtime_with_settings(
        session_store(state.path()),
        StartupSessionMode::New,
        settings.clone(),
    );
    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, session, runtime));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "first".into(),
        })
        .unwrap();
    let _ = wait_for_error_and_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Interrupted)
    })
    .await;
    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "second".into(),
        })
        .unwrap();
    let session = wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(3)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
            && assistant_turn_text(&session.turns()[3]).as_deref() == Some("recovered")
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        provider_tool_items(&session.turns()[1])[0].status(),
        ToolItemStatus::Failed
    );
    assert_eq!(
        assistant_turn_status(&session.turns()[3]),
        Some(TurnStatus::Finalized)
    );
}

#[tokio::test]
async fn out_of_order_tool_completions_execute_in_readiness_order() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let workspace = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Finite(vec![
                ProviderEvent::ToolCallStarted {
                    item_id: "first".to_string(),
                    call_id: "call_first".to_string(),
                    name: "write".to_string(),
                },
                ProviderEvent::ToolCallStarted {
                    item_id: "second".to_string(),
                    call_id: "call_second".to_string(),
                    name: "write".to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "second".to_string(),
                    arguments: r#"{"path":"ordered.txt","content":"second"}"#.to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "first".to_string(),
                    arguments: r#"{"path":"ordered.txt","content":"first"}"#.to_string(),
                },
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
            StreamScript::Finite(vec![ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            }]),
        ],
        ProviderObservations::default(),
    );
    let settings = CallSettings::default();
    let state = tempfile::tempdir().unwrap();
    let (runtime, session) = start_runtime_with_settings(
        session_store(state.path()),
        StartupSessionMode::New,
        settings.clone(),
    );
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
        ToolLimits::default(),
    ));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "write".into(),
        })
        .unwrap();
    let _ = wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        fs::read_to_string(workspace.path().join("ordered.txt")).unwrap(),
        "first"
    );
}

#[tokio::test]
async fn oversized_fragmented_tool_arguments_fail_without_filesystem_effects() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let workspace = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![
            ProviderEvent::ToolCallStarted {
                item_id: "write_1".to_string(),
                call_id: "call_write".to_string(),
                name: "write".to_string(),
            },
            ProviderEvent::ToolCallArgumentsDelta {
                item_id: "write_1".to_string(),
                delta: "x".repeat(600_000),
            },
            ProviderEvent::ToolCallArgumentsDelta {
                item_id: "write_1".to_string(),
                delta: "x".repeat(600_000),
            },
            ProviderEvent::ToolCallArgumentsDone {
                item_id: "write_1".to_string(),
                arguments: r#"{"path":"too-large.txt","content":"no"}"#.to_string(),
            },
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ])],
        ProviderObservations::default(),
    );
    let settings = CallSettings::default();
    let state = tempfile::tempdir().unwrap();
    let (runtime, session) = start_runtime_with_settings(
        session_store(state.path()),
        StartupSessionMode::New,
        settings.clone(),
    );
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
        ToolLimits::default(),
    ));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "write".into(),
        })
        .unwrap();
    let session = wait_for_snapshot(500, |session| {
        session.turns().len() > 1
            && provider_tool_items(&session.turns()[1])
                .first()
                .is_some_and(|tool| tool.status() == ToolItemStatus::Failed)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        provider_tool_items(&session.turns()[1])[0].status(),
        ToolItemStatus::Failed
    );
    assert!(!workspace.path().join("too-large.txt").exists());
}

#[tokio::test]
async fn configured_argument_limit_rejects_fragmented_and_direct_payloads() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let workspace = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![
            ProviderEvent::ToolCallStarted {
                item_id: "fragmented".to_string(),
                call_id: "call_fragmented".to_string(),
                name: "write".to_string(),
            },
            ProviderEvent::ToolCallArgumentsDelta {
                item_id: "fragmented".to_string(),
                delta: "x".repeat(17),
            },
            ProviderEvent::ToolCallStarted {
                item_id: "direct".to_string(),
                call_id: "call_direct".to_string(),
                name: "write".to_string(),
            },
            ProviderEvent::ToolCallArgumentsDone {
                item_id: "direct".to_string(),
                arguments: r#"{"path":"direct.txt","content":"x"}"#.to_string(),
            },
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ])],
        ProviderObservations::default(),
    );
    let settings = CallSettings::default();
    let state = tempfile::tempdir().unwrap();
    let (runtime, session) = start_runtime_with_settings(
        session_store(state.path()),
        StartupSessionMode::New,
        settings.clone(),
    );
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
            arguments_bytes: NonZeroUsize::new(16).unwrap(),
            ..ToolLimits::default()
        },
    ));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "write".into(),
        })
        .unwrap();
    let session = wait_for_snapshot(500, |session| {
        session.turns().len() > 1
            && provider_tool_items(&session.turns()[1])
                .iter()
                .filter(|tool| tool.status() == ToolItemStatus::Failed)
                .count()
                == 2
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(provider_tool_items(&session.turns()[1]).len(), 2);
    assert!(!workspace.path().join("direct.txt").exists());
}

#[tokio::test]
async fn configured_call_limit_rejects_excess_calls_without_stalling_ordered_admission() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let workspace = tempfile::tempdir().unwrap();
    let start = |id: &str| ProviderEvent::ToolCallStarted {
        item_id: id.to_string(),
        call_id: format!("call_{id}"),
        name: "write".to_string(),
    };
    let done = |id: &str, path: &str| ProviderEvent::ToolCallArgumentsDone {
        item_id: id.to_string(),
        arguments: format!(r#"{{"path":"{path}","content":"written"}}"#),
    };
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![
            start("first"),
            start("second"),
            start("third"),
            done("second", "second.txt"),
            done("third", "third.txt"),
            done("first", "first.txt"),
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ])],
        ProviderObservations::default(),
    );
    let settings = CallSettings::default();
    let state = tempfile::tempdir().unwrap();
    let (runtime, session) = start_runtime_with_settings(
        session_store(state.path()),
        StartupSessionMode::New,
        settings.clone(),
    );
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
            calls_per_turn: NonZeroUsize::new(1).unwrap(),
            ..ToolLimits::default()
        },
    ));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "write".into(),
        })
        .unwrap();
    let session = wait_for_error_and_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Interrupted)
            && provider_tool_items(&session.turns()[1]).len() == 1
            && provider_tool_items(&session.turns()[1])[0].status() == ToolItemStatus::Completed
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    let tools = provider_tool_items(&session.turns()[1]);
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].status(), ToolItemStatus::Completed);
    assert_eq!(
        fs::read_to_string(workspace.path().join("first.txt")).unwrap(),
        "written"
    );
    assert!(!workspace.path().join("second.txt").exists());
    assert!(!workspace.path().join("third.txt").exists());
}
