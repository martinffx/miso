use super::*;

#[tokio::test]
async fn pending_steering_preempts_continuation_after_tools_settle_before_done() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let observations = ProviderObservations::default();
    let release_done = Arc::new(Notify::new());
    let provider = DelayedDoneProvider {
        observations: observations.clone(),
        release_done: release_done.clone(),
        calls: Arc::new(Mutex::new(0)),
    };
    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());
    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, session, runtime));

    let first_submission = Uuid::new_v4();
    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: first_submission,
            text: "first".into(),
        })
        .unwrap();
    wait_for_submission_accepted(first_submission).await;
    let _ = wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Streaming)
            && provider_tool_items(&session.turns()[1])
                .first()
                .is_some_and(|tool| tool.status() == ToolItemStatus::Completed)
    })
    .await;

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "steer".into(),
        })
        .unwrap();
    let _ = wait_for_snapshot(500, |session| session.has_ready_user_turn()).await;
    release_done.notify_one();

    wait_for_prompt_count(&observations, 2).await;

    drop(cmd_tx);
    let _ = handle.await;

    assert!(matches!(
        observations.prompts.lock().unwrap()[1].last(),
        Some(PromptTurn::User { content }) if content == "steer"
    ));
}

#[tokio::test]
async fn invalid_and_duplicate_tool_calls_are_persisted_without_synthetic_orphan_items() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let start = |item_id: &str, call_id: &str, name: &str| ProviderEvent::ToolCallStarted {
        item_id: item_id.to_string(),
        call_id: call_id.to_string(),
        name: name.to_string(),
    };
    let done = |item_id: &str, arguments: &str| ProviderEvent::ToolCallArgumentsDone {
        item_id: item_id.to_string(),
        arguments: arguments.to_string(),
    };
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![
            start("valid", "call_valid", "read"),
            done("valid", r#"{"path":"src/lib.rs"}"#),
            start("unknown", "call_unknown", "missing"),
            done("unknown", "{}"),
            start("malformed", "call_malformed", "read"),
            done("malformed", "{"),
            start("schema", "call_schema", "read"),
            done("schema", "{}"),
            start("incomplete", "call_incomplete", "read"),
            start("matching", "call_matching", "read"),
            done("matching", r#"{"path":"src/lib.rs"}"#),
            done("matching", r#"{"path":"src/lib.rs"}"#),
            start("conflicting", "call_conflicting", "read"),
            done("conflicting", r#"{"path":"src/lib.rs"}"#),
            done("conflicting", r#"{"path":"README.md"}"#),
            start("duplicate", "call_duplicate", "read"),
            start("duplicate", "call_duplicate", "read"),
            ProviderEvent::ToolCallArgumentsDelta {
                item_id: "orphan".to_string(),
                delta: "{}".to_string(),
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
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());
    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, session, runtime));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "test".into(),
        })
        .unwrap();

    let session = wait_for_error_and_snapshot(500, |session| {
        session.turns().get(1).map(|turn| &**turn).is_some()
            && provider_tool_items(&session.turns()[1]).len() == 8
            && !session.has_open_tool_item()
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    let tools = provider_tool_items(&session.turns()[1]);
    assert_eq!(tools.len(), 8);
    // The valid calls have run to completion; only the invalid ones failed.
    assert_eq!(tools[0].status(), ToolItemStatus::Completed);
    assert_eq!(tools[1].status(), ToolItemStatus::Failed);
    assert_eq!(tools[1].result().unwrap().code(), Some("unknown_tool"));
    assert_eq!(tools[2].status(), ToolItemStatus::Failed);
    assert_eq!(tools[3].status(), ToolItemStatus::Failed);
    assert_eq!(tools[4].status(), ToolItemStatus::Failed);
    assert_eq!(tools[5].status(), ToolItemStatus::Completed);
    assert_eq!(tools[6].status(), ToolItemStatus::Completed);
    assert_eq!(tools[7].status(), ToolItemStatus::Failed);
}

#[tokio::test]
async fn duplicate_correlation_after_admission_does_not_obscure_tool_execution() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let workspace = tempfile::tempdir().unwrap();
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
                    arguments: r#"{"path":"written.txt","content":"written"}"#.to_string(),
                },
                ProviderEvent::ToolCallStarted {
                    item_id: "write_1".to_string(),
                    call_id: "call_write".to_string(),
                    name: "write".to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "write_1".to_string(),
                    arguments: r#"{"path":"other.txt","content":"wrong"}"#.to_string(),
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
    let session = wait_for_error_and_snapshot(500, |session| {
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

    let tools = provider_tool_items(&session.turns()[1]);
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].status(), ToolItemStatus::Completed);
    assert_eq!(
        fs::read_to_string(workspace.path().join("written.txt")).unwrap(),
        "written"
    );
    assert!(!workspace.path().join("other.txt").exists());
}

#[tokio::test]
async fn cancel_mid_stream_keeps_partial_assistant_response() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Hanging(vec![ProviderEvent::TextDelta(
            "partial".to_string(),
        )])],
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

    wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Streaming)
            && session
                .turns()
                .get(1)
                .map(|turn| &**turn)
                .and_then(assistant_turn_text)
                .as_deref()
                == Some("partial")
    })
    .await;

    cmd_tx.send(Command::Cancel).unwrap();

    let session = wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Interrupted)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(session.turns().len(), 2);
    assert_eq!(
        assistant_turn_status(&session.turns()[1]),
        Some(TurnStatus::Interrupted)
    );
    assert_eq!(
        assistant_turn_text(&session.turns()[1]).as_deref(),
        Some("partial")
    );
    flush_store(&store).await;
    let persisted = store.read(session.id()).unwrap();
    assert_eq!(persisted.session.turns().len(), 2);
    assert_eq!(
        assistant_turn_text(&persisted.session.turns()[1]).as_deref(),
        Some("partial")
    );
}

#[tokio::test]
async fn submitting_while_streaming_prepares_user_turns_immediately() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Hanging(vec![ProviderEvent::TextDelta(
            "partial".to_string(),
        )])],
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
            text: "first".into(),
        })
        .unwrap();
    wait_for_snapshot(500, |session| {
        session.turns().len() == 2
            && session
                .turns()
                .get(1)
                .map(|turn| &**turn)
                .and_then(assistant_turn_text)
                .as_deref()
                == Some("partial")
    })
    .await;

    let steering_submission = Uuid::new_v4();
    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: steering_submission,
            text: "second".into(),
        })
        .unwrap();
    wait_for_submission_accepted(steering_submission).await;

    let session = wait_for_snapshot(500, |session| {
        session.turns().len() == 3 && has_unanswered_user_turn(session)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        assistant_turn_text(&session.turns()[1]).as_deref(),
        Some("partial")
    );
    assert_eq!(
        user_turn_text(&session.turns()[2]).as_deref(),
        Some("second")
    );
    let Turn::User(user) = &*session.turns()[2] else {
        panic!("expected second turn to be a user turn");
    };
    assert_eq!(session.open_accumulation_turn_id(), Some(user.id()));
    assert_eq!(
        user_turn_status(&session.turns()[2]),
        Some(UserTurnStatus::Ready)
    );
}

#[tokio::test]
async fn pending_user_turns_are_consumed_as_distinct_prompt_turns_in_order() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Hanging(vec![ProviderEvent::TextDelta("partial".to_string())]),
            StreamScript::Hanging(vec![]),
        ],
        observations.clone(),
    );

    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, session, runtime));

    let first_submission = Uuid::new_v4();
    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: first_submission,
            text: "first".into(),
        })
        .unwrap();
    wait_for_submission_accepted(first_submission).await;
    wait_for_snapshot(500, Session::is_in_flight).await;

    let second_submission = Uuid::new_v4();
    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: second_submission,
            text: "second".into(),
        })
        .unwrap();
    wait_for_submission_accepted(second_submission).await;
    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "third".into(),
        })
        .unwrap();
    wait_for_snapshot(500, |session| {
        session.turns().len() == 3
            && has_unanswered_user_turn(session)
            && user_turn_text(&session.turns()[2]).as_deref() == Some("second\n\nthird")
    })
    .await;

    cmd_tx.send(Command::Cancel).unwrap();

    let session = wait_for_snapshot(500, |session| {
        session.turns().len() == 3
            && has_unanswered_user_turn(session)
            && session
                .turns()
                .get(1)
                .map(|turn| &**turn)
                .and_then(assistant_turn_status)
                == Some(TurnStatus::Interrupted)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(session.turns().len(), 3);
    assert!(has_unanswered_user_turn(&session));
    let prompts = observations.prompts.lock().unwrap().clone();
    assert_eq!(prompts.len(), 2);
    assert_eq!(
        prompts[1],
        vec![
            PromptTurn::User {
                content: "first".to_string(),
            },
            PromptTurn::Assistant {
                content: "partial".to_string(),
            },
            PromptTurn::User {
                content: "second\n\nthird".to_string(),
            },
        ]
    );
}
