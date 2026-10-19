use crate::common::*;
use futures::StreamExt;
use futures::stream;
use miso::agent::live_session::StartupSessionMode;
use miso::agent::loop_task::agent_task_with_modes;
use miso::agent::projection::{PromptProjection, PromptTurn};
use miso::agent::protocol::{AgentEvent, Command};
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
        .send(Command::SubmitComposer {
            submission_id,
            text: "Use @context.txt".into(),
        })
        .unwrap();

    wait_for_submission_accepted(&mut event_rx, submission_id).await;
    let materializing = next_snapshot(&mut event_rx).await;
    flush_store(&store).await;
    let persisted = store.read(materializing.id()).unwrap();

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        user_turn_status(&materializing.turns()[0]),
        Some(UserTurnStatus::Materializing)
    );
    // The saver writes the latest Session, which may already have moved past Materializing once
    // the read finished. The stored turn holds the submitted text and has left Pending.
    let stored = &persisted.session.turns()[0];
    assert_eq!(user_turn_text(stored).as_deref(), Some("Use @context.txt"));
    assert_ne!(user_turn_status(stored), Some(UserTurnStatus::Pending));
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
        .send(Command::SubmitComposer {
            submission_id,
            text: "Use @first.txt then @second.txt".into(),
        })
        .unwrap();
    wait_for_submission_accepted(&mut event_rx, submission_id).await;
    let ready = wait_for_snapshot(&mut event_rx, 500, |session| {
        session
            .turns()
            .front()
            .map(|turn| &**turn)
            .and_then(user_turn_status)
            == Some(UserTurnStatus::Ready)
    })
    .await;
    flush_store(&store).await;
    let persisted = store.read(ready.id()).unwrap().session;

    drop(cmd_tx);
    let _ = handle.await;

    let Turn::User(user) = &*ready.turns()[0] else {
        panic!("expected user turn")
    };
    assert_eq!(
        user.tool_items()
            .iter()
            .map(|item| item.output())
            .collect::<Vec<_>>(),
        vec![Some("1: first"), Some("1: second")]
    );
    let Turn::User(persisted_user) = &*persisted.turns()[0] else {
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
        .send(Command::SubmitComposer {
            submission_id,
            text: "keep this text and missing @does-not-exist.txt".into(),
        })
        .unwrap();
    wait_for_submission_accepted(&mut event_rx, submission_id).await;

    let materializing = next_snapshot(&mut event_rx).await;
    assert_eq!(
        materializing
            .turns()
            .front()
            .map(|turn| &**turn)
            .and_then(user_turn_status),
        Some(UserTurnStatus::Materializing)
    );
    let turn_id = materializing.open_accumulation_turn_id().unwrap();
    let removed = next_snapshot(&mut event_rx).await;
    assert!(removed.turns().is_empty());
    let failed = wait_for_published(&mut event_rx, 5000, |session| {
        !session.live().preparation_failures().is_empty()
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    // The Session now has no turns, so it is not written again; the store never holds an empty
    // root.
    assert_no_empty_root_written(&store, removed.id()).await;
    assert!(!removed.pending_restorations().is_empty());
    let restorations = removed.pending_restorations();
    assert_eq!(restorations.len(), 1);
    assert_eq!(restorations[0].turn_id, turn_id);
    assert_eq!(
        restorations[0].items,
        vec!["keep this text and missing @does-not-exist.txt"]
    );
    assert_eq!(failed.live().preparation_failures().len(), 1);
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
        .send(Command::SubmitComposer {
            submission_id,
            text: "plain text".into(),
        })
        .unwrap();

    wait_for_submission_accepted(&mut event_rx, submission_id).await;
    let ready = wait_for_snapshot(&mut event_rx, 500, |session| {
        session
            .turns()
            .front()
            .map(|turn| &**turn)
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
    flush_store(&store).await;
    assert_ne!(
        user_turn_status(&store.read(ready.id()).unwrap().session.turns()[0]),
        Some(UserTurnStatus::Pending)
    );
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
        .send(Command::SubmitComposer {
            submission_id: initial_submission,
            text: "initial".into(),
        })
        .unwrap();
    wait_for_submission_accepted(&mut event_rx, initial_submission).await;
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_text)
            .as_deref()
            == Some("partial")
    })
    .await;

    let first_steering = Uuid::new_v4();
    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: first_steering,
            text: "first steering".into(),
        })
        .unwrap();
    wait_for_submission_accepted(&mut event_rx, first_steering).await;
    let ready = wait_for_snapshot(&mut event_rx, 500, |session| {
        session
            .turns()
            .get(2)
            .map(|turn| &**turn)
            .and_then(user_turn_status)
            == Some(UserTurnStatus::Ready)
    })
    .await;
    let open_turn_id = ready.open_accumulation_turn_id().unwrap();

    let second_steering = Uuid::new_v4();
    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: second_steering,
            text: "add @context.txt".into(),
        })
        .unwrap();
    wait_for_submission_accepted(&mut event_rx, second_steering).await;
    let materializing = wait_for_snapshot(&mut event_rx, 500, |session| {
        session
            .turns()
            .get(2)
            .map(|turn| &**turn)
            .and_then(user_turn_status)
            == Some(UserTurnStatus::Materializing)
    })
    .await;
    let ready = wait_for_snapshot(&mut event_rx, 500, |session| {
        session
            .turns()
            .get(2)
            .map(|turn| &**turn)
            .and_then(user_turn_status)
            == Some(UserTurnStatus::Ready)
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
        ready
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status),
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
                .push(settings.model.to_string());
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
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "first".into(),
        })
        .unwrap();

    let streaming = wait_for_snapshot(&mut event_rx, 500, |session| {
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
    flush_store(&store).await;
    let initial_record = store.read(streaming.id()).unwrap();

    cmd_tx
        .send(Command::SetModel("gpt-after".to_string()))
        .unwrap();
    tokio::task::yield_now().await;
    flush_store(&store).await;
    let after_set_model = store.read(streaming.id()).unwrap();
    cmd_tx.send(Command::Cancel).unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| {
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
            .send(Command::SubmitComposer {
                submission_id: Uuid::new_v4(),
                text: text.into(),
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
    let restored = wait_for_published(&mut event_rx, 2000, |session| {
        !session.pending_restorations().is_empty()
    })
    .await
    .pending_restorations()
    .iter()
    .flat_map(|turn| turn.items.clone())
    .collect::<Vec<_>>();
    assert_no_empty_root_written(&store, session_id).await;
    // Queue another read to verify the drained scheduler can be reused.
    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "again @context.txt".into(),
        })
        .unwrap();
    let ready = wait_for_snapshot(&mut event_rx, 500, |s| s.has_ready_user_turn()).await;
    drop(cmd_tx);
    handle.await.unwrap().unwrap();
    assert_eq!(restored, vec!["read @context.txt", "and explain it"]);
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
    let submission_id = Uuid::new_v4();
    cmd_tx
        .send(Command::SubmitComposer {
            submission_id,
            text: "read @context.txt".into(),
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
    let published = last_published();
    let outcome = published
        .live()
        .submission()
        .expect("the submission was answered");
    assert_eq!(outcome.id, submission_id);
    assert!(outcome.result.is_ok(), "{:?}", outcome.result);
    flush_store(&store).await;
    let stored = store.read(session_id).unwrap().session;
    assert_eq!(
        stored
            .turns()
            .front()
            .map(|turn| &**turn)
            .and_then(user_turn_status),
        Some(UserTurnStatus::Materializing)
    );
    assert!(stored.pending_restorations().is_empty());
    while event_rx.try_recv().is_ok() {}
    flush_store(&store).await;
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
        Some(AgentEvent::SessionSnapshot(snapshot))
            if snapshot.pending_restorations().len() == 1
                && snapshot.pending_restorations()[0].items == vec!["read @context.txt"]
    ));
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
        let id = session
            .create_pending_user_turn(UserMessage::new(text))
            .unwrap();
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
    flush_store(&store).await;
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
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "later @context.txt".into(),
        })
        .unwrap();
    let ready = wait_for_snapshot(&mut event_rx, 500, |s| {
        s.turns()
            .get(2)
            .map(|turn| &**turn)
            .and_then(user_turn_status)
            == Some(UserTurnStatus::Ready)
    })
    .await;
    assert_eq!(ready.submitting_user_turn_ids(), selected);
    release.notify_one();
    let accepted = wait_for_snapshot(&mut event_rx, 500, |s| {
        s.turns()
            .iter()
            .map(|turn| &**turn)
            .filter(|t| matches!(t, Turn::Assistant(_)))
            .count()
            == 1
    })
    .await;
    drop(cmd_tx);
    handle.await.unwrap().unwrap();
    assert_eq!(
        accepted
            .turns()
            .iter()
            .take(2)
            .map(|turn| &**turn)
            .map(user_turn_status)
            .collect::<Vec<_>>(),
        vec![Some(UserTurnStatus::Done); 2]
    );
    assert_eq!(
        accepted
            .turns()
            .get(2)
            .map(|turn| &**turn)
            .and_then(user_turn_status),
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
    let first = session
        .create_pending_user_turn(UserMessage::new("first"))
        .unwrap();
    session.mark_user_turn_ready(first).unwrap();
    let second = session
        .create_pending_user_turn(UserMessage::new("second"))
        .unwrap();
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
    // Both become ready to poll together: the submission wins, then startup fails before read settlement.
    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "later @context.txt".into(),
        })
        .unwrap();
    release.notify_one();
    let rolled_back = wait_for_error_and_snapshot(&mut event_rx, 500, |s| {
        s.turns()
            .front()
            .map(|turn| &**turn)
            .and_then(user_turn_status)
            == Some(UserTurnStatus::Ready)
            && s.turns()
                .get(2)
                .map(|turn| &**turn)
                .and_then(user_turn_status)
                == Some(UserTurnStatus::Materializing)
    })
    .await;
    let retry = wait_for_snapshot(&mut event_rx, 500, |s| {
        s.turns()
            .get(3)
            .map(|turn| &**turn)
            .and_then(assistant_turn_text)
            .as_deref()
            == Some("retry accepted")
    })
    .await;
    drop(cmd_tx);
    handle.await.unwrap().unwrap();
    let Turn::User(first_user) = &*retry.turns()[0] else {
        panic!("expected user")
    };
    let Turn::User(later_user) = &*retry.turns()[2] else {
        panic!("expected user")
    };
    let Turn::User(rolled_back_user) = &*rolled_back.turns()[2] else {
        panic!("expected user")
    };
    assert_eq!(first_user.id(), first);
    assert!(matches!(&*retry.turns()[1], Turn::User(user) if user.id() == second));
    assert!(
        matches!(&*rolled_back.turns()[1], Turn::User(user) if user.id() == second && user.status() == UserTurnStatus::Ready)
    );
    assert_eq!(later_user.id(), rolled_back_user.id());
    assert_eq!(
        retry
            .turns()
            .iter()
            .take(3)
            .map(|turn| &**turn)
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
