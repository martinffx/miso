use crate::common::*;
use chrono::Utc;
use futures::stream;
use miso::agent::projection::PromptProjection;
use miso::agent::protocol::Command;
use miso::agent::session_runtime::StartupSessionMode;
use miso::agent::types::{CallSettings, ToolItemStatus, TurnStatus, UserMessage, UserTurnStatus};
use miso::provider::trait_def::Provider;
use miso::provider::types::{ProviderError, ProviderEvent, StopReason};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;
use uuid::Uuid;

#[tokio::test]
async fn event_receiver_closure_during_provider_startup_recovers_submitting_turn() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        BlockingStartupProvider,
        settings,
        session,
        runtime,
    ));

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("hello"),
        })
        .unwrap();
    let submitting = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.submitting_user_turn_id().is_some()
    })
    .await;
    drop(event_rx);

    tokio::time::timeout(tokio::time::Duration::from_secs(2), handle)
        .await
        .expect("agent should observe UI receiver closure while provider startup is stalled")
        .unwrap()
        .unwrap();

    let persisted = store.read(submitting.id()).unwrap();
    assert_eq!(persisted.session.submitting_user_turn_id(), None);
    assert!(persisted.session.has_ready_user_turn());
    drop(cmd_tx);
}

#[tokio::test]
async fn cancel_during_provider_startup_does_not_create_interrupted_assistant_turn() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let settings = CallSettings::with_model("gpt-startup");
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        BlockingStartupProvider,
        settings,
        session,
        runtime,
    ));

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("hello"),
        })
        .unwrap();
    let submitting =
        wait_for_snapshot(&mut event_rx, 500, |session| session.turns().len() == 1).await;
    cmd_tx.send(Command::Cancel).unwrap();

    let cancelled = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().len() == 1 && !session.is_in_flight() && session.has_ready_user_turn()
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    let persisted = store.read(cancelled.id()).unwrap();

    assert_eq!(submitting.id(), cancelled.id());
    assert_eq!(
        user_turn_text(&cancelled.turns()[0]).as_deref(),
        Some("hello")
    );
    assert_eq!(
        user_turn_status(&cancelled.turns()[0]),
        Some(UserTurnStatus::Ready)
    );
    assert!(persisted.session.has_ready_user_turn());
}

#[tokio::test]
async fn cancel_after_stream_start_before_first_event_recovers_submitting_turn() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let stream_ready = Arc::new(Notify::new());
    let provider = ImmediatePendingStreamProvider {
        observations,
        stream_ready: stream_ready.clone(),
    };
    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("hello"),
        })
        .unwrap();
    let submitting = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.submitting_user_turn_id().is_some()
    })
    .await;
    stream_ready.notified().await;

    cmd_tx.send(Command::Cancel).unwrap();

    let cancelled = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.submitting_user_turn_id().is_none() && session.has_ready_user_turn()
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    let persisted = store.read(submitting.id()).unwrap();
    assert_eq!(cancelled.id(), submitting.id());
    assert_eq!(persisted.session.submitting_user_turn_id(), None);
    assert!(persisted.session.has_ready_user_turn());
}

#[tokio::test]
async fn switch_session_after_stream_start_before_first_event_recovers_submitting_turn() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let stream_ready = Arc::new(Notify::new());
    let provider = ImmediatePendingStreamProvider {
        observations,
        stream_ready: stream_ready.clone(),
    };
    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let next_session = finalized_session("next", "history");
    store
        .write(&stored_record(next_session.clone(), Utc::now()))
        .unwrap();
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("hello"),
        })
        .unwrap();
    let submitting = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.submitting_user_turn_id().is_some()
    })
    .await;
    stream_ready.notified().await;

    cmd_tx
        .send(Command::SwitchSession(next_session.id()))
        .unwrap();

    let switched = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.id() == next_session.id()
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    let persisted = store.read(submitting.id()).unwrap();
    assert_eq!(switched.id(), next_session.id());
    assert_eq!(persisted.session.submitting_user_turn_id(), None);
    assert!(persisted.session.has_ready_user_turn());
}

#[tokio::test]
async fn new_session_during_submitting_gap_leaves_no_orphaned_submitting_turn() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let settings = CallSettings::with_model("gpt-startup");
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        BlockingStartupProvider,
        settings,
        session,
        runtime,
    ));

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("hello"),
        })
        .unwrap();
    let submitting =
        wait_for_snapshot(&mut event_rx, 500, |session| session.turns().len() == 1).await;

    cmd_tx.send(Command::NewSession).unwrap();

    let cleared = wait_for_snapshot(&mut event_rx, 500, |session| session.turns().is_empty()).await;

    drop(cmd_tx);
    let _ = handle.await;

    let persisted = store.read(submitting.id()).unwrap();
    assert_ne!(cleared.id(), submitting.id());
    assert!(persisted.session.has_ready_user_turn());
    assert_eq!(persisted.session.submitting_user_turn_id(), None);
}

#[tokio::test]
async fn switch_session_during_submitting_gap_preserves_recoverable_user_turn_state() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let next_session = finalized_session("next", "history");
    store
        .write(&stored_record(next_session.clone(), Utc::now()))
        .unwrap();
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        BlockingStartupProvider,
        settings,
        session,
        runtime,
    ));

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("hello"),
        })
        .unwrap();
    let submitting =
        wait_for_snapshot(&mut event_rx, 500, |session| session.turns().len() == 1).await;

    cmd_tx
        .send(Command::SwitchSession(next_session.id()))
        .unwrap();

    let switched = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.id() == next_session.id()
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    let persisted = store.read(submitting.id()).unwrap();
    assert_eq!(switched.id(), next_session.id());
    assert!(persisted.session.has_ready_user_turn());
    assert_eq!(persisted.session.submitting_user_turn_id(), None);
}

#[tokio::test]
async fn shutdown_during_submitting_gap_leaves_durable_state_recoverable_on_restart() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        BlockingStartupProvider,
        settings,
        session,
        runtime,
    ));

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("hello"),
        })
        .unwrap();
    let submitting =
        wait_for_snapshot(&mut event_rx, 500, |session| session.turns().len() == 1).await;

    cmd_tx.send(Command::Shutdown).unwrap();
    let _ = handle.await;

    let persisted = store.read(submitting.id()).unwrap();
    assert!(persisted.session.has_ready_user_turn());
    assert_eq!(persisted.session.submitting_user_turn_id(), None);

    let (runtime, resumed) = start_runtime_with_settings(
        store,
        StartupSessionMode::Resume(submitting.id()),
        CallSettings::default(),
    );
    drop(runtime);
    assert!(resumed.has_ready_user_turn());
    assert_eq!(resumed.submitting_user_turn_id(), None);
}

#[tokio::test]
async fn enqueue_during_provider_startup_does_not_restart_provider_request() {
    struct CountingBlockingStartupProvider {
        stream_count: Arc<Mutex<usize>>,
    }

    impl Provider for CountingBlockingStartupProvider {
        #[allow(clippy::manual_async_fn)]
        fn stream(
            &self,
            _session_id: Uuid,
            _projection: &PromptProjection,
            _settings: &CallSettings,
        ) -> impl std::future::Future<
            Output = Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>,
        > + Send {
            let stream_count = self.stream_count.clone();
            async move {
                *stream_count.lock().unwrap() += 1;
                futures::future::pending::<()>().await;
                Box::pin(stream::iter(vec![ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                }])) as Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>
            }
        }
    }

    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let stream_count = Arc::new(Mutex::new(0));
    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        CountingBlockingStartupProvider {
            stream_count: stream_count.clone(),
        },
        settings,
        session,
        runtime,
    ));

    let first_submission = Uuid::new_v4();
    cmd_tx
        .send(Command::Enqueue {
            submission_id: first_submission,
            message: UserMessage::new("first"),
        })
        .unwrap();
    wait_for_submission_accepted(&mut event_rx, first_submission).await;
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| session.turns().len() == 1).await;
    tokio::task::yield_now().await;
    assert_eq!(*stream_count.lock().unwrap(), 1);

    let startup_gap_submission = Uuid::new_v4();
    cmd_tx
        .send(Command::Enqueue {
            submission_id: startup_gap_submission,
            message: UserMessage::new("second"),
        })
        .unwrap();
    wait_for_submission_accepted(&mut event_rx, startup_gap_submission).await;
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().len() == 2
            && session.submitting_user_turn_id().is_some()
            && session.has_ready_user_turn()
    })
    .await;
    tokio::task::yield_now().await;

    cmd_tx.send(Command::Cancel).unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| {
        !session.is_in_flight()
            && session.submitting_user_turn_id().is_none()
            && session.has_ready_user_turn()
            && user_turn_status(&session.turns()[0]) == Some(UserTurnStatus::Ready)
            && user_turn_text(&session.turns()[0]).as_deref() == Some("first")
            && user_turn_text(&session.turns()[1]).as_deref() == Some("second")
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(*stream_count.lock().unwrap(), 1);
}

#[tokio::test]
async fn first_text_event_marks_submitting_user_turn_done() {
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
    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("prompt"),
        })
        .unwrap();
    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().len() == 2
            && user_turn_status(&session.turns()[0]) == Some(UserTurnStatus::Done)
            && assistant_turn_text(&session.turns()[1]).as_deref() == Some("hello")
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        user_turn_status(&session.turns()[0]),
        Some(UserTurnStatus::Done)
    );
}

#[tokio::test]
async fn provider_done_as_first_event_marks_submitting_user_turn_done() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        }])],
        ProviderObservations::default(),
    );
    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("prompt"),
        })
        .unwrap();
    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().len() == 2
            && user_turn_status(&session.turns()[0]) == Some(UserTurnStatus::Done)
            && assistant_turn_status(&session.turns()[1]) == Some(TurnStatus::Finalized)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        assistant_turn_text(&session.turns()[1]).as_deref(),
        Some("")
    );
}

#[tokio::test]
async fn provider_error_before_first_event_reverts_submitting_to_ready() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![ProviderEvent::Error(
            ProviderError::Api {
                message: "startup failed".to_string(),
                status_code: Some(503),
                error_code: None,
            },
        )])],
        ProviderObservations::default(),
    );
    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("prompt"),
        })
        .unwrap();
    let session = wait_for_error_and_snapshot(&mut event_rx, 500, |session| {
        session.turns().len() == 1
            && user_turn_status(&session.turns()[0]) == Some(UserTurnStatus::Ready)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    let persisted = store.read(session.id()).unwrap();
    assert_eq!(
        persisted.session.has_ready_user_turn(),
        session.has_ready_user_turn()
    );
    assert_eq!(persisted.session.submitting_user_turn_id(), None);
}

#[tokio::test]
async fn stream_end_before_first_event_does_not_create_empty_interrupted_assistant_turn() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![])],
        ProviderObservations::default(),
    );
    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("prompt"),
        })
        .unwrap();
    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().len() == 1
            && user_turn_status(&session.turns()[0]) == Some(UserTurnStatus::Ready)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    let persisted = store.read(session.id()).unwrap();
    assert_eq!(session.turns().len(), 1);
    assert_eq!(persisted.session.turns().len(), 1);
}

#[tokio::test]
async fn resumed_sessions_use_current_runtime_settings_for_future_calls() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(vec![StreamScript::Finite(vec![])], observations.clone());
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let mut session = finalized_session("saved", "history");
    session.replace_settings(CallSettings::with_model("stale/model"));
    let record = stored_record(session, Utc::now());
    store.write(&record).unwrap();
    let settings = CallSettings::with_model("current/model");
    let (runtime, session) = start_runtime_with_settings(
        store,
        StartupSessionMode::Resume(record.id),
        settings.clone(),
    );

    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    let snapshot = next_snapshot(&mut event_rx).await;
    assert_eq!(snapshot.settings().model, "current/model");

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("follow up"),
        })
        .unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| session.turns().len() == 3).await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        observations.settings.lock().unwrap()[0].model,
        "current/model"
    );
}

#[tokio::test]
async fn switching_to_missing_session_surfaces_error_and_keeps_current_session() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(vec![], ProviderObservations::default());
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let current = finalized_session("current", "history");
    store
        .write(&stored_record(current.clone(), Utc::now()))
        .unwrap();
    let settings = CallSettings::default();
    let (runtime, session) = start_runtime_with_settings(
        store,
        StartupSessionMode::Resume(current.id()),
        settings.clone(),
    );

    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    let _ = next_snapshot(&mut event_rx).await;
    cmd_tx.send(Command::SwitchSession(Uuid::new_v4())).unwrap();

    wait_for_error(&mut event_rx, 500, |message| message.contains("not found")).await;

    drop(cmd_tx);
    let _ = handle.await;
}

#[tokio::test]
async fn switching_to_missing_session_preserves_awaiting_source_lifecycle() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(vec![], ProviderObservations::default());
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let settings = CallSettings::default();
    let (runtime, _) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());
    let (session, _) = paused_tool_session("current", "waiting", ToolItemStatus::Pending);
    let source_id = session.id();
    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    let _ = next_snapshot(&mut event_rx).await;
    cmd_tx.send(Command::SwitchSession(Uuid::new_v4())).unwrap();

    let session = wait_for_error_and_snapshot(&mut event_rx, 500, |session| {
        session.id() == source_id
            && session.turns().get(1).and_then(assistant_turn_status)
                == Some(TurnStatus::AwaitingToolResponse)
            && provider_tool_items(&session.turns()[1])
                .first()
                .is_some_and(|tool| tool.status() == ToolItemStatus::Pending)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(session.id(), source_id);
    assert_eq!(
        assistant_turn_status(&session.turns()[1]),
        Some(TurnStatus::AwaitingToolResponse)
    );
    assert_eq!(
        provider_tool_items(&session.turns()[1])[0].status(),
        ToolItemStatus::Pending
    );
}
