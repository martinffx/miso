use crate::common::*;
use chrono::Utc;
use miso::agent::loop_task::agent_task_with_modes;
use miso::agent::protocol::{AgentEvent, Command};
use miso::agent::session_runtime::StartupSessionMode;
use miso::agent::types::{CallSettings, Session, ToolItemStatus, TurnStatus, UserMessage};
use miso::config::ToolLimits;
use miso::instructions::InstructionSet;
use miso::prompt::PromptModeRegistry;
use miso::provider::types::{ProviderEvent, StopReason};
use std::num::NonZeroUsize;
use std::sync::Arc;
use tokio::sync::Notify;
use uuid::Uuid;

#[tokio::test]
async fn resumed_startup_emits_initial_session_snapshot() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(vec![], ProviderObservations::default());
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let session = finalized_session("saved", "history");
    let record = stored_record(session.clone(), Utc::now());
    store.write(&record).unwrap();
    let (runtime, session) = start_runtime(store, StartupSessionMode::Resume(record.id()));

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        provider,
        CallSettings::default(),
        session.clone(),
        runtime,
    ));

    let snapshot = next_snapshot(&mut event_rx).await;

    drop(cmd_tx);
    let _ = handle.await;

    // Startup stamps the initial settings' Model ID onto the resumed session.
    let mut expected = session;
    expected.replace_settings(CallSettings::default());
    assert_eq!(snapshot, expected);
}

#[tokio::test]
async fn resumed_startup_emits_cleaned_snapshot_before_restored_turn() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(vec![], ProviderObservations::default());
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (session, turn_id) = materializing_session(&["first", "second"]);
    let record = stored_record(session, Utc::now());
    store.write(&record).unwrap();
    let (runtime, session) = start_runtime(store, StartupSessionMode::Resume(record.id()));

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        provider,
        CallSettings::default(),
        session,
        runtime,
    ));

    let snapshot = next_snapshot(&mut event_rx).await;
    let restored = event_rx.recv().await.unwrap();

    drop(cmd_tx);
    let _ = handle.await;

    assert!(snapshot.turns().is_empty());
    assert_eq!(
        restored,
        AgentEvent::UserTurnsRestored {
            session_id: snapshot.id(),
            turns: vec![miso::agent::types::RestoredUserTurn {
                turn_id,
                items: vec!["first".to_string(), "second".to_string()]
            }],
            failures: vec![],
        }
    );
}

#[tokio::test]
async fn resumed_session_id_is_reused_for_subsequent_provider_calls() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(vec![StreamScript::Finite(vec![])], observations.clone());
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let session = finalized_session("saved", "history");
    let resumed_id = session.id();
    store.write(&stored_record(session, Utc::now())).unwrap();
    let (runtime, session) = start_runtime(store, StartupSessionMode::Resume(resumed_id));

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        provider,
        CallSettings::default(),
        session,
        runtime,
    ));

    let _ = next_snapshot(&mut event_rx).await;
    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "follow up".into(),
        })
        .unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| session.turns().len() == 3).await;

    drop(cmd_tx);
    let _ = handle.await;

    let session_ids = observations.session_ids.lock().unwrap().clone();
    assert_eq!(session_ids, vec![resumed_id]);
}

#[tokio::test]
async fn resumed_startup_with_pending_turns_calls_provider_without_new_input() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(vec![StreamScript::Finite(vec![])], observations.clone());
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let mut session = Session::default();
    session
        .create_pending_user_turn(UserMessage::new("saved"))
        .unwrap();
    let record = stored_record(session, Utc::now());
    store.write(&record).unwrap();
    let (runtime, session) = start_runtime(store, StartupSessionMode::Resume(record.id()));

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        provider,
        CallSettings::default(),
        session,
        runtime,
    ));

    let _ = next_snapshot(&mut event_rx).await;
    tokio::task::yield_now().await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(observations.session_ids.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn first_user_turn_persists_before_provider_completion() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(
        vec![StreamScript::Hanging(vec![])],
        ProviderObservations::default(),
    );
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let settings = CallSettings::default();
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "hello".into(),
        })
        .unwrap();
    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().len() == 1
            && session.submitting_user_turn_id().is_some()
            && !session.is_in_flight()
    })
    .await;

    let persisted = store.read(session.id()).unwrap();

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(persisted.session.turns().len(), 1);
    assert_eq!(
        user_turn_text(&persisted.session.turns()[0]).as_deref(),
        Some("hello")
    );
}

#[tokio::test]
async fn streaming_deltas_do_not_write_on_every_token() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(
        vec![StreamScript::Hanging(vec![ProviderEvent::TextDelta(
            "partial".to_string(),
        )])],
        ProviderObservations::default(),
    );
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let settings = CallSettings::default();
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "hello".into(),
        })
        .unwrap();
    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().len() == 1
            && session.submitting_user_turn_id().is_some()
            && !session.is_in_flight()
    })
    .await;
    let first = store.read(session.id()).unwrap();

    let _ = wait_for_snapshot(&mut event_rx, 500, |session| {
        session
            .turns()
            .get(1)
            .and_then(assistant_turn_text)
            .as_deref()
            == Some("partial")
    })
    .await;
    let second = store.read(session.id()).unwrap();

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(first.updated_at, second.updated_at);
    assert_eq!(second.session.turns().len(), 1);
}

#[tokio::test]
async fn finalized_assistant_turn_persists() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![
            ProviderEvent::TextDelta("hello".to_string()),
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ])],
        ProviderObservations::default(),
    );
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let settings = CallSettings::default();
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "hello".into(),
        })
        .unwrap();
    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
    })
    .await;

    let persisted = store.read(session.id()).unwrap();

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(persisted.session.turns().len(), 2);
    assert_eq!(
        assistant_turn_status(&persisted.session.turns()[1]),
        Some(TurnStatus::Finalized)
    );
}

#[tokio::test]
async fn shutdown_while_streaming_persists_interrupted_partial_output() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(
        vec![StreamScript::Hanging(vec![ProviderEvent::TextDelta(
            "partial".to_string(),
        )])],
        ProviderObservations::default(),
    );
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let settings = CallSettings::default();
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "hello".into(),
        })
        .unwrap();
    let _session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session
            .turns()
            .get(1)
            .and_then(assistant_turn_text)
            .as_deref()
            == Some("partial")
    })
    .await;
    cmd_tx.send(Command::Shutdown).unwrap();

    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Interrupted)
    })
    .await;

    let _ = handle.await;
    let persisted = store.read(session.id()).unwrap();

    assert_eq!(
        assistant_turn_status(&persisted.session.turns()[1]),
        Some(TurnStatus::Interrupted)
    );
}

#[tokio::test]
async fn event_receiver_closure_while_idle_exits_without_another_command() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(vec![], ProviderObservations::default());
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let session = finalized_session("saved", "history");
    store
        .write(&stored_record(session.clone(), Utc::now()))
        .unwrap();
    let settings = CallSettings::default();
    let (runtime, session) = start_runtime_with_settings(
        store,
        StartupSessionMode::Resume(session.id()),
        settings.clone(),
    );
    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    let _ = next_snapshot(&mut event_rx).await;
    drop(event_rx);

    tokio::time::timeout(tokio::time::Duration::from_secs(2), handle)
        .await
        .expect("agent should observe UI receiver closure while idle")
        .unwrap()
        .unwrap();
    drop(cmd_tx);
}

#[tokio::test]
async fn event_receiver_closure_while_streaming_persists_interrupted_partial_output() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let release = Arc::new(Notify::new());
    let provider = GatedEventProvider {
        before_release: ProviderEvent::TextDelta("partial".to_string()),
        after_release: ProviderEvent::TextDelta(String::new()),
        release: release.clone(),
    };
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let settings = CallSettings::default();
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "hello".into(),
        })
        .unwrap();
    let active = wait_for_snapshot(&mut event_rx, 500, |session| {
        session
            .turns()
            .get(1)
            .and_then(assistant_turn_text)
            .as_deref()
            == Some("partial")
    })
    .await;

    drop(event_rx);
    tokio::time::timeout(tokio::time::Duration::from_secs(2), handle)
        .await
        .expect("agent should observe UI receiver closure while provider stream is stalled")
        .unwrap()
        .unwrap();

    let persisted = store.read(active.id()).unwrap();
    assert_eq!(
        assistant_turn_status(&persisted.session.turns()[1]),
        Some(TurnStatus::Interrupted)
    );
    assert_eq!(
        assistant_turn_text(&persisted.session.turns()[1]).as_deref(),
        Some("partial")
    );
    drop(cmd_tx);
}

#[tokio::test]
async fn event_receiver_closure_during_incomplete_tool_call_cancels_open_item() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let release = Arc::new(Notify::new());
    let provider = GatedEventProvider {
        before_release: ProviderEvent::ToolCallStarted {
            item_id: "incomplete".to_string(),
            call_id: "call_incomplete".to_string(),
            name: "read".to_string(),
        },
        after_release: ProviderEvent::TextDelta(String::new()),
        release: release.clone(),
    };
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let settings = CallSettings::default();
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "read".into(),
        })
        .unwrap();
    let active = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(1).is_some_and(|turn| {
            provider_tool_items(turn)
                .first()
                .is_some_and(|tool| tool.status() == ToolItemStatus::Pending)
        })
    })
    .await;
    drop(event_rx);
    tokio::time::timeout(tokio::time::Duration::from_secs(2), handle)
        .await
        .expect("agent should observe UI receiver closure during an incomplete tool call")
        .unwrap()
        .unwrap();

    let persisted = store.read(active.id()).unwrap();
    assert_eq!(
        provider_tool_items(&persisted.session.turns()[1])[0].status(),
        ToolItemStatus::Cancelled
    );
    assert!(!persisted.session.has_open_tool_item());
    drop(cmd_tx);
}

#[tokio::test]
async fn command_channel_closure_drains_admitted_tools_to_durable_terminal_states() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let workspace = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Hanging(hanging_write_events(8))],
        ProviderObservations::default(),
    );
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let settings = CallSettings::default();
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let handle = tokio::spawn(agent_task_with_modes(
        cmd_rx,
        event_tx,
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
    let active = wait_for_snapshot(&mut event_rx, 500, |session| {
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
    drop(event_rx);
    drop(cmd_tx);
    handle.await.unwrap().unwrap();

    let persisted = store.read(active.id()).unwrap();
    assert!(provider_tools_are_terminal(&persisted.session, 1, 8));
}

#[tokio::test]
async fn explicit_shutdown_drains_admitted_tools_to_durable_terminal_states() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let workspace = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Hanging(hanging_write_events(8))],
        ProviderObservations::default(),
    );
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let settings = CallSettings::default();
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let handle = tokio::spawn(agent_task_with_modes(
        cmd_rx,
        event_tx,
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
    let active = wait_for_snapshot(&mut event_rx, 500, |session| {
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

    cmd_tx.send(Command::Shutdown).unwrap();
    handle.await.unwrap().unwrap();

    let persisted = store.read(active.id()).unwrap();
    assert!(provider_tools_are_terminal(&persisted.session, 1, 8));
}

/// Starts like `main`: read the record once, overlay its Model ID on the config, run the loop.
fn startup_settings(
    store: miso::session_store::SessionStore,
    mode: StartupSessionMode,
    config: &miso::config::Config,
) -> (
    miso::agent::session_runtime::SessionRuntime,
    Session,
    CallSettings,
) {
    let (runtime, session) = start_runtime(store, mode);
    let config = miso::agent::session_runtime::overlay_session_model(config, &session);
    let settings = CallSettings {
        model: config.model,
        reasoning_effort: config.reasoning_effort,
    };
    (runtime, session, settings)
}

#[tokio::test]
async fn resume_after_only_a_model_pick_restores_that_model() {
    let config = miso::config::Config {
        model: "openrouter/moonshotai/kimi-k2.6".parse().unwrap(),
        ..miso::config::Config::default()
    };
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let record = stored_record(finalized_session("saved", "history"), Utc::now());
    store.write(&record).unwrap();
    let mode = StartupSessionMode::Resume(record.id());

    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let (runtime, session, settings) = startup_settings(store.clone(), mode, &config);
    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        ScriptedProvider::new(vec![], ProviderObservations::default()),
        settings,
        session,
        runtime,
    ));
    cmd_tx
        .send(Command::SetModel(
            "openrouter/picked/model".parse().unwrap(),
        ))
        .unwrap();
    wait_for_snapshot(&mut event_rx, 500, |session| {
        session.settings().model.model() == "picked/model"
    })
    .await;
    cmd_tx.send(Command::Shutdown).unwrap();
    let _ = handle.await;

    let (_, _, resumed) = startup_settings(store, mode, &config);
    assert_eq!(
        resumed.model,
        "openrouter/picked/model"
            .parse::<miso::config::ModelId>()
            .unwrap()
    );
}

#[tokio::test]
async fn clear_keeps_the_resumed_provider_and_model() {
    let config = miso::config::Config {
        model: "openai/gpt-5".parse().unwrap(),
        ..miso::config::Config::default()
    };
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let mut saved = finalized_session("saved", "history");
    saved.replace_settings(CallSettings::with_model(
        "openrouter/moonshotai/kimi-k2.6".parse().unwrap(),
    ));
    let record = stored_record(saved.durable_snapshot(), Utc::now());
    store.write(&record).unwrap();

    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let (runtime, session, settings) =
        startup_settings(store, StartupSessionMode::Resume(record.id()), &config);
    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        ScriptedProvider::new(vec![], ProviderObservations::default()),
        settings,
        session,
        runtime,
    ));
    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "/clear".into(),
        })
        .unwrap();
    let cleared = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.id() != record.id() && session.turns().is_empty()
    })
    .await;
    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        cleared.settings().model,
        "openrouter/moonshotai/kimi-k2.6".parse().unwrap()
    );
}
