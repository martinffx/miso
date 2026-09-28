use crate::common::*;
use chrono::Utc;
use futures::StreamExt;
use futures::stream;
use miso::agent::loop_task::agent_task_with_modes;
use miso::agent::projection::{PromptProjection, PromptTurn};
use miso::agent::protocol::{AgentEvent, Command};
use miso::agent::session_runtime::StartupSessionMode;
use miso::agent::types::{CallSettings, Turn, TurnStatus, UserMessage, UserTurnStatus};
use miso::config::ToolLimits;
use miso::instructions::InstructionSet;
use miso::prompt::PromptModeRegistry;
use miso::provider::trait_def::Provider;
use miso::provider::types::{ProviderError, ProviderEvent, StopReason};
use std::fs;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;
use uuid::Uuid;

#[tokio::test]
async fn durable_enqueue_is_accepted_before_file_materialization_starts() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let workspace = tempfile::tempdir().unwrap();
    fs::write(workspace.path().join("context.txt"), "context\n").unwrap();
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let settings = CallSettings::default();
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let handle = tokio::spawn(agent_task_with_modes(
        cmd_rx,
        event_tx,
        BlockingStartupProvider,
        settings,
        session,
        runtime,
        PromptModeRegistry::built_in(),
        "code".to_string(),
        InstructionSet::default(),
        workspace.path().to_path_buf(),
        ToolLimits::default(),
    ));
    let submission_id = Uuid::new_v4();

    cmd_tx
        .send(Command::Enqueue {
            submission_id,
            message: UserMessage::new("Use @context.txt"),
        })
        .unwrap();

    assert_eq!(
        event_rx.recv().await.unwrap(),
        AgentEvent::SubmissionAccepted { submission_id }
    );
    let materializing = next_snapshot(&mut event_rx).await;
    let persisted = store.read(materializing.id()).unwrap();

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        user_turn_status(&materializing.turns()[0]),
        Some(UserTurnStatus::Materializing)
    );
    assert_eq!(
        user_turn_status(&persisted.session.turns()[0]),
        Some(UserTurnStatus::Materializing)
    );
}

#[tokio::test]
async fn file_materialization_settles_to_a_durable_ready_turn() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let workspace = tempfile::tempdir().unwrap();
    fs::write(workspace.path().join("first.txt"), "first\n").unwrap();
    fs::write(workspace.path().join("second.txt"), "second\n").unwrap();
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let settings = CallSettings::default();
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let handle = tokio::spawn(agent_task_with_modes(
        cmd_rx,
        event_tx,
        BlockingStartupProvider,
        settings,
        session,
        runtime,
        PromptModeRegistry::built_in(),
        "code".to_string(),
        InstructionSet::default(),
        workspace.path().to_path_buf(),
        ToolLimits::default(),
    ));
    let submission_id = Uuid::new_v4();

    cmd_tx
        .send(Command::Enqueue {
            submission_id,
            message: UserMessage::new("Use @first.txt then @second.txt"),
        })
        .unwrap();
    wait_for_submission_accepted(&mut event_rx, submission_id).await;
    let ready = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().first().and_then(user_turn_status) == Some(UserTurnStatus::Ready)
    })
    .await;
    let persisted = store.read(ready.id()).unwrap().session;

    drop(cmd_tx);
    let _ = handle.await;

    let Turn::User(user) = &ready.turns()[0] else {
        panic!("expected user turn")
    };
    assert_eq!(
        user.tool_items()
            .iter()
            .map(|item| item.output())
            .collect::<Vec<_>>(),
        vec![Some("1: first"), Some("1: second")]
    );
    let Turn::User(persisted_user) = &persisted.turns()[0] else {
        panic!("expected persisted user turn")
    };
    assert_eq!(persisted_user.tool_items(), user.tool_items());
    assert_ne!(persisted_user.status(), UserTurnStatus::Materializing);
}

#[tokio::test]
async fn failed_file_materialization_removes_and_rejects_the_complete_turn() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let settings = CallSettings::default();
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let handle = tokio::spawn(agent_task_with_modes(
        cmd_rx,
        event_tx,
        BlockingStartupProvider,
        settings,
        session,
        runtime,
        PromptModeRegistry::built_in(),
        "code".to_string(),
        InstructionSet::default(),
        workspace.path().to_path_buf(),
        ToolLimits::default(),
    ));
    let submission_id = Uuid::new_v4();

    cmd_tx
        .send(Command::Enqueue {
            submission_id,
            message: UserMessage::new("keep this text and missing @does-not-exist.txt"),
        })
        .unwrap();
    wait_for_submission_accepted(&mut event_rx, submission_id).await;

    let materializing = next_snapshot(&mut event_rx).await;
    assert_eq!(
        materializing.turns().first().and_then(user_turn_status),
        Some(UserTurnStatus::Materializing)
    );
    let turn_id = materializing.open_accumulation_turn_id().unwrap();
    let removed = next_snapshot(&mut event_rx).await;
    assert!(removed.turns().is_empty());
    let rejection = event_rx.recv().await.unwrap();

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(store.read(removed.id()).unwrap().session, removed);
    match rejection {
        AgentEvent::UserTurnsRestored {
            turns, failures, ..
        } => {
            assert_eq!(turns.len(), 1);
            assert_eq!(turns[0].turn_id, turn_id);
            let items = &turns[0].items;
            assert_eq!(
                items,
                &vec!["keep this text and missing @does-not-exist.txt"]
            );
            assert_eq!(failures.len(), 1);
        }
        event => panic!("expected rejection after removal snapshot, got {event:?}"),
    }
}

#[tokio::test]
async fn plain_text_enqueue_advances_durably_to_ready_after_acceptance() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        }])],
        observations.clone(),
    );
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let settings = CallSettings::default();
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));
    let submission_id = Uuid::new_v4();

    cmd_tx
        .send(Command::Enqueue {
            submission_id,
            message: UserMessage::new("plain text"),
        })
        .unwrap();

    assert_eq!(
        event_rx.recv().await.unwrap(),
        AgentEvent::SubmissionAccepted { submission_id }
    );
    let ready = wait_for_snapshot(&mut event_rx, 500, |session| {
        session
            .turns()
            .first()
            .and_then(user_turn_status)
            .is_some_and(|status| status != UserTurnStatus::Pending)
    })
    .await;
    wait_for_prompt_count(&observations, 1).await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_ne!(
        user_turn_status(&ready.turns()[0]),
        Some(UserTurnStatus::Pending)
    );
    assert_ne!(
        user_turn_status(&store.read(ready.id()).unwrap().session.turns()[0]),
        Some(UserTurnStatus::Pending)
    );
}

#[tokio::test]
async fn enqueue_checkpoint_failure_emits_no_acceptance_or_provider_call() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(vec![], observations.clone());
    let state = tempfile::tempdir().unwrap();
    let invalid_store_root = state.path().join("not-a-directory");
    fs::write(&invalid_store_root, "occupied").unwrap();
    let store = session_store(&invalid_store_root);
    let settings = CallSettings::default();
    let (runtime, session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());
    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));
    let submission_id = Uuid::new_v4();

    cmd_tx
        .send(Command::Enqueue {
            submission_id,
            message: UserMessage::new("recoverable text"),
        })
        .unwrap();

    let event = event_rx.recv().await.unwrap();
    let result = handle.await.unwrap();

    assert!(
        matches!(event, AgentEvent::SubmissionFailed {submission_id: id, ..} if id == submission_id)
    );
    assert!(result.is_err());
    assert!(event_rx.try_recv().is_err());
    assert!(observations.prompts.lock().unwrap().is_empty());
    drop(cmd_tx);
}

#[tokio::test]
async fn streaming_enqueue_reopens_only_the_open_ready_accumulation_turn() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let workspace = tempfile::tempdir().unwrap();
    fs::write(workspace.path().join("context.txt"), "context\n").unwrap();
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Hanging(vec![ProviderEvent::TextDelta(
            "partial".to_string(),
        )])],
        observations.clone(),
    );
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let settings = CallSettings::default();
    let (runtime, session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());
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
        ToolLimits::default(),
    ));

    let initial_submission = Uuid::new_v4();
    cmd_tx
        .send(Command::Enqueue {
            submission_id: initial_submission,
            message: UserMessage::new("initial"),
        })
        .unwrap();
    wait_for_submission_accepted(&mut event_rx, initial_submission).await;
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| {
        session
            .turns()
            .get(1)
            .and_then(assistant_turn_text)
            .as_deref()
            == Some("partial")
    })
    .await;

    let first_steering = Uuid::new_v4();
    cmd_tx
        .send(Command::Enqueue {
            submission_id: first_steering,
            message: UserMessage::new("first steering"),
        })
        .unwrap();
    wait_for_submission_accepted(&mut event_rx, first_steering).await;
    let ready = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(2).and_then(user_turn_status) == Some(UserTurnStatus::Ready)
    })
    .await;
    let open_turn_id = ready.open_accumulation_turn_id().unwrap();

    let second_steering = Uuid::new_v4();
    cmd_tx
        .send(Command::Enqueue {
            submission_id: second_steering,
            message: UserMessage::new("add @context.txt"),
        })
        .unwrap();
    wait_for_submission_accepted(&mut event_rx, second_steering).await;
    let materializing = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(2).and_then(user_turn_status) == Some(UserTurnStatus::Materializing)
    })
    .await;
    let ready = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(2).and_then(user_turn_status) == Some(UserTurnStatus::Ready)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        materializing.open_accumulation_turn_id(),
        Some(open_turn_id)
    );
    assert_eq!(materializing.turns().len(), 3);
    assert_eq!(
        user_turn_text(&materializing.turns()[2]).as_deref(),
        Some("first steering\n\nadd @context.txt")
    );
    assert_eq!(
        ready.turns().get(1).and_then(assistant_turn_status),
        Some(TurnStatus::Streaming)
    );
    assert_eq!(observations.prompts.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn set_model_while_streaming_does_not_affect_the_current_stream() {
    struct RecordingProvider {
        seen_settings: Arc<Mutex<Vec<String>>>,
        stream_count: Arc<Mutex<usize>>,
    }

    impl Provider for RecordingProvider {
        #[allow(clippy::manual_async_fn)]
        fn stream(
            &self,
            _session_id: Uuid,
            _projection: &PromptProjection,
            settings: &CallSettings,
        ) -> impl std::future::Future<
            Output = Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>,
        > + Send {
            self.seen_settings
                .lock()
                .unwrap()
                .push(settings.model.clone());
            let stream_index = {
                let mut count = self.stream_count.lock().unwrap();
                *count += 1;
                *count
            };
            async move {
                if stream_index == 1 {
                    Box::pin(
                        stream::iter(vec![ProviderEvent::TextDelta("partial".to_string())])
                            .chain(futures::stream::pending()),
                    )
                        as Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>
                } else {
                    Box::pin(stream::iter(vec![ProviderEvent::Done {
                        stop_reason: StopReason::EndTurn,
                    }]))
                        as Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>
                }
            }
        }
    }

    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let seen_settings = Arc::new(Mutex::new(Vec::new()));
    let stream_count = Arc::new(Mutex::new(0));
    let settings = CallSettings::with_model("gpt-before");
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        RecordingProvider {
            seen_settings: seen_settings.clone(),
            stream_count: stream_count.clone(),
        },
        settings,
        session,
        runtime,
    ));

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("first"),
        })
        .unwrap();

    let streaming = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Streaming)
            && session
                .turns()
                .get(1)
                .and_then(assistant_turn_text)
                .as_deref()
                == Some("partial")
    })
    .await;
    let initial_record = store.read(streaming.id()).unwrap();

    cmd_tx
        .send(Command::SetModel("gpt-after".to_string()))
        .unwrap();
    tokio::task::yield_now().await;
    let after_set_model = store.read(streaming.id()).unwrap();
    cmd_tx.send(Command::Cancel).unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Interrupted)
    })
    .await;

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("second"),
        })
        .unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| session.turns().len() == 4).await;

    drop(cmd_tx);
    let _ = handle.await;

    let seen = seen_settings.lock().unwrap().clone();
    assert_eq!(after_set_model.updated_at, initial_record.updated_at);
    assert_eq!(
        seen,
        vec!["gpt-before".to_string(), "gpt-after".to_string()]
    );
}

#[tokio::test]
async fn cancel_materialization_restores_all_accumulated_text_and_remains_usable() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let workspace = tempfile::tempdir().unwrap();
    fs::write(workspace.path().join("context.txt"), "context").unwrap();
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let (runtime, session) = start_runtime_with_settings(
        store.clone(),
        StartupSessionMode::New,
        CallSettings::default(),
    );
    let session_id = session.id();
    // Queue commands before polling the loop so cancellation wins over read starts.
    for text in ["read @context.txt", "and explain it"] {
        cmd_tx
            .send(Command::Enqueue {
                submission_id: Uuid::new_v4(),
                message: UserMessage::new(text),
            })
            .unwrap();
    }
    cmd_tx.send(Command::Cancel).unwrap();
    let handle = tokio::spawn(agent_task_with_modes(
        cmd_rx,
        event_tx,
        BlockingStartupProvider,
        CallSettings::default(),
        session,
        runtime,
        PromptModeRegistry::built_in(),
        "code".to_string(),
        InstructionSet::default(),
        workspace.path().to_path_buf(),
        ToolLimits::default(),
    ));
    let restored = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while let Some(event) = event_rx.recv().await {
            if let AgentEvent::UserTurnsRestored { turns, .. } = event {
                return turns
                    .into_iter()
                    .flat_map(|turn| turn.items)
                    .collect::<Vec<_>>();
            }
        }
        panic!("missing restoration")
    })
    .await;
    let stored = store.read(session_id).unwrap().session;
    // Queue another read to verify the drained scheduler can be reused.
    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("again @context.txt"),
        })
        .unwrap();
    let ready = wait_for_snapshot(&mut event_rx, 500, |s| s.has_ready_user_turn()).await;
    drop(cmd_tx);
    handle.await.unwrap().unwrap();
    assert_eq!(
        restored.unwrap(),
        vec!["read @context.txt", "and explain it"]
    );
    assert!(stored.turns().is_empty());
    assert_eq!(ready.turns().len(), 1);
}

#[tokio::test]
async fn shutdown_materialization_preserves_text_for_explicit_recovery() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let workspace = tempfile::tempdir().unwrap();
    fs::write(workspace.path().join("context.txt"), "context").unwrap();
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let (runtime, session) = start_runtime_with_settings(
        store.clone(),
        StartupSessionMode::New,
        CallSettings::default(),
    );
    let session_id = session.id();
    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("read @context.txt"),
        })
        .unwrap();
    cmd_tx.send(Command::Shutdown).unwrap();
    agent_task_with_modes(
        cmd_rx,
        event_tx,
        BlockingStartupProvider,
        CallSettings::default(),
        session,
        runtime,
        PromptModeRegistry::built_in(),
        "code".to_string(),
        InstructionSet::default(),
        workspace.path().to_path_buf(),
        ToolLimits::default(),
    )
    .await
    .unwrap();
    let stored = store.read(session_id).unwrap().session;
    assert_eq!(
        stored.turns().first().and_then(user_turn_status),
        Some(UserTurnStatus::Materializing)
    );
    while let Ok(event) = event_rx.try_recv() {
        assert!(!matches!(
            event,
            AgentEvent::UserTurnsRestored { .. } | AgentEvent::SubmissionFailed { .. }
        ));
    }
    let (recovered_runtime, recovered) = start_runtime_with_settings(
        store,
        StartupSessionMode::Resume(session_id),
        CallSettings::default(),
    );
    assert!(recovered.turns().is_empty());
    let (resume_tx, resume_rx) = tokio::sync::mpsc::unbounded_channel();
    let (events_tx, mut events_rx) = tokio::sync::mpsc::channel(64);
    resume_tx.send(Command::Shutdown).unwrap();
    agent_task(
        resume_rx,
        events_tx,
        BlockingStartupProvider,
        CallSettings::default(),
        recovered,
        recovered_runtime,
    )
    .await
    .unwrap();
    assert!(matches!(
        events_rx.recv().await,
        Some(AgentEvent::SessionSnapshot(_))
    ));
    assert!(
        matches!(events_rx.recv().await, Some(AgentEvent::UserTurnsRestored { turns, .. }) if turns.len() == 1 && turns[0].items == vec!["read @context.txt"])
    );
}

#[tokio::test]
async fn switch_materialization_preserves_old_text_and_does_not_change_target() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let workspace = tempfile::tempdir().unwrap();
    fs::write(workspace.path().join("context.txt"), "context").unwrap();
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let (runtime, session) = start_runtime_with_settings(
        store.clone(),
        StartupSessionMode::New,
        CallSettings::default(),
    );
    let session_id = session.id();
    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("read @context.txt"),
        })
        .unwrap();
    let target = finalized_session("target", "unchanged");
    store
        .write(&stored_record(target.clone(), Utc::now()))
        .unwrap();
    cmd_tx.send(Command::SwitchSession(target.id())).unwrap();
    cmd_tx.send(Command::Shutdown).unwrap();
    agent_task_with_modes(
        cmd_rx,
        event_tx,
        BlockingStartupProvider,
        CallSettings::default(),
        session,
        runtime,
        PromptModeRegistry::built_in(),
        "code".to_string(),
        InstructionSet::default(),
        workspace.path().to_path_buf(),
        ToolLimits::default(),
    )
    .await
    .unwrap();
    assert_eq!(
        store.read(target.id()).unwrap().session.turns(),
        target.turns()
    );
    let stored = store.read(session_id).unwrap().session;
    assert_eq!(
        stored.turns().first().and_then(user_turn_status),
        Some(UserTurnStatus::Materializing)
    );
    while let Ok(event) = event_rx.try_recv() {
        assert!(!matches!(
            event,
            AgentEvent::UserTurnsRestored { .. } | AgentEvent::SubmissionFailed { .. }
        ));
    }
    let (recovered_runtime, recovered) = start_runtime_with_settings(
        store,
        StartupSessionMode::Resume(session_id),
        CallSettings::default(),
    );
    assert!(recovered.turns().is_empty());
    let (resume_tx, resume_rx) = tokio::sync::mpsc::unbounded_channel();
    let (events_tx, mut events_rx) = tokio::sync::mpsc::channel(64);
    resume_tx.send(Command::Shutdown).unwrap();
    agent_task(
        resume_rx,
        events_tx,
        BlockingStartupProvider,
        CallSettings::default(),
        recovered,
        recovered_runtime,
    )
    .await
    .unwrap();
    assert!(matches!(
        events_rx.recv().await,
        Some(AgentEvent::SessionSnapshot(_))
    ));
    assert!(
        matches!(events_rx.recv().await, Some(AgentEvent::UserTurnsRestored { turns, .. }) if turns.len() == 1 && turns[0].items == vec!["read @context.txt"])
    );
}

struct GatedStartupProvider {
    observations: ProviderObservations,
    release: Arc<Notify>,
    first_event: ProviderEvent,
}

impl Provider for GatedStartupProvider {
    async fn stream(
        &self,
        _session_id: Uuid,
        projection: &PromptProjection,
        _settings: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        let first_call = {
            let mut prompts = self.observations.prompts.lock().unwrap();
            prompts.push(projection.turns().to_vec());
            prompts.len() == 1
        };
        let event = if first_call {
            self.release.notified().await;
            self.first_event.clone()
        } else {
            ProviderEvent::TextDelta("retry accepted".to_string())
        };
        Box::pin(stream::once(async { event }).chain(stream::pending()))
    }
}

#[tokio::test]
async fn ready_batches_remain_immutable_while_new_materialization_settles_during_startup() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let workspace = tempfile::tempdir().unwrap();
    fs::write(workspace.path().join("context.txt"), "context").unwrap();
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let (runtime, mut session) = start_runtime(store.clone(), StartupSessionMode::New);
    let mut selected = Vec::new();
    for text in ["first", "second"] {
        let id = session.create_pending_user_turn(UserMessage::new(text));
        session.mark_user_turn_ready(id).unwrap();
        selected.push(id);
    }
    let observations = ProviderObservations::default();
    let release = Arc::new(Notify::new());
    let handle = tokio::spawn(agent_task_with_modes(
        cmd_rx,
        event_tx,
        GatedStartupProvider {
            observations: observations.clone(),
            release: release.clone(),
            first_event: ProviderEvent::TextDelta("accepted".to_string()),
        },
        CallSettings::default(),
        session,
        runtime,
        PromptModeRegistry::built_in(),
        "code".to_string(),
        InstructionSet::default(),
        workspace.path().to_path_buf(),
        ToolLimits::default(),
    ));
    let submitting = wait_for_snapshot(&mut event_rx, 500, |s| {
        s.submitting_user_turn_ids().len() == 2
    })
    .await;
    assert_eq!(submitting.submitting_user_turn_ids(), selected);
    assert_eq!(
        store
            .read(submitting.id())
            .unwrap()
            .session
            .submitting_user_turn_ids(),
        selected
    );
    wait_for_prompt_count(&observations, 1).await;
    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("later @context.txt"),
        })
        .unwrap();
    let ready = wait_for_snapshot(&mut event_rx, 500, |s| {
        s.turns().get(2).and_then(user_turn_status) == Some(UserTurnStatus::Ready)
    })
    .await;
    assert_eq!(ready.submitting_user_turn_ids(), selected);
    release.notify_one();
    let accepted = wait_for_snapshot(&mut event_rx, 500, |s| {
        s.turns()
            .iter()
            .filter(|t| matches!(t, Turn::Assistant(_)))
            .count()
            == 1
    })
    .await;
    drop(cmd_tx);
    handle.await.unwrap().unwrap();
    assert_eq!(
        accepted.turns()[0..2]
            .iter()
            .map(user_turn_status)
            .collect::<Vec<_>>(),
        vec![Some(UserTurnStatus::Done); 2]
    );
    assert_eq!(
        accepted.turns().get(2).and_then(user_turn_status),
        Some(UserTurnStatus::Ready)
    );
    assert_eq!(
        *observations.prompts.lock().unwrap(),
        vec![vec![
            PromptTurn::User {
                content: "first".to_string()
            },
            PromptTurn::User {
                content: "second".to_string()
            }
        ]]
    );
}

#[tokio::test]
async fn startup_failure_preserves_materialization_and_readiness_retries_the_exact_turns() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let workspace = tempfile::tempdir().unwrap();
    fs::write(workspace.path().join("context.txt"), "context").unwrap();
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let (runtime, mut session) = start_runtime(store, StartupSessionMode::New);
    let first = session.create_pending_user_turn(UserMessage::new("first"));
    session.mark_user_turn_ready(first).unwrap();
    let second = session.create_pending_user_turn(UserMessage::new("second"));
    session.mark_user_turn_ready(second).unwrap();
    let observations = ProviderObservations::default();
    let release = Arc::new(Notify::new());
    let handle = tokio::spawn(agent_task_with_modes(
        cmd_rx,
        event_tx,
        GatedStartupProvider {
            observations: observations.clone(),
            release: release.clone(),
            first_event: ProviderEvent::Error(ProviderError::Internal(
                "startup failed".to_string(),
            )),
        },
        CallSettings::default(),
        session,
        runtime,
        PromptModeRegistry::built_in(),
        "code".to_string(),
        InstructionSet::default(),
        workspace.path().to_path_buf(),
        ToolLimits::default(),
    ));
    wait_for_prompt_count(&observations, 1).await;
    // Both become ready to poll together: Enqueue wins, then startup fails before read settlement.
    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("later @context.txt"),
        })
        .unwrap();
    release.notify_one();
    let rolled_back = wait_for_error_and_snapshot(&mut event_rx, 500, |s| {
        s.turns().first().and_then(user_turn_status) == Some(UserTurnStatus::Ready)
            && s.turns().get(2).and_then(user_turn_status) == Some(UserTurnStatus::Materializing)
    })
    .await;
    let retry = wait_for_snapshot(&mut event_rx, 500, |s| {
        s.turns().get(3).and_then(assistant_turn_text).as_deref() == Some("retry accepted")
    })
    .await;
    drop(cmd_tx);
    handle.await.unwrap().unwrap();
    let Turn::User(first_user) = &retry.turns()[0] else {
        panic!("expected user")
    };
    let Turn::User(later_user) = &retry.turns()[2] else {
        panic!("expected user")
    };
    let Turn::User(rolled_back_user) = &rolled_back.turns()[2] else {
        panic!("expected user")
    };
    assert_eq!(first_user.id(), first);
    assert!(matches!(&retry.turns()[1], Turn::User(user) if user.id() == second));
    assert!(
        matches!(&rolled_back.turns()[1], Turn::User(user) if user.id() == second && user.status() == UserTurnStatus::Ready)
    );
    assert_eq!(later_user.id(), rolled_back_user.id());
    assert_eq!(
        retry.turns()[0..3]
            .iter()
            .map(user_turn_status)
            .collect::<Vec<_>>(),
        vec![Some(UserTurnStatus::Done); 3]
    );
    let prompts = observations.prompts.lock().unwrap();
    assert_eq!(prompts.len(), 2);
    assert!(
        matches!(prompts[1].as_slice(), [PromptTurn::User { .. }, PromptTurn::User { .. }, PromptTurn::User { .. }, PromptTurn::ToolCall { .. }, PromptTurn::ToolOutput { output, .. }] if output == "1: context")
    );
}
