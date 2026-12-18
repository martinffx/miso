use super::common::*;
use crate::agent::live_session::StartupSessionMode;
use crate::agent::projection::{PromptProjection, PromptTurn};
use crate::agent::protocol::{Action, Command};
use crate::agent::types::apply_settings;
use crate::agent::types::{CallSettings, TurnStatus, UserTurnStatus};
use crate::config::ToolLimits;
use crate::provider::trait_def::Provider;
use crate::provider::types::{ProviderError, ProviderEvent, StopReason};
use chrono::Utc;
use futures::stream;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;
use uuid::Uuid;

#[tokio::test]
async fn command_channel_closure_during_provider_startup_recovers_submitting_turn() {
    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());
    let handle = tokio::spawn(agent_task(
        cmd_rx,
        BlockingStartupProvider,
        settings,
        runtime,
    ));

    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "hello".into(),
        })
        .unwrap();
    let submitting = wait_for_snapshot(500, |session| session.has_submitting_user_turn()).await;
    drop(cmd_tx);

    tokio::time::timeout(tokio::time::Duration::from_secs(2), handle)
        .await
        .expect(
            "agent should observe its command channel closing while provider startup is stalled",
        )
        .unwrap()
        .unwrap();

    flush_store(&store).await;
    let persisted = store.read(submitting.id()).unwrap();
    assert!(!persisted.session.has_submitting_user_turn());
    assert!(persisted.session.has_ready_user_turn());
}

#[tokio::test]
async fn cancel_during_provider_startup_restores_the_message_without_an_interrupted_assistant_turn()
{
    let settings = CallSettings::with_model("openai/gpt-startup".parse().unwrap());
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        BlockingStartupProvider,
        settings,
        runtime,
    ));

    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "hello".into(),
        })
        .unwrap();
    let submitting = wait_for_snapshot(500, |session| session.turns().len() == 1).await;
    cmd_tx.send(cancel_current()).unwrap();

    // The message goes back to the Composer instead of waiting for the next one.
    let cancelled = wait_for_snapshot(500, |session| {
        session.turns().is_empty() && !session.pending_restorations().is_empty()
    })
    .await;

    assert_eq!(submitting.id(), cancelled.id());
    assert_eq!(restored_texts(&cancelled), [vec!["hello".to_string()]]);
    assert!(!cancelled.is_in_flight());
    assert!(!cancelled.has_ready_user_turn());
    acknowledge_restorations_and_assert_no_empty_root(&cmd_tx, &cancelled, &store).await;

    drop(cmd_tx);
    let _ = handle.await;
}

#[tokio::test]
async fn cancel_after_stream_start_before_first_event_restores_the_message() {
    let observations = ProviderObservations::default();
    let stream_ready = Arc::new(Notify::new());
    let provider = ImmediatePendingStreamProvider {
        observations,
        stream_ready: stream_ready.clone(),
    };
    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());

    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, runtime));

    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "hello".into(),
        })
        .unwrap();
    let submitting = wait_for_snapshot(500, |session| session.has_submitting_user_turn()).await;
    stream_ready.notified().await;

    cmd_tx.send(cancel_current()).unwrap();

    let cancelled = wait_for_snapshot(500, |session| {
        session.turns().is_empty() && !session.pending_restorations().is_empty()
    })
    .await;

    assert_eq!(cancelled.id(), submitting.id());
    assert_eq!(restored_texts(&cancelled), [vec!["hello".to_string()]]);
    acknowledge_restorations_and_assert_no_empty_root(&cmd_tx, &cancelled, &store).await;

    drop(cmd_tx);
    let _ = handle.await;
}

#[tokio::test]
async fn new_session_during_submitting_gap_leaves_no_orphaned_submitting_turn() {
    let settings = CallSettings::with_model("openai/gpt-startup".parse().unwrap());
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        BlockingStartupProvider,
        settings,
        runtime,
    ));

    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "hello".into(),
        })
        .unwrap();
    let submitting = wait_for_snapshot(500, |session| session.turns().len() == 1).await;

    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "/clear".into(),
        })
        .unwrap();

    let cleared = wait_for_snapshot(500, |session| session.turns().is_empty()).await;

    drop(cmd_tx);
    let _ = handle.await;

    flush_store(&store).await;
    let persisted = store.read(submitting.id()).unwrap();
    assert_ne!(cleared.id(), submitting.id());
    assert!(persisted.session.has_ready_user_turn());
    assert!(!persisted.session.has_submitting_user_turn());
}

#[tokio::test]
async fn shutdown_during_submitting_gap_leaves_durable_state_recoverable_on_restart() {
    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        BlockingStartupProvider,
        settings,
        runtime,
    ));

    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "hello".into(),
        })
        .unwrap();
    let submitting = wait_for_snapshot(500, |session| session.turns().len() == 1).await;

    cmd_tx.send_command(Command::Shutdown).unwrap();
    let _ = handle.await;

    flush_store(&store).await;
    let persisted = store.read(submitting.id()).unwrap();
    assert!(persisted.session.has_ready_user_turn());
    assert!(!persisted.session.has_submitting_user_turn());

    flush_store(&store).await;
    let (runtime, resumed) = start_runtime_with_settings(
        store,
        StartupSessionMode::Resume(submitting.id()),
        CallSettings::default(),
    );
    drop(runtime);
    assert!(resumed.has_ready_user_turn());
    assert!(!resumed.has_submitting_user_turn());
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
            _: &crate::provider::types::CallScope,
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

    let stream_count = Arc::new(Mutex::new(0));
    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());
    let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        CountingBlockingStartupProvider {
            stream_count: stream_count.clone(),
        },
        settings,
        runtime,
    ));

    let sent = cmd_tx.request(Action::SubmitComposer {
        submission_id: Uuid::new_v4(),
        text: "first".into(),
    });
    wait_for_submission_accepted(sent).await;
    let _ = wait_for_snapshot(500, |session| session.turns().len() == 1).await;
    tokio::task::yield_now().await;
    assert_eq!(*stream_count.lock().unwrap(), 1);

    let sent = cmd_tx.request(Action::SubmitComposer {
        submission_id: Uuid::new_v4(),
        text: "second".into(),
    });
    wait_for_submission_accepted(sent).await;
    let _ = wait_for_snapshot(500, |session| {
        session.turns().len() == 2
            && session.has_submitting_user_turn()
            && session.has_ready_user_turn()
    })
    .await;
    tokio::task::yield_now().await;

    cmd_tx.send(cancel_current()).unwrap();
    let cancelled = wait_for_snapshot(500, |session| {
        session.turns().is_empty() && !session.pending_restorations().is_empty()
    })
    .await;

    // Both messages go back, oldest first, so neither is sent with the next one.
    assert_eq!(
        restored_texts(&cancelled),
        [vec!["first".to_string()], vec!["second".to_string()]]
    );

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(*stream_count.lock().unwrap(), 1);
}

#[tokio::test]
async fn first_text_event_marks_submitting_user_turn_done() {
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
    let (runtime, _session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());
    let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());

    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, runtime));

    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "prompt".into(),
        })
        .unwrap();
    let session = wait_for_snapshot(500, |session| {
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
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        }])],
        ProviderObservations::default(),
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
            text: "prompt".into(),
        })
        .unwrap();
    let session = wait_for_snapshot(500, |session| {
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
    let (runtime, _session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());

    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, runtime));

    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "prompt".into(),
        })
        .unwrap();
    let session = wait_for_error_and_snapshot(500, |session| {
        session.turns().len() == 1
            && user_turn_status(&session.turns()[0]) == Some(UserTurnStatus::Ready)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    flush_store(&store).await;
    let persisted = store.read(session.id()).unwrap();
    assert_eq!(
        persisted.session.has_ready_user_turn(),
        session.has_ready_user_turn()
    );
    assert!(!persisted.session.has_submitting_user_turn());
}

#[tokio::test]
async fn stream_end_before_first_event_does_not_create_empty_interrupted_assistant_turn() {
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![])],
        ProviderObservations::default(),
    );
    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());

    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, runtime));

    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "prompt".into(),
        })
        .unwrap();
    let session = wait_for_snapshot(500, |session| {
        session.turns().len() == 1
            && user_turn_status(&session.turns()[0]) == Some(UserTurnStatus::Ready)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    flush_store(&store).await;
    let persisted = store.read(session.id()).unwrap();
    assert_eq!(session.turns().len(), 1);
    assert_eq!(persisted.session.turns().len(), 1);
}

#[tokio::test]
async fn resumed_sessions_use_current_runtime_settings_for_future_calls() {
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(vec![StreamScript::Finite(vec![])], observations.clone());
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let mut session = finalized_session("saved", "history");
    apply_settings(
        &mut session,
        CallSettings::with_model("openrouter/stale/model".parse().unwrap()),
    );
    let record = stored_record(session, Utc::now());
    seed_record(&store, &record);
    let settings = CallSettings::with_model("openrouter/current/model".parse().unwrap());
    flush_store(&store).await;
    let (runtime, _session) = start_runtime_with_settings(
        store,
        StartupSessionMode::Resume(record.id()),
        settings.clone(),
    );
    let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());

    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, runtime));

    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "follow up".into(),
        })
        .unwrap();
    let _ = wait_for_snapshot(500, |session| session.turns().len() == 3).await;

    drop(cmd_tx);
    // Settings are not on the Feed: the Session the loop ends with carries the runtime's.
    let ended = handle.await.unwrap().unwrap();

    assert_eq!(
        ended.settings().model,
        "openrouter/current/model".parse().unwrap()
    );
    assert_eq!(
        observations.settings.lock().unwrap()[0].model,
        "openrouter/current/model".parse().unwrap()
    );
}

/// The texts of the Pending Restorations, oldest first.
fn restored_texts(session: &crate::agent::types::Session) -> Vec<Vec<String>> {
    session
        .pending_restorations()
        .iter()
        .map(|turn| turn.items.clone())
        .collect()
}

/// The first call never replies: it stalls in startup. Later calls read the script.
struct FirstCallStalls {
    calls: std::sync::atomic::AtomicUsize,
    inner: ScriptedProvider,
}

impl Provider for FirstCallStalls {
    #[allow(clippy::manual_async_fn)]
    fn stream(
        &self,
        scope: &crate::provider::types::CallScope,
        projection: &PromptProjection,
        settings: &CallSettings,
    ) -> impl std::future::Future<
        Output = Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>,
    > + Send {
        let stalls = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
        // Only a call that goes ahead is seen by the script.
        let next = (!stalls).then(|| self.inner.stream(scope, projection, settings));
        async move {
            match next {
                Some(next) => next.await,
                None => futures::future::pending().await,
            }
        }
    }
}

fn done_script() -> StreamScript {
    StreamScript::Finite(vec![
        ProviderEvent::TextDelta("noted".to_string()),
        ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        },
    ])
}

/// After a Cancel before the first event, the next call carries only the message typed after it.
#[tokio::test]
async fn the_call_after_a_cancel_before_the_first_event_carries_only_the_new_message() {
    for stalls_in_startup in [true, false] {
        let observations = ProviderObservations::default();
        let settings = CallSettings::default();
        let dir = tempfile::tempdir().unwrap();
        let store = session_store(dir.path());
        let (runtime, _session) =
            start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());
        let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());
        let handle = if stalls_in_startup {
            let provider = FirstCallStalls {
                calls: Default::default(),
                inner: ScriptedProvider::new(vec![done_script()], observations.clone()),
            };
            tokio::spawn(agent_task(cmd_rx, provider, settings, runtime))
        } else {
            let provider = ScriptedProvider::new(
                vec![StreamScript::Hanging(Vec::new()), done_script()],
                observations.clone(),
            );
            tokio::spawn(agent_task(cmd_rx, provider, settings, runtime))
        };

        cmd_tx
            .send(Action::SubmitComposer {
                submission_id: Uuid::new_v4(),
                text: "cancelled".into(),
            })
            .unwrap();
        wait_for_snapshot(500, |session| session.has_submitting_user_turn()).await;
        cmd_tx.send(cancel_current()).unwrap();
        wait_for_snapshot(500, |session| !session.pending_restorations().is_empty()).await;
        cmd_tx
            .send(Action::SubmitComposer {
                submission_id: Uuid::new_v4(),
                text: "fresh".into(),
            })
            .unwrap();
        wait_for_prompt_count(&observations, if stalls_in_startup { 1 } else { 2 }).await;
        let prompts = observations.prompts.lock().unwrap().clone();

        assert_eq!(
            prompts.last().unwrap(),
            &[PromptTurn::User {
                content: "fresh".into()
            }],
            "stalls_in_startup: {stalls_in_startup}"
        );
        drop(cmd_tx);
        let _ = handle.await;
    }
}

/// A retry of a Cancel gets its first reply and restores nothing more.
#[tokio::test]
async fn a_retried_cancel_restores_once() {
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let settings = CallSettings::default();
    let (runtime, _session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());
    let session_id = runtime.session().id();
    let (cmd_tx, cmd_rx) = root_channel(session_id);
    let handle = tokio::spawn(agent_task(
        cmd_rx,
        BlockingStartupProvider,
        settings,
        runtime,
    ));
    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "hello".into(),
        })
        .unwrap();
    wait_for_snapshot(500, |session| session.turns().len() == 1).await;

    let request_id = Uuid::new_v4();
    let cancel = |reply| Command::Request {
        request_id,
        session_id,
        reply,
        action: cancel_current(),
    };
    let (first, first_reply) = crate::agent::protocol::ReplySender::channel();
    cmd_tx.send_command(cancel(first)).unwrap();
    let first_reply = first_reply.await.unwrap();
    let (second, second_reply) = crate::agent::protocol::ReplySender::channel();
    cmd_tx.send_command(cancel(second)).unwrap();
    let second_reply = second_reply.await.unwrap();
    let cancelled =
        wait_for_snapshot(500, |session| !session.pending_restorations().is_empty()).await;

    assert_eq!(first_reply, second_reply);
    assert_eq!(restored_texts(&cancelled), [vec!["hello".to_string()]]);
    drop(cmd_tx);
    let _ = handle.await;
}

/// A message whose file references were read goes back as typed, without the read context, and
/// the next call carries only the new message.
#[tokio::test]
async fn a_cancelled_message_with_file_references_goes_back_as_typed() {
    let workspace = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("context.txt"), "context").unwrap();
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let (runtime, _session) = start_runtime_with_settings(
        store.clone(),
        StartupSessionMode::New,
        CallSettings::default(),
    );
    let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Hanging(Vec::new()), done_script()],
        observations.clone(),
    );
    let handle = tokio::spawn(run_agent_loop(workspace_config(
        cmd_rx,
        provider,
        runtime,
        workspace.path().to_path_buf(),
        ToolLimits::default(),
    )));
    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "read @context.txt".into(),
        })
        .unwrap();
    wait_for_prompt_count(&observations, 1).await;
    wait_for_snapshot(500, |session| session.has_submitting_user_turn()).await;
    cmd_tx.send(cancel_current()).unwrap();
    let cancelled =
        wait_for_snapshot(500, |session| !session.pending_restorations().is_empty()).await;
    assert_eq!(
        restored_texts(&cancelled),
        [vec!["read @context.txt".to_string()]]
    );
    assert!(cancelled.turns().is_empty());

    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "fresh".into(),
        })
        .unwrap();
    wait_for_prompt_count(&observations, 2).await;
    assert_eq!(
        observations.prompts.lock().unwrap()[1],
        [PromptTurn::User {
            content: "fresh".into()
        }]
    );
    drop(cmd_tx);
    handle.await.unwrap().unwrap();
}
