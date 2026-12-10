use super::*;

#[tokio::test]
async fn invalid_set_mode_emits_error_and_keeps_current_mode() {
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
        ..workspace_config(
            cmd_rx,
            provider,
            runtime,
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
            ToolLimits::default(),
        )
    }));

    cmd_tx.send(Action::SetMode("missing".to_string())).unwrap();
    wait_for_error(500, |err| err.contains("unsupported mode 'missing'")).await;
    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "first".into(),
        })
        .unwrap();
    let _ = wait_for_snapshot(500, |session| session.turns().len() == 2).await;

    drop(cmd_tx);
    let result = handle.await.unwrap();

    assert!(result.is_ok());
    assert_eq!(
        observations.system_contexts.lock().unwrap().as_slice(),
        &["code system\n".to_string()]
    );
}

#[tokio::test]
async fn set_mode_while_streaming_applies_only_to_next_provider_call() {
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Hanging(vec![ProviderEvent::TextDelta("partial".to_string())]),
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

    let handle = tokio::spawn(run_agent_loop(LoopConfig {
        settings,
        prompt_modes: mode_registry(),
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
    let _ = wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_text)
            .as_deref()
            == Some("partial")
    })
    .await;
    cmd_tx.send(Action::SetMode("plan".to_string())).unwrap();
    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "second".into(),
        })
        .unwrap();
    let _ = wait_for_snapshot(500, |session| session.turns().len() == 3).await;
    cmd_tx.send(cancel_current()).unwrap();
    let _ = wait_for_snapshot(500, |session| session.turns().len() == 4).await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        observations.system_contexts.lock().unwrap().as_slice(),
        &["code system\n".to_string(), "plan system\n".to_string()]
    );
}

#[tokio::test]
async fn new_session_keeps_current_runtime_mode_for_future_calls() {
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
    let old_id = runtime.session().id();
    let (cmd_tx, cmd_rx) = root_channel(old_id);

    let handle = tokio::spawn(run_agent_loop(LoopConfig {
        settings,
        prompt_modes: mode_registry(),
        ..workspace_config(
            cmd_rx,
            provider,
            runtime,
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
            ToolLimits::default(),
        )
    }));

    cmd_tx.send(Action::SetMode("plan".to_string())).unwrap();
    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "/clear".into(),
        })
        .unwrap();
    let fresh = wait_for_snapshot(500, |session| {
        session.id() != old_id && session.turns().is_empty()
    })
    .await;
    cmd_tx
        .send_to(
            fresh.id(),
            Action::SubmitComposer {
                submission_id: Uuid::new_v4(),
                text: "first".into(),
            },
        )
        .unwrap();
    let _ = wait_for_snapshot(500, |session| session.turns().len() == 2).await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        observations.system_contexts.lock().unwrap().as_slice(),
        &["plan system\n".to_string()]
    );
}

/// Starts a root loop in mode "code" (modes "code" and "plan" exist) and returns its handles.
fn start_mode_loop(
    store: crate::session_store::SessionStore,
    startup: StartupSessionMode,
    provider: ScriptedProvider,
) -> (
    RootCommands,
    tokio::task::JoinHandle<
        Result<crate::agent::types::Session, crate::agent::protocol::AgentError>,
    >,
) {
    let (runtime, _session) = start_runtime_with_settings(store, startup, CallSettings::default());
    let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());
    let handle = tokio::spawn(run_agent_loop(LoopConfig {
        prompt_modes: mode_registry(),
        ..workspace_config(
            cmd_rx,
            provider,
            runtime,
            std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
            ToolLimits::default(),
        )
    }));
    (cmd_tx, handle)
}

#[tokio::test]
async fn published_mode_is_never_blank_and_survives_clear_and_resume() {
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let scripts = || {
        ScriptedProvider::new(
            vec![StreamScript::Finite(vec![ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            }])],
            ProviderObservations::default(),
        )
    };
    let (cmd_tx, handle) = start_mode_loop(store.clone(), StartupSessionMode::New, scripts());

    // The loop publishes its starting mode, so the mode line is never blank.
    let started = wait_for_published(500, |session| !session.live().mode().is_empty()).await;
    assert_eq!(started.live().mode(), "code");

    cmd_tx.send(Action::SetMode("plan".into())).unwrap();
    assert_eq!(wait_for_mode_changed(500).await, "plan");
    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "first".into(),
        })
        .unwrap();
    let before = wait_for_snapshot(500, |session| session.turns().len() == 2).await;

    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "/clear".into(),
        })
        .unwrap();
    let cleared = wait_for_published(500, |session| {
        session.id() != before.id() && session.turns().is_empty()
    })
    .await;
    assert_eq!(cleared.live().mode(), "plan");

    drop(cmd_tx);
    let _ = handle.await;
    flush_store(&store).await;

    // A resumed loop starts in its configured mode and publishes it.
    let (cmd_tx, handle) =
        start_mode_loop(store, StartupSessionMode::Resume(before.id()), scripts());
    let resumed = wait_for_published(500, |session| !session.live().mode().is_empty()).await;
    assert_eq!(resumed.id(), before.id());
    assert_eq!(resumed.live().mode(), "code");
    drop(cmd_tx);
    let _ = handle.await;
}

#[tokio::test]
async fn published_error_stays_until_the_next_submit() {
    let dir = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        }])],
        ProviderObservations::default(),
    );
    let (cmd_tx, handle) =
        start_mode_loop(session_store(dir.path()), StartupSessionMode::New, provider);

    cmd_tx.send(Action::SetMode("missing".into())).unwrap();
    wait_for_error(500, |err| err.contains("unsupported mode 'missing'")).await;
    // Other changes do not clear it.
    cmd_tx.send(Action::SetMode("plan".into())).unwrap();
    let still = wait_for_published(500, |session| session.live().mode() == "plan").await;
    assert!(still.live().error().is_some());

    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "first".into(),
        })
        .unwrap();
    let cleared = wait_for_published(500, |session| !session.turns().is_empty()).await;
    assert!(cleared.live().error().is_none());

    drop(cmd_tx);
    let _ = handle.await;
}
