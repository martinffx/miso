use crate::common::*;
use async_stream::stream as async_stream;
use miso::agent::live_session::StartupSessionMode;
use miso::agent::loop_task::agent_task_with_modes;
use miso::agent::projection::{PromptProjection, PromptTurn};
use miso::agent::protocol::Command;
use miso::agent::types::{
    CallSettings, Session, ToolItemStatus, Turn, TurnStatus, UserMessage, UserTurnStatus,
};
use miso::config::ToolLimits;
use miso::instructions::InstructionSet;
use miso::prompt::PromptModeRegistry;
use miso::provider::trait_def::Provider;
use miso::provider::types::{ProviderError, ProviderEvent, ProviderReasoningItem, StopReason};
use std::fs;
use std::num::NonZeroUsize;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;
use uuid::Uuid;

#[tokio::test]
async fn pending_steering_preempts_continuation_after_tools_settle_before_done() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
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
    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    let first_submission = Uuid::new_v4();
    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: first_submission,
            text: "first".into(),
        })
        .unwrap();
    wait_for_submission_accepted(&mut event_rx, first_submission).await;
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| {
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
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| session.has_ready_user_turn()).await;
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
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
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
    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "test".into(),
        })
        .unwrap();

    let session = wait_for_error_and_snapshot(&mut event_rx, 500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::AwaitingToolResponse)
            && provider_tool_items(&session.turns()[1]).len() == 8
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    let tools = provider_tool_items(&session.turns()[1]);
    assert_eq!(tools.len(), 8);
    assert_eq!(tools[0].status(), ToolItemStatus::Pending);
    assert_eq!(tools[1].status(), ToolItemStatus::Failed);
    assert_eq!(tools[1].result().unwrap().code(), Some("unknown_tool"));
    assert_eq!(tools[2].status(), ToolItemStatus::Failed);
    assert_eq!(tools[3].status(), ToolItemStatus::Failed);
    assert_eq!(tools[4].status(), ToolItemStatus::Failed);
    assert_eq!(tools[5].status(), ToolItemStatus::Pending);
    assert_eq!(tools[6].status(), ToolItemStatus::Pending);
    assert_eq!(tools[7].status(), ToolItemStatus::Failed);
}

#[tokio::test]
async fn duplicate_correlation_after_admission_does_not_obscure_tool_execution() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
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

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "write".into(),
        })
        .unwrap();
    let session = wait_for_error_and_snapshot(&mut event_rx, 500, |session| {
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
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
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

    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "test".into(),
        })
        .unwrap();

    wait_for_snapshot(&mut event_rx, 500, |session| {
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

    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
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
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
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

    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "first".into(),
        })
        .unwrap();
    wait_for_snapshot(&mut event_rx, 500, |session| {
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
    wait_for_submission_accepted(&mut event_rx, steering_submission).await;

    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().len() == 3 && session.has_ready_user_turn()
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
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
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

    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    let first_submission = Uuid::new_v4();
    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: first_submission,
            text: "first".into(),
        })
        .unwrap();
    wait_for_submission_accepted(&mut event_rx, first_submission).await;
    wait_for_snapshot(&mut event_rx, 500, Session::is_in_flight).await;

    let second_submission = Uuid::new_v4();
    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: second_submission,
            text: "second".into(),
        })
        .unwrap();
    wait_for_submission_accepted(&mut event_rx, second_submission).await;
    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "third".into(),
        })
        .unwrap();
    wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().len() == 3
            && session.has_ready_user_turn()
            && user_turn_text(&session.turns()[2]).as_deref() == Some("second\n\nthird")
    })
    .await;

    cmd_tx.send(Command::Cancel).unwrap();

    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().len() == 3
            && session.has_ready_user_turn()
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
    assert!(session.has_ready_user_turn());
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

#[tokio::test]
async fn assistant_terminal_state_promotes_pending_steering() {
    struct BoundaryProvider {
        observations: ProviderObservations,
        release_first: Arc<Notify>,
        calls: Arc<Mutex<usize>>,
    }

    impl Provider for BoundaryProvider {
        #[allow(clippy::manual_async_fn)]
        fn stream(
            &self,
            session_id: Uuid,
            projection: &PromptProjection,
            settings: &CallSettings,
        ) -> impl std::future::Future<
            Output = Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>,
        > + Send {
            self.observations
                .prompts
                .lock()
                .unwrap()
                .push(projection.turns().to_vec());
            self.observations
                .system_contexts
                .lock()
                .unwrap()
                .push(projection.system_context().rendered().to_string());
            self.observations
                .session_ids
                .lock()
                .unwrap()
                .push(session_id);
            self.observations
                .settings
                .lock()
                .unwrap()
                .push(settings.clone());
            let call = {
                let mut calls = self.calls.lock().unwrap();
                *calls += 1;
                *calls
            };
            let release_first = self.release_first.clone();

            async move {
                if call == 1 {
                    Box::pin(async_stream! {
                        yield ProviderEvent::TextDelta("partial".to_string());
                        release_first.notified().await;
                        yield ProviderEvent::Done { stop_reason: StopReason::EndTurn };
                    })
                        as Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>
                } else {
                    Box::pin(futures::stream::pending())
                        as Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>
                }
            }
        }
    }

    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let release_first = Arc::new(Notify::new());
    let provider = BoundaryProvider {
        observations: observations.clone(),
        release_first: release_first.clone(),
        calls: Arc::new(Mutex::new(0)),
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
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "first".into(),
        })
        .unwrap();
    wait_for_snapshot(&mut event_rx, 500, |session| {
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

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "second".into(),
        })
        .unwrap();
    let terminal = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().len() == 3 && session.has_ready_user_turn()
    })
    .await;

    release_first.notify_waiters();

    let finalized = wait_for_snapshot(&mut event_rx, 500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
            && session.has_ready_user_turn()
    })
    .await;

    wait_for_prompt_count(&observations, 2).await;

    drop(cmd_tx);
    handle.abort();
    let _ = handle.await;

    assert_eq!(terminal.turns().len(), 3);
    assert_eq!(finalized.turns().len(), 3);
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
                content: "second".to_string(),
            },
        ]
    );
}

#[tokio::test]
async fn abnormal_stream_end_preserves_interrupted_assistant_and_promotes_pending_steering() {
    struct BoundaryProvider {
        observations: ProviderObservations,
        release_first: Arc<Notify>,
        calls: Arc<Mutex<usize>>,
    }

    impl Provider for BoundaryProvider {
        #[allow(clippy::manual_async_fn)]
        fn stream(
            &self,
            session_id: Uuid,
            projection: &PromptProjection,
            settings: &CallSettings,
        ) -> impl std::future::Future<
            Output = Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>,
        > + Send {
            self.observations
                .prompts
                .lock()
                .unwrap()
                .push(projection.turns().to_vec());
            self.observations
                .system_contexts
                .lock()
                .unwrap()
                .push(projection.system_context().rendered().to_string());
            self.observations
                .session_ids
                .lock()
                .unwrap()
                .push(session_id);
            self.observations
                .settings
                .lock()
                .unwrap()
                .push(settings.clone());
            let call = {
                let mut calls = self.calls.lock().unwrap();
                *calls += 1;
                *calls
            };
            let release_first = self.release_first.clone();

            async move {
                if call == 1 {
                    Box::pin(async_stream! {
                        yield ProviderEvent::TextDelta("partial".to_string());
                        release_first.notified().await;
                    })
                        as Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>
                } else {
                    Box::pin(futures::stream::pending())
                        as Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>
                }
            }
        }
    }

    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let release_first = Arc::new(Notify::new());
    let provider = BoundaryProvider {
        observations: observations.clone(),
        release_first: release_first.clone(),
        calls: Arc::new(Mutex::new(0)),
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
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "first".into(),
        })
        .unwrap();
    wait_for_snapshot(&mut event_rx, 500, |session| {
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

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "second".into(),
        })
        .unwrap();
    wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().len() == 3 && session.has_ready_user_turn()
    })
    .await;

    release_first.notify_waiters();

    let interrupted = wait_for_snapshot(&mut event_rx, 500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Interrupted)
            && session.has_ready_user_turn()
    })
    .await;

    wait_for_prompt_count(&observations, 2).await;

    drop(cmd_tx);
    handle.abort();
    let _ = handle.await;

    assert_eq!(
        assistant_turn_text(&interrupted.turns()[1]).as_deref(),
        Some("partial")
    );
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
                content: "second".to_string(),
            },
        ]
    );
}

#[tokio::test]
async fn provider_errors_interrupt_active_assistant_and_do_not_repend_consumed_user_turns() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![
            ProviderEvent::TextDelta("partial".to_string()),
            ProviderEvent::Error(ProviderError::Api {
                message: "model error".to_string(),
                status_code: Some(500),
                error_code: None,
            }),
        ])],
        observations.clone(),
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
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "test".into(),
        })
        .unwrap();

    let session = wait_for_error_and_snapshot(&mut event_rx, 500, |session| {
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

    assert_eq!(
        assistant_turn_text(&session.turns()[1]).as_deref(),
        Some("partial")
    );
    assert!(session.pending_user_turn_id().is_none());
    assert_eq!(observations.prompts.lock().unwrap().len(), 1);
    flush_store(&store).await;
    let persisted = store.read(session.id()).unwrap();
    assert_eq!(
        assistant_turn_status(&persisted.session.turns()[1]),
        Some(TurnStatus::Interrupted)
    );
    assert!(
        assistant_turn_ended_at(&persisted.session.turns()[1])
            .flatten()
            .is_some()
    );
}

#[tokio::test]
async fn raw_reasoning_first_event_marks_submitting_user_turn_done() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![
            ProviderEvent::ReasoningTextDelta {
                provider_id: Some("rs_1".to_string()),
                delta: "raw reasoning".to_string(),
            },
            ProviderEvent::Error(ProviderError::Api {
                message: "model error".to_string(),
                status_code: Some(500),
                error_code: None,
            }),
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
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "test".into(),
        })
        .unwrap();

    let session = wait_for_error_and_snapshot(&mut event_rx, 500, |session| {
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

    assert!(session.pending_user_turn_id().is_none());
}

#[tokio::test]
async fn tool_response_completes_the_matching_tool_item_output() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![
            ProviderEvent::TextDelta("continued".to_string()),
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ])],
        observations.clone(),
    );

    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());
    let (session, tool_item_id) =
        paused_tool_session("first", "assistant asks: ", ToolItemStatus::Pending);

    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    let _ = next_snapshot(&mut event_rx).await;

    cmd_tx
        .send(Command::ToolResponse {
            tool_item_id,
            response: UserMessage::new("approved"),
        })
        .unwrap();

    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().len() == 2
            && session.tool_item_status(tool_item_id) == Some(ToolItemStatus::Completed)
            && session.tool_item_output(tool_item_id) == Some("approved")
            && session
                .turns()
                .get(1)
                .map(|turn| &**turn)
                .and_then(assistant_turn_status)
                == Some(TurnStatus::Finalized)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(session.turns().len(), 2);
    assert!(session.pending_user_turn_id().is_none());
    assert_eq!(
        session.tool_item_status(tool_item_id),
        Some(ToolItemStatus::Completed)
    );
    assert_eq!(session.tool_item_output(tool_item_id), Some("approved"));
    assert_eq!(
        assistant_turn_text(&session.turns()[1]).as_deref(),
        Some("assistant asks: continued")
    );
    let prompts = observations.prompts.lock().unwrap().clone();
    assert_eq!(prompts.len(), 1);
    assert_eq!(
        prompts[0],
        vec![
            PromptTurn::User {
                content: "first".to_string(),
            },
            PromptTurn::Assistant {
                content: "assistant asks: ".to_string(),
            },
            PromptTurn::ToolCall {
                call_id: format!("call_append_{tool_item_id}"),
                name: "approval".to_string(),
                arguments: "Need approval?".to_string(),
            },
            PromptTurn::ToolOutput {
                call_id: format!("call_append_{tool_item_id}"),
                output: "approved".to_string(),
            },
        ]
    );
}

#[tokio::test]
async fn tool_response_rejects_unknown_tool_item_ids() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(vec![], ProviderObservations::default());

    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());
    let (session, _tool_item_id) =
        paused_tool_session("first", "assistant asks: ", ToolItemStatus::Pending);

    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    let _ = next_snapshot(&mut event_rx).await;

    cmd_tx
        .send(Command::ToolResponse {
            tool_item_id: Uuid::new_v4(),
            response: UserMessage::new("approved"),
        })
        .unwrap();

    wait_for_error(&mut event_rx, 500, |err| err.contains("unknown tool item")).await;

    drop(cmd_tx);
    let _ = handle.await;
}

#[tokio::test]
async fn tool_response_rejects_terminal_tool_items() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(vec![], ProviderObservations::default());

    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());
    let (session, tool_item_id) =
        paused_tool_session("first", "assistant asks: ", ToolItemStatus::Completed);

    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    let _ = next_snapshot(&mut event_rx).await;

    cmd_tx
        .send(Command::ToolResponse {
            tool_item_id,
            response: UserMessage::new("approved"),
        })
        .unwrap();

    wait_for_error(&mut event_rx, 500, |err| err.contains("terminal tool item")).await;

    drop(cmd_tx);
    let _ = handle.await;
}

#[tokio::test]
async fn tool_response_rejects_running_tool_items() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(vec![], ProviderObservations::default());

    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());
    let (session, tool_item_id) =
        paused_tool_session("first", "assistant asks: ", ToolItemStatus::Running);

    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    let _ = next_snapshot(&mut event_rx).await;

    cmd_tx
        .send(Command::ToolResponse {
            tool_item_id,
            response: UserMessage::new("approved"),
        })
        .unwrap();

    wait_for_error(&mut event_rx, 500, |err| {
        err.contains("running tool item cannot accept a response")
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;
}

#[tokio::test]
async fn idle_command_channel_closure_cancels_open_tool_items_before_exit() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(vec![], observations.clone());

    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let (session, tool_item_id) =
        paused_tool_session("first", "assistant asks: ", ToolItemStatus::Running);

    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    let _ = next_snapshot(&mut event_rx).await;

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "second".into(),
        })
        .unwrap();

    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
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
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(vec![StreamScript::Hanging(vec![])], observations.clone());

    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let (session, tool_item_id) =
        paused_tool_session("first", "assistant asks: ", ToolItemStatus::Running);

    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    let _ = next_snapshot(&mut event_rx).await;

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "second".into(),
        })
        .unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| session.has_ready_user_turn()).await;

    cmd_tx.send(Command::Cancel).unwrap();

    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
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
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(vec![], ProviderObservations::default());

    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let (session, tool_item_id) =
        paused_tool_session("first", "assistant asks: ", ToolItemStatus::Pending);

    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    let _ = next_snapshot(&mut event_rx).await;

    cmd_tx.send(Command::Cancel).unwrap();

    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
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
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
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
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| {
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
    let cancelled = wait_for_snapshot(&mut event_rx, 500, |session| {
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
    let recovered = wait_for_snapshot(&mut event_rx, 500, |session| {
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
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(vec![], ProviderObservations::default());

    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    cmd_tx.send(Command::Cancel).unwrap();
    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "hello".into(),
        })
        .unwrap();

    let session =
        wait_for_snapshot(&mut event_rx, 500, |session| !session.turns().is_empty()).await;

    drop(cmd_tx);
    let _ = handle.await;

    assert!(!session.turns().is_empty());
}

#[tokio::test]
async fn thinking_deltas_create_thinking_item_without_changing_response_text() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![
            ProviderEvent::ReasoningSummaryDelta {
                provider_id: Some("rs_1".to_string()),
                delta: "I ".to_string(),
            },
            ProviderEvent::ReasoningSummaryDelta {
                provider_id: Some("rs_1".to_string()),
                delta: "think".to_string(),
            },
            ProviderEvent::TextDelta("answer".to_string()),
            ProviderEvent::ReasoningDone(ProviderReasoningItem {
                provider_id: Some("rs_1".to_string()),
                summaries: vec!["I think".to_string()],
                content: Vec::new(),
                encrypted_content: Some("encrypted".to_string()),
            }),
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
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());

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
        assistant_turn_text(&session.turns()[1]).as_deref(),
        Some("answer")
    );
    assert_eq!(
        assistant_reasoning_text(&session.turns()[1]).as_deref(),
        Some("I think")
    );
}

#[tokio::test]
async fn reasoning_done_first_creates_reasoning_item_for_replay() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![
            ProviderEvent::ReasoningDone(ProviderReasoningItem {
                provider_id: Some("rs_1".to_string()),
                summaries: vec!["checked".to_string()],
                content: Vec::new(),
                encrypted_content: Some("encrypted".to_string()),
            }),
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
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());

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
        assistant_turn_text(&session.turns()[1]).as_deref(),
        Some("")
    );
    assert_eq!(
        assistant_reasoning_text(&session.turns()[1]).as_deref(),
        Some("checked")
    );
    assert_eq!(
        assistant_reasoning_encrypted_content(&session.turns()[1]),
        Some("encrypted")
    );
}
