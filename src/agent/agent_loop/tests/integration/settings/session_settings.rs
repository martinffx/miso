use super::*;

#[tokio::test]
async fn initial_settings_are_passed_to_provider() {
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(vec![], observations.clone());

    let settings = CallSettings::with_model("openai/gpt-test-model".parse().unwrap());
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());
    let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());

    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, runtime));

    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "hello".into(),
        })
        .unwrap();
    let _ = wait_for_snapshot(500, |session| session.turns().len() == 2).await;

    drop(cmd_tx);
    let _ = handle.await;

    let settings = observations.settings.lock().unwrap().clone();
    assert_eq!(settings.len(), 1);
    assert_eq!(settings[0].model.model(), "gpt-test-model");
}

#[tokio::test]
async fn same_agent_session_id_is_reused_across_turns() {
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Finite(vec![ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            }]),
            StreamScript::Finite(vec![ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            }]),
        ],
        observations.clone(),
    );

    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());
    let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());

    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, runtime));

    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "first".into(),
        })
        .unwrap();
    let _ = wait_for_snapshot(500, |session| session.turns().len() == 2).await;

    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "second".into(),
        })
        .unwrap();
    let _ = wait_for_snapshot(500, |session| session.turns().len() == 4).await;

    drop(cmd_tx);
    let _ = handle.await;

    let session_ids = observations.session_ids.lock().unwrap().clone();
    assert_eq!(session_ids.len(), 2);
    assert_eq!(session_ids[0], session_ids[1]);
    assert_ne!(session_ids[0], Uuid::nil());
}

#[tokio::test]
async fn new_session_resets_turns_and_pending_turns_while_preserving_settings() {
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        }])],
        ProviderObservations::default(),
    );
    let settings = CallSettings::with_model("openai/gpt-before-clear".parse().unwrap());
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());
    let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());

    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings.clone(), runtime));

    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "hello".into(),
        })
        .unwrap();

    let populated = wait_for_snapshot(500, |session| session.turns().len() == 2).await;
    let old_id = populated.id();

    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "/clear".into(),
        })
        .unwrap();

    let cleared = wait_for_snapshot(500, |session| {
        session.turns().is_empty() && session.pending_user_turn_id().is_none()
    })
    .await;

    drop(cmd_tx);
    // Settings are not on the Feed: the Session the loop ends with is the one `/clear` started.
    let ended = handle.await.unwrap().unwrap();

    assert_ne!(cleared.id(), old_id);
    assert_eq!(ended.id(), cleared.id());
    assert_eq!(ended.settings(), &settings);
    assert!(cleared.turns().is_empty());
    assert!(cleared.pending_user_turn_id().is_none());
}

#[tokio::test]
async fn set_model_updates_session_settings_model() {
    let settings = CallSettings::with_model("openai/gpt-before".parse().unwrap());
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());
    let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        ScriptedProvider::new(vec![], ProviderObservations::default()),
        settings,
        runtime,
    ));

    // A turnless root writes no line, so its Feed restarts and the next Snapshot holds the model:
    // await the acceptance and read the Session the loop ends with.
    wait_for_submission_accepted(
        cmd_tx.request(Action::SetModel("openai/gpt-after".parse().unwrap())),
    )
    .await;

    drop(cmd_tx);
    let ended = handle.await.unwrap().unwrap();

    assert_eq!(ended.settings().model.model(), "gpt-after");
}

#[tokio::test]
async fn startup_mode_controls_future_request_projection() {
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        }])],
        observations.clone(),
    );
    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());
    let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());

    let handle = tokio::spawn(run_agent_loop(LoopConfig {
        settings,
        prompt_modes: mode_registry(),
        mode_id: "plan".to_string(),
        ..workspace_config(
            cmd_rx,
            provider,
            runtime,
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
            ToolLimits::default(),
        )
    }));

    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "first".into(),
        })
        .unwrap();
    let _ = wait_for_snapshot(500, |session| session.turns().len() == 2).await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        observations.system_contexts.lock().unwrap().as_slice(),
        &["plan system\n".to_string()]
    );
    assert_eq!(
        observations.tool_names.lock().unwrap().as_slice(),
        &[vec![
            "read".to_string(),
            "skill".to_string(),
            "todo".to_string(),
            "question".to_string()
        ]]
    );
}

#[tokio::test]
async fn set_mode_changes_future_projection_without_session_turn() {
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        }])],
        observations.clone(),
    );
    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());
    let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());
    let instructions = InstructionSet::new(vec![InstructionFile::new(
        InstructionScope::Global,
        "AGENTS.md",
        "global instruction",
    )]);

    let handle = tokio::spawn(run_agent_loop(LoopConfig {
        settings,
        prompt_modes: mode_registry(),
        instructions,
        ..workspace_config(
            cmd_rx,
            provider,
            runtime,
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
            ToolLimits::default(),
        )
    }));

    cmd_tx.send(Action::SetMode("plan".to_string())).unwrap();
    assert_eq!(wait_for_mode_changed(500).await, "plan");
    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "first".into(),
        })
        .unwrap();
    let session = wait_for_snapshot(500, |session| session.turns().len() == 2).await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(session.turns().len(), 2);
    assert_eq!(
        observations.system_contexts.lock().unwrap().as_slice(),
        &[concat!(
            "plan system\n\n",
            "## Instruction File: global - AGENTS.md\n\n",
            "global instruction\n",
            "## End Instruction File: global - AGENTS.md\n"
        )
        .to_string()]
    );
    assert_eq!(
        observations.tool_names.lock().unwrap().as_slice(),
        &[vec!["read", "skill", "todo", "question"]]
    );
    let json = serde_json::to_string(&session).unwrap();
    assert!(!json.contains("plan"));
    assert!(!json.contains("global instruction"));
}
