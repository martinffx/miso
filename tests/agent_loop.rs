use futures::StreamExt;
use futures::stream;
use miso::agent::loop_task::agent_task;
use miso::agent::protocol::{AgentEvent, Command};
use miso::agent::types::{CallSettings, Entry, EntryContent, EntryStatus, Session, UserMessage};
use miso::provider::trait_def::Provider;
use miso::provider::types::{ProviderError, ProviderEvent, StopReason};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

#[derive(Clone, Default)]
struct ProviderObservations {
    logs: Arc<Mutex<Vec<Vec<Entry>>>>,
    session_ids: Arc<Mutex<Vec<Uuid>>>,
    settings: Arc<Mutex<Vec<CallSettings>>>,
}

/// Fake provider that emits scripted events.
struct FakeProvider {
    events: Vec<ProviderEvent>,
    observations: ProviderObservations,
    hang_after_events: bool,
}

impl FakeProvider {
    fn finite(events: Vec<ProviderEvent>) -> Self {
        Self {
            events,
            observations: ProviderObservations::default(),
            hang_after_events: false,
        }
    }

    fn with_observations(events: Vec<ProviderEvent>, observations: ProviderObservations) -> Self {
        Self {
            events,
            observations,
            hang_after_events: false,
        }
    }
}

impl Provider for FakeProvider {
    #[allow(clippy::manual_async_fn)]
    fn stream(
        &self,
        session_id: Uuid,
        log: &[Entry],
        settings: &CallSettings,
    ) -> impl std::future::Future<
        Output = Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>,
    > + Send {
        self.observations.logs.lock().unwrap().push(log.to_vec());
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
        let events = self.events.clone();
        let hang_after_events = self.hang_after_events;
        async move {
            if hang_after_events {
                Box::pin(stream::iter(events).chain(futures::stream::pending()))
                    as Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>
            } else {
                Box::pin(stream::iter(events))
                    as Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>
            }
        }
    }
}

async fn wait_for_snapshot(
    event_rx: &mut tokio::sync::mpsc::Receiver<AgentEvent>,
    timeout_ms: u64,
    predicate: impl Fn(&Session) -> bool,
) -> Session {
    let deadline = tokio::time::Instant::now() + tokio::time::Duration::from_millis(timeout_ms);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            panic!("Timed out waiting for in-flight session");
        }
        match tokio::time::timeout(remaining, event_rx.recv()).await {
            Ok(Some(AgentEvent::SessionSnapshot(session))) => {
                if predicate(&session) {
                    return session;
                }
            }
            Ok(Some(AgentEvent::Error(err))) => panic!("unexpected agent error: {err}"),
            Ok(None) => panic!("Event channel closed before expected snapshot"),
            Err(_) => panic!("Timed out waiting for expected snapshot"),
        }
    }
}

async fn wait_for_error_and_snapshot(
    event_rx: &mut tokio::sync::mpsc::Receiver<AgentEvent>,
    timeout_ms: u64,
    predicate: impl Fn(&Session) -> bool,
) -> Session {
    let deadline = tokio::time::Instant::now() + tokio::time::Duration::from_millis(timeout_ms);
    let mut saw_error = false;
    let mut matching_session = None;
    loop {
        if saw_error && let Some(session) = matching_session.take() {
            return session;
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            panic!("Timed out waiting for error and snapshot");
        }
        match tokio::time::timeout(remaining, event_rx.recv()).await {
            Ok(Some(AgentEvent::SessionSnapshot(session))) => {
                if predicate(&session) {
                    matching_session = Some(session);
                }
            }
            Ok(Some(AgentEvent::Error(_))) => saw_error = true,
            Ok(None) => panic!("Event channel closed before expected error and snapshot"),
            Err(_) => panic!("Timed out waiting for error and snapshot"),
        }
    }
}

#[tokio::test]
async fn plain_text_turn_completes() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);

    let provider = FakeProvider::finite(vec![
        ProviderEvent::TextDelta("hello".to_string()),
        ProviderEvent::TextDelta(" world".to_string()),
        ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        },
    ]);

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        provider,
        CallSettings::default(),
    ));

    cmd_tx
        .send(Command::Enqueue(UserMessage::new("test")))
        .unwrap();

    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session
            .log()
            .get(1)
            .is_some_and(|entry| entry.status() == EntryStatus::Finalized)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(session.log().len(), 2);
    assert_eq!(
        session.log()[1].content(),
        &EntryContent::Text("hello world".to_string())
    );
    assert_eq!(session.log()[1].status(), EntryStatus::Finalized);
}

#[tokio::test]
async fn cancel_mid_stream_keeps_partial() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);

    // Provider that yields one event then hangs forever
    struct HangingProvider {
        events: Vec<ProviderEvent>,
    }

    impl Provider for HangingProvider {
        #[allow(clippy::manual_async_fn)]
        fn stream(
            &self,
            _session_id: Uuid,
            _log: &[Entry],
            _settings: &CallSettings,
        ) -> impl std::future::Future<
            Output = Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>,
        > + Send {
            let events = self.events.clone();
            async move {
                Box::pin(stream::iter(events).chain(futures::stream::pending()))
                    as Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>
            }
        }
    }

    let provider = HangingProvider {
        events: vec![ProviderEvent::TextDelta("partial".to_string())],
    };

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        provider,
        CallSettings::default(),
    ));

    // Start a cycle
    cmd_tx
        .send(Command::Enqueue(UserMessage::new("test")))
        .unwrap();

    wait_for_snapshot(&mut event_rx, 500, |session| {
        session.log().get(1).is_some_and(|entry| {
            entry.status() == EntryStatus::Streaming
                && entry.content() == &EntryContent::Text("partial".to_string())
        })
    })
    .await;

    // Cancel mid-stream
    cmd_tx.send(Command::Cancel).unwrap();

    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session
            .log()
            .get(1)
            .is_some_and(|entry| entry.status() == EntryStatus::Interrupted)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(session.log().len(), 2);
    assert_eq!(session.log()[1].status(), EntryStatus::Interrupted);
    assert_eq!(
        session.log()[1].content(),
        &EntryContent::Text("partial".to_string())
    );
}

#[tokio::test]
async fn enqueued_messages_folded_at_boundary() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();

    let provider = FakeProvider::with_observations(
        vec![
            ProviderEvent::TextDelta("response".to_string()),
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ],
        observations.clone(),
    );

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        provider,
        CallSettings::default(),
    ));

    // Start first cycle
    cmd_tx
        .send(Command::Enqueue(UserMessage::new("first")))
        .unwrap();

    wait_for_snapshot(&mut event_rx, 500, Session::is_in_flight).await;

    // Queue second message while cycle is in flight
    cmd_tx
        .send(Command::Enqueue(UserMessage::new("second")))
        .unwrap();

    let session = wait_for_snapshot(&mut event_rx, 500, |session| session.log().len() == 4).await;

    drop(cmd_tx);
    let _ = handle.await;

    // user("first"), assistant("response"), user("second"), assistant("response")
    assert_eq!(session.log().len(), 4);

    let logs = observations.logs.lock().unwrap().clone();
    assert_eq!(logs.len(), 2);
    assert_eq!(logs[0].len(), 2);
    assert_eq!(logs[0][0].text(), Some("first"));
    assert_eq!(logs[0][1].status(), EntryStatus::Streaming);
    assert_eq!(logs[1].len(), 4);
    assert_eq!(logs[1][0].text(), Some("first"));
    assert_eq!(logs[1][1].text(), Some("response"));
    assert_eq!(logs[1][2].text(), Some("second"));
    assert_eq!(logs[1][3].status(), EntryStatus::Streaming);
}

#[tokio::test]
async fn error_mid_stream_sets_interrupted() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);

    let provider = FakeProvider::finite(vec![
        ProviderEvent::TextDelta("partial".to_string()),
        ProviderEvent::Error(ProviderError::Api {
            message: "model error".to_string(),
            status_code: Some(500),
            error_code: None,
        }),
    ]);

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        provider,
        CallSettings::default(),
    ));

    cmd_tx
        .send(Command::Enqueue(UserMessage::new("test")))
        .unwrap();

    let session = wait_for_error_and_snapshot(&mut event_rx, 500, |session| {
        session
            .log()
            .get(1)
            .is_some_and(|entry| entry.status() == EntryStatus::Interrupted)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(session.log().len(), 2);
    assert_eq!(session.log()[1].status(), EntryStatus::Interrupted);
    assert_eq!(
        session.log()[1].content(),
        &EntryContent::Text("partial".to_string())
    );
}

#[tokio::test]
async fn cancel_when_idle_is_no_op() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);

    let provider = FakeProvider::finite(vec![]);

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        provider,
        CallSettings::default(),
    ));

    // Send Cancel when nothing is in flight
    cmd_tx.send(Command::Cancel).unwrap();

    // Then enqueue a real message
    cmd_tx
        .send(Command::Enqueue(UserMessage::new("hello")))
        .unwrap();

    let session = wait_for_snapshot(&mut event_rx, 500, |session| !session.log().is_empty()).await;

    drop(cmd_tx);
    let _ = handle.await;

    assert!(!session.log().is_empty());
}

#[tokio::test]
async fn initial_settings_are_passed_to_provider() {
    struct RecordingProvider {
        seen_session_ids: Arc<Mutex<Vec<Uuid>>>,
        seen_settings: Arc<Mutex<Option<CallSettings>>>,
    }

    impl Provider for RecordingProvider {
        #[allow(clippy::manual_async_fn)]
        fn stream(
            &self,
            session_id: Uuid,
            _log: &[Entry],
            settings: &CallSettings,
        ) -> impl std::future::Future<
            Output = Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>,
        > + Send {
            self.seen_session_ids.lock().unwrap().push(session_id);
            *self.seen_settings.lock().unwrap() = Some(settings.clone());
            async move {
                Box::pin(stream::iter(vec![ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                }])) as Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>
            }
        }
    }

    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let seen_session_ids = Arc::new(Mutex::new(Vec::new()));
    let seen_settings = Arc::new(Mutex::new(None));

    let provider = RecordingProvider {
        seen_session_ids: seen_session_ids.clone(),
        seen_settings: seen_settings.clone(),
    };
    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        provider,
        CallSettings::with_model("gpt-test-model"),
    ));

    cmd_tx
        .send(Command::Enqueue(UserMessage::new("hello")))
        .unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| session.log().len() == 2).await;

    drop(cmd_tx);
    let _ = handle.await;

    let settings = seen_settings
        .lock()
        .unwrap()
        .clone()
        .expect("provider should receive call settings");
    assert_eq!(settings.model, "gpt-test-model");

    let session_ids = seen_session_ids.lock().unwrap().clone();
    assert_eq!(session_ids.len(), 1);
    assert_ne!(session_ids[0], Uuid::nil());
}

#[tokio::test]
async fn same_agent_session_id_is_reused_across_turns() {
    struct RecordingProvider {
        seen_session_ids: Arc<Mutex<Vec<Uuid>>>,
    }

    impl Provider for RecordingProvider {
        #[allow(clippy::manual_async_fn)]
        fn stream(
            &self,
            session_id: Uuid,
            _log: &[Entry],
            _settings: &CallSettings,
        ) -> impl std::future::Future<
            Output = Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>,
        > + Send {
            self.seen_session_ids.lock().unwrap().push(session_id);
            async move {
                Box::pin(stream::iter(vec![ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                }])) as Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>
            }
        }
    }

    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let seen_session_ids = Arc::new(Mutex::new(Vec::new()));

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        RecordingProvider {
            seen_session_ids: seen_session_ids.clone(),
        },
        CallSettings::default(),
    ));

    cmd_tx
        .send(Command::Enqueue(UserMessage::new("first")))
        .unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| session.log().len() == 2).await;

    cmd_tx
        .send(Command::Enqueue(UserMessage::new("second")))
        .unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| session.log().len() == 4).await;

    drop(cmd_tx);
    let _ = handle.await;

    let session_ids = seen_session_ids.lock().unwrap().clone();
    assert_eq!(session_ids.len(), 2);
    assert_eq!(session_ids[0], session_ids[1]);
}

#[tokio::test]
async fn new_session_resets_id_log_and_queue_while_preserving_settings() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        FakeProvider::finite(vec![ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        }]),
        CallSettings::with_model("gpt-before-clear"),
    ));

    cmd_tx
        .send(Command::Enqueue(UserMessage::new("hello")))
        .unwrap();

    let populated = wait_for_snapshot(&mut event_rx, 500, |session| session.log().len() == 2).await;
    let old_id = populated.id();
    let old_settings = populated.settings().clone();

    cmd_tx.send(Command::NewSession).unwrap();

    let cleared = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.log().is_empty() && session.queue().is_empty()
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_ne!(cleared.id(), old_id);
    assert_eq!(cleared.settings(), &old_settings);
    assert!(cleared.log().is_empty());
    assert!(cleared.queue().is_empty());
}

#[tokio::test]
async fn set_model_updates_session_settings_model() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        FakeProvider::finite(vec![]),
        CallSettings::with_model("gpt-before"),
    ));

    cmd_tx
        .send(Command::SetModel("gpt-after".to_string()))
        .unwrap();

    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.settings().model == "gpt-after"
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(session.settings().model, "gpt-after");
}

#[tokio::test]
async fn new_session_while_streaming_drops_interrupted_work_and_emits_empty_snapshot() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);

    struct HangingProvider;

    impl Provider for HangingProvider {
        #[allow(clippy::manual_async_fn)]
        fn stream(
            &self,
            _session_id: Uuid,
            _log: &[Entry],
            _settings: &CallSettings,
        ) -> impl std::future::Future<
            Output = Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>,
        > + Send {
            async move {
                Box::pin(
                    stream::iter(vec![ProviderEvent::TextDelta("partial".to_string())])
                        .chain(futures::stream::pending()),
                ) as Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>
            }
        }
    }

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        HangingProvider,
        CallSettings::with_model("gpt-streaming"),
    ));

    cmd_tx
        .send(Command::Enqueue(UserMessage::new("hello")))
        .unwrap();

    let streaming = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.log().get(1).is_some_and(|entry| {
            entry.status() == EntryStatus::Streaming
                && entry.content() == &EntryContent::Text("partial".to_string())
        })
    })
    .await;

    let old_id = streaming.id();
    let old_settings = streaming.settings().clone();

    cmd_tx.send(Command::NewSession).unwrap();

    let cleared = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.log().is_empty() && session.queue().is_empty()
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_ne!(cleared.id(), old_id);
    assert_eq!(cleared.settings(), &old_settings);
    assert!(cleared.log().is_empty());
}

#[tokio::test]
async fn new_session_can_interrupt_provider_startup_before_stream_exists() {
    struct BlockingStartupProvider;

    impl Provider for BlockingStartupProvider {
        #[allow(clippy::manual_async_fn)]
        fn stream(
            &self,
            _session_id: Uuid,
            _log: &[Entry],
            _settings: &CallSettings,
        ) -> impl std::future::Future<
            Output = Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>,
        > + Send {
            async move {
                futures::future::pending::<()>().await;
                Box::pin(stream::iter(vec![ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                }])) as Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>
            }
        }
    }

    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        BlockingStartupProvider,
        CallSettings::with_model("gpt-startup"),
    ));

    cmd_tx
        .send(Command::Enqueue(UserMessage::new("hello")))
        .unwrap();

    let in_flight = wait_for_snapshot(&mut event_rx, 500, Session::is_in_flight).await;
    let old_id = in_flight.id();

    cmd_tx.send(Command::NewSession).unwrap();

    let cleared = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.log().is_empty() && session.queue().is_empty()
    })
    .await;

    drop(cmd_tx);
    handle.abort();
    let _ = handle.await;

    assert_ne!(cleared.id(), old_id);
    assert!(cleared.log().is_empty());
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
            _log: &[Entry],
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

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        RecordingProvider {
            seen_settings: seen_settings.clone(),
            stream_count: stream_count.clone(),
        },
        CallSettings::with_model("gpt-before"),
    ));

    cmd_tx
        .send(Command::Enqueue(UserMessage::new("first")))
        .unwrap();

    let _ = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.log().get(1).is_some_and(|entry| {
            entry.status() == EntryStatus::Streaming
                && entry.content() == &EntryContent::Text("partial".to_string())
        })
    })
    .await;

    cmd_tx
        .send(Command::SetModel("gpt-after".to_string()))
        .unwrap();
    cmd_tx.send(Command::Cancel).unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| {
        session
            .log()
            .get(1)
            .is_some_and(|entry| entry.status() == EntryStatus::Interrupted)
    })
    .await;

    cmd_tx
        .send(Command::Enqueue(UserMessage::new("second")))
        .unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| session.log().len() == 4).await;

    drop(cmd_tx);
    let _ = handle.await;

    let seen = seen_settings.lock().unwrap().clone();
    assert_eq!(
        seen,
        vec!["gpt-before".to_string(), "gpt-after".to_string()]
    );
}
