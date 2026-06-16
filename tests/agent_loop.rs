use futures::StreamExt;
use futures::stream;
use miso::agent::loop_task::agent_task;
use miso::agent::projection::PromptTurn;
use miso::agent::protocol::{AgentEvent, Command};
use miso::agent::types::{CallSettings, Session, Turn, TurnStatus, UserMessage};
use miso::provider::trait_def::Provider;
use miso::provider::types::{ProviderError, ProviderEvent, StopReason};
use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use uuid::Uuid;

enum StreamScript {
    Finite(Vec<ProviderEvent>),
    Hanging(Vec<ProviderEvent>),
}

#[derive(Clone, Default)]
struct ProviderObservations {
    prompts: Arc<Mutex<Vec<Vec<PromptTurn>>>>,
    session_ids: Arc<Mutex<Vec<Uuid>>>,
    settings: Arc<Mutex<Vec<CallSettings>>>,
}

struct ScriptedProvider {
    scripts: Arc<Mutex<VecDeque<StreamScript>>>,
    observations: ProviderObservations,
}

impl ScriptedProvider {
    fn new(scripts: Vec<StreamScript>, observations: ProviderObservations) -> Self {
        Self {
            scripts: Arc::new(Mutex::new(scripts.into())),
            observations,
        }
    }
}

impl Provider for ScriptedProvider {
    #[allow(clippy::manual_async_fn)]
    fn stream(
        &self,
        session_id: Uuid,
        prompt: &[PromptTurn],
        settings: &CallSettings,
    ) -> impl std::future::Future<
        Output = Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>,
    > + Send {
        self.observations
            .prompts
            .lock()
            .unwrap()
            .push(prompt.to_vec());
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
        let script = self
            .scripts
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(StreamScript::Finite(vec![ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            }]));

        async move {
            match script {
                StreamScript::Finite(events) => Box::pin(stream::iter(events))
                    as Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>,
                StreamScript::Hanging(events) => {
                    Box::pin(stream::iter(events).chain(futures::stream::pending()))
                        as Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>
                }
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
            panic!("Timed out waiting for expected session snapshot");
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

fn user_turn_text(turn: &Turn) -> Option<String> {
    match turn {
        Turn::User(user) => Some(user.text()),
        Turn::Assistant(_) | Turn::Summary(_) => None,
    }
}

fn assistant_turn_text(turn: &Turn) -> Option<String> {
    match turn {
        Turn::Assistant(assistant) => Some(assistant.response_text()),
        Turn::User(_) | Turn::Summary(_) => None,
    }
}

fn assistant_turn_status(turn: &Turn) -> Option<TurnStatus> {
    match turn {
        Turn::Assistant(assistant) => Some(assistant.status()),
        Turn::User(_) | Turn::Summary(_) => None,
    }
}

#[tokio::test]
async fn plain_text_turn_completes_as_user_and_assistant_turns() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![
            ProviderEvent::TextDelta("hello".to_string()),
            ProviderEvent::TextDelta(" world".to_string()),
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ])],
        ProviderObservations::default(),
    );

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
        session.turns().len() == 2
            && session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(session.turns().len(), 2);
    assert_eq!(user_turn_text(&session.turns()[0]).as_deref(), Some("test"));
    assert_eq!(
        assistant_turn_text(&session.turns()[1]).as_deref(),
        Some("hello world")
    );
    assert_eq!(
        assistant_turn_status(&session.turns()[1]),
        Some(TurnStatus::Finalized)
    );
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

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        provider,
        CallSettings::default(),
    ));

    cmd_tx
        .send(Command::Enqueue(UserMessage::new("test")))
        .unwrap();

    wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Streaming)
            && session
                .turns()
                .get(1)
                .and_then(assistant_turn_text)
                .as_deref()
                == Some("partial")
    })
    .await;

    cmd_tx.send(Command::Cancel).unwrap();

    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Interrupted)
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
}

#[tokio::test]
async fn submitting_while_streaming_creates_pending_user_turns_immediately() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(
        vec![StreamScript::Hanging(vec![ProviderEvent::TextDelta(
            "partial".to_string(),
        )])],
        ProviderObservations::default(),
    );

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        provider,
        CallSettings::default(),
    ));

    cmd_tx
        .send(Command::Enqueue(UserMessage::new("first")))
        .unwrap();
    wait_for_snapshot(&mut event_rx, 500, Session::is_in_flight).await;

    cmd_tx
        .send(Command::Enqueue(UserMessage::new("second")))
        .unwrap();

    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().len() == 3 && session.pending_user_turn_ids().len() == 1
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
    let Turn::User(user) = &session.turns()[2] else {
        panic!("expected second turn to be a user turn");
    };
    assert_eq!(session.pending_user_turn_ids(), &[user.id()]);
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

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        provider,
        CallSettings::default(),
    ));

    cmd_tx
        .send(Command::Enqueue(UserMessage::new("first")))
        .unwrap();
    wait_for_snapshot(&mut event_rx, 500, Session::is_in_flight).await;

    cmd_tx
        .send(Command::Enqueue(UserMessage::new("second")))
        .unwrap();
    cmd_tx
        .send(Command::Enqueue(UserMessage::new("third")))
        .unwrap();
    wait_for_snapshot(&mut event_rx, 500, |session| {
        session.pending_user_turn_ids().len() == 2
    })
    .await;

    cmd_tx.send(Command::Cancel).unwrap();

    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().len() == 5
            && session.is_in_flight()
            && session.pending_user_turn_ids().is_empty()
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(session.turns().len(), 5);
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
            PromptTurn::User {
                content: "third".to_string(),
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
        session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Interrupted)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        assistant_turn_text(&session.turns()[1]).as_deref(),
        Some("partial")
    );
    assert!(session.pending_user_turn_ids().is_empty());
    assert_eq!(observations.prompts.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn cancel_when_idle_is_no_op() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(vec![], ProviderObservations::default());

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        provider,
        CallSettings::default(),
    ));

    cmd_tx.send(Command::Cancel).unwrap();
    cmd_tx
        .send(Command::Enqueue(UserMessage::new("hello")))
        .unwrap();

    let session =
        wait_for_snapshot(&mut event_rx, 500, |session| !session.turns().is_empty()).await;

    drop(cmd_tx);
    let _ = handle.await;

    assert!(!session.turns().is_empty());
}

#[tokio::test]
async fn initial_settings_are_passed_to_provider() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(vec![], observations.clone());

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        provider,
        CallSettings::with_model("gpt-test-model"),
    ));

    cmd_tx
        .send(Command::Enqueue(UserMessage::new("hello")))
        .unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| session.turns().len() == 2).await;

    drop(cmd_tx);
    let _ = handle.await;

    let settings = observations.settings.lock().unwrap().clone();
    assert_eq!(settings.len(), 1);
    assert_eq!(settings[0].model, "gpt-test-model");
}

#[tokio::test]
async fn same_agent_session_id_is_reused_across_turns() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![]), StreamScript::Finite(vec![])],
        observations.clone(),
    );

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        provider,
        CallSettings::default(),
    ));

    cmd_tx
        .send(Command::Enqueue(UserMessage::new("first")))
        .unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| session.turns().len() == 2).await;

    cmd_tx
        .send(Command::Enqueue(UserMessage::new("second")))
        .unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| session.turns().len() == 4).await;

    drop(cmd_tx);
    let _ = handle.await;

    let session_ids = observations.session_ids.lock().unwrap().clone();
    assert_eq!(session_ids.len(), 2);
    assert_eq!(session_ids[0], session_ids[1]);
    assert_ne!(session_ids[0], Uuid::nil());
}

#[tokio::test]
async fn new_session_resets_turns_and_pending_turns_while_preserving_settings() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        ScriptedProvider::new(
            vec![StreamScript::Finite(vec![ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            }])],
            ProviderObservations::default(),
        ),
        CallSettings::with_model("gpt-before-clear"),
    ));

    cmd_tx
        .send(Command::Enqueue(UserMessage::new("hello")))
        .unwrap();

    let populated =
        wait_for_snapshot(&mut event_rx, 500, |session| session.turns().len() == 2).await;
    let old_id = populated.id();
    let old_settings = populated.settings().clone();

    cmd_tx.send(Command::NewSession).unwrap();

    let cleared = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().is_empty() && session.pending_user_turn_ids().is_empty()
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_ne!(cleared.id(), old_id);
    assert_eq!(cleared.settings(), &old_settings);
    assert!(cleared.turns().is_empty());
    assert!(cleared.pending_user_turn_ids().is_empty());
}

#[tokio::test]
async fn set_model_updates_session_settings_model() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        ScriptedProvider::new(vec![], ProviderObservations::default()),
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

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        ScriptedProvider::new(
            vec![StreamScript::Hanging(vec![ProviderEvent::TextDelta(
                "partial".to_string(),
            )])],
            ProviderObservations::default(),
        ),
        CallSettings::with_model("gpt-streaming"),
    ));

    cmd_tx
        .send(Command::Enqueue(UserMessage::new("hello")))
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

    let old_id = streaming.id();
    let old_settings = streaming.settings().clone();

    cmd_tx.send(Command::NewSession).unwrap();

    let cleared = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().is_empty() && session.pending_user_turn_ids().is_empty()
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_ne!(cleared.id(), old_id);
    assert_eq!(cleared.settings(), &old_settings);
    assert!(cleared.turns().is_empty());
}

#[tokio::test]
async fn new_session_can_interrupt_provider_startup_before_stream_exists() {
    struct BlockingStartupProvider;

    impl Provider for BlockingStartupProvider {
        #[allow(clippy::manual_async_fn)]
        fn stream(
            &self,
            _session_id: Uuid,
            _prompt: &[PromptTurn],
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
        session.turns().is_empty() && session.pending_user_turn_ids().is_empty()
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_ne!(cleared.id(), old_id);
    assert!(cleared.turns().is_empty());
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
            _prompt: &[PromptTurn],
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
        session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Streaming)
            && session
                .turns()
                .get(1)
                .and_then(assistant_turn_text)
                .as_deref()
                == Some("partial")
    })
    .await;

    cmd_tx
        .send(Command::SetModel("gpt-after".to_string()))
        .unwrap();
    cmd_tx.send(Command::Cancel).unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Interrupted)
    })
    .await;

    cmd_tx
        .send(Command::Enqueue(UserMessage::new("second")))
        .unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| session.turns().len() == 4).await;

    drop(cmd_tx);
    let _ = handle.await;

    let seen = seen_settings.lock().unwrap().clone();
    assert_eq!(
        seen,
        vec!["gpt-before".to_string(), "gpt-after".to_string()]
    );
}
