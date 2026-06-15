use futures::StreamExt;
use futures::stream;
use miso::agent::loop_task::agent_task;
use miso::agent::projection::PromptTurn;
use miso::agent::protocol::{AgentEvent, Command};
use miso::agent::session_runtime::{SessionRuntime, StartupSessionMode};
use miso::agent::types::{CallSettings, Session, Turn, TurnStatus, UserMessage};
use miso::project::Project;
use miso::provider::trait_def::Provider;
use miso::provider::types::{ProviderError, ProviderEvent, StopReason};
use miso::session_store::{SessionRecord, SessionStore};
use chrono::{Duration, Utc};
use std::collections::VecDeque;
use std::path::Path;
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

fn project() -> Project {
    Project::from_cwd(Path::new("/tmp/projects/miso")).unwrap()
}

fn session_store(root: &Path) -> SessionStore {
    SessionStore::new(root.to_path_buf(), project())
}

fn stored_record(session: Session, updated_at: chrono::DateTime<Utc>) -> SessionRecord {
    SessionRecord {
        id: session.id(),
        branch: Some("main".to_string()),
        created_at: updated_at - Duration::seconds(5),
        updated_at,
        session,
    }
}

fn finalized_session(user_text: &str, assistant_text: &str) -> Session {
    let mut session = Session::default();
    session.enqueue(UserMessage::new(user_text));
    let _ = session.take_pending_user_turns_for_call();
    session.start_assistant_turn();
    session.append_response_text(assistant_text);
    session.finalize_assistant_turn();
    session
}

fn start_runtime(store: SessionStore, mode: StartupSessionMode) -> (SessionRuntime, Session) {
    SessionRuntime::start(store, mode).unwrap()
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

async fn next_snapshot(event_rx: &mut tokio::sync::mpsc::Receiver<AgentEvent>) -> Session {
    match tokio::time::timeout(tokio::time::Duration::from_millis(500), event_rx.recv()).await {
        Ok(Some(AgentEvent::SessionSnapshot(session))) => session,
        Ok(Some(AgentEvent::Error(err))) => panic!("unexpected agent error: {err}"),
        Ok(None) => panic!("Event channel closed before expected snapshot"),
        Err(_) => panic!("Timed out waiting for expected snapshot"),
    }
}

async fn wait_for_error(
    event_rx: &mut tokio::sync::mpsc::Receiver<AgentEvent>,
    timeout_ms: u64,
    predicate: impl Fn(&str) -> bool,
) {
    let deadline = tokio::time::Instant::now() + tokio::time::Duration::from_millis(timeout_ms);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            panic!("Timed out waiting for expected agent error");
        }
        match tokio::time::timeout(remaining, event_rx.recv()).await {
            Ok(Some(AgentEvent::Error(err))) => {
                if predicate(&err.to_string()) {
                    return;
                }
            }
            Ok(Some(AgentEvent::SessionSnapshot(_))) => {}
            Ok(None) => panic!("Event channel closed before expected error"),
            Err(_) => panic!("Timed out waiting for expected agent error"),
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

fn assistant_turn_ended_at(turn: &Turn) -> Option<Option<chrono::DateTime<Utc>>> {
    match turn {
        Turn::Assistant(assistant) => Some(assistant.ended_at()),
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

    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) = start_runtime(store, StartupSessionMode::New);

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        provider,
        CallSettings::default(),
        session,
        runtime,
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

    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) = start_runtime(store.clone(), StartupSessionMode::New);

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        provider,
        CallSettings::default(),
        session,
        runtime,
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
    let persisted = store.read(session.id()).unwrap();
    assert_eq!(persisted.session.turns().len(), 2);
    assert_eq!(
        assistant_turn_text(&persisted.session.turns()[1]).as_deref(),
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

    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) = start_runtime(store, StartupSessionMode::New);

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        provider,
        CallSettings::default(),
        session,
        runtime,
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
    assert_eq!(user_turn_text(&session.turns()[2]).as_deref(), Some("second"));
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

    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) = start_runtime(store, StartupSessionMode::New);

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        provider,
        CallSettings::default(),
        session,
        runtime,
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

    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) = start_runtime(store.clone(), StartupSessionMode::New);

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        provider,
        CallSettings::default(),
        session,
        runtime,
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
    let persisted = store.read(session.id()).unwrap();
    assert_eq!(
        assistant_turn_status(&persisted.session.turns()[1]),
        Some(TurnStatus::Interrupted)
    );
    assert_eq!(assistant_turn_ended_at(&persisted.session.turns()[1]).flatten().is_some(), true);
}

#[tokio::test]
async fn cancel_when_idle_is_no_op() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(vec![], ProviderObservations::default());

    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) = start_runtime(store, StartupSessionMode::New);

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        provider,
        CallSettings::default(),
        session,
        runtime,
    ));

    cmd_tx.send(Command::Cancel).unwrap();
    cmd_tx
        .send(Command::Enqueue(UserMessage::new("hello")))
        .unwrap();

    let session = wait_for_snapshot(&mut event_rx, 500, |session| !session.turns().is_empty()).await;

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

    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) = start_runtime(store, StartupSessionMode::New);

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        provider,
        CallSettings::with_model("gpt-test-model"),
        session,
        runtime,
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

    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) = start_runtime(store, StartupSessionMode::New);

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        provider,
        CallSettings::default(),
        session,
        runtime,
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
async fn resumed_startup_emits_initial_session_snapshot() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(vec![], ProviderObservations::default());
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let session = finalized_session("saved", "history");
    let record = stored_record(session.clone(), Utc::now());
    store.write(&record).unwrap();
    let (runtime, session) = start_runtime(store, StartupSessionMode::Resume(record.id));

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

    assert_eq!(snapshot, session);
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
        .send(Command::Enqueue(UserMessage::new("follow up")))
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
    session.enqueue(UserMessage::new("saved"));
    let record = stored_record(session, Utc::now());
    store.write(&record).unwrap();
    let (runtime, session) = start_runtime(store, StartupSessionMode::Resume(record.id));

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
    let provider = ScriptedProvider::new(vec![StreamScript::Hanging(vec![])], ProviderObservations::default());
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) = start_runtime(store.clone(), StartupSessionMode::New);

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        provider,
        CallSettings::default(),
        session,
        runtime,
    ));

    cmd_tx.send(Command::Enqueue(UserMessage::new("hello"))).unwrap();
    let session = wait_for_snapshot(&mut event_rx, 500, Session::is_in_flight).await;

    let persisted = store.read(session.id()).unwrap();

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(persisted.session.turns().len(), 1);
    assert_eq!(user_turn_text(&persisted.session.turns()[0]).as_deref(), Some("hello"));
}

#[tokio::test]
async fn streaming_deltas_do_not_write_on_every_token() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(
        vec![StreamScript::Hanging(vec![ProviderEvent::TextDelta("partial".to_string())])],
        ProviderObservations::default(),
    );
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) = start_runtime(store.clone(), StartupSessionMode::New);

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        provider,
        CallSettings::default(),
        session,
        runtime,
    ));

    cmd_tx.send(Command::Enqueue(UserMessage::new("hello"))).unwrap();
    let session = wait_for_snapshot(&mut event_rx, 500, Session::is_in_flight).await;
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
    let (runtime, session) = start_runtime(store.clone(), StartupSessionMode::New);

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        provider,
        CallSettings::default(),
        session,
        runtime,
    ));

    cmd_tx.send(Command::Enqueue(UserMessage::new("hello"))).unwrap();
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
        vec![StreamScript::Hanging(vec![ProviderEvent::TextDelta("partial".to_string())])],
        ProviderObservations::default(),
    );
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) = start_runtime(store.clone(), StartupSessionMode::New);

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        provider,
        CallSettings::default(),
        session,
        runtime,
    ));

    cmd_tx.send(Command::Enqueue(UserMessage::new("hello"))).unwrap();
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
async fn switching_sessions_loads_requested_record_and_emits_snapshot() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(vec![], ProviderObservations::default());
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let first = finalized_session("first", "one");
    let second = finalized_session("second", "two");
    store.write(&stored_record(first.clone(), Utc::now())).unwrap();
    store.write(&stored_record(second.clone(), Utc::now() + Duration::seconds(1))).unwrap();
    let (runtime, session) = start_runtime(store, StartupSessionMode::Resume(first.id()));

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        provider,
        CallSettings::default(),
        session,
        runtime,
    ));

    let _ = next_snapshot(&mut event_rx).await;
    cmd_tx.send(Command::SwitchSession(second.id())).unwrap();

    let session = wait_for_snapshot(&mut event_rx, 500, |session| session.id() == second.id()).await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(session.id(), second.id());
}

#[tokio::test]
async fn switching_sessions_while_streaming_persists_partial_output_before_loading_next() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(
        vec![StreamScript::Hanging(vec![ProviderEvent::TextDelta("partial".to_string())])],
        ProviderObservations::default(),
    );
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let next_session = finalized_session("next", "history");
    store.write(&stored_record(next_session.clone(), Utc::now())).unwrap();
    let (runtime, session) = start_runtime(store.clone(), StartupSessionMode::New);

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        provider,
        CallSettings::default(),
        session,
        runtime,
    ));

    cmd_tx.send(Command::Enqueue(UserMessage::new("current"))).unwrap();
    let current = wait_for_snapshot(&mut event_rx, 500, |session| {
        session
            .turns()
            .get(1)
            .and_then(assistant_turn_text)
            .as_deref()
            == Some("partial")
    })
    .await;
    cmd_tx
        .send(Command::SwitchSession(next_session.id()))
        .unwrap();

    let session = wait_for_snapshot(&mut event_rx, 500, |session| session.id() == next_session.id()).await;

    let persisted = store.read(current.id()).unwrap();

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(session.id(), next_session.id());
    assert_eq!(
        assistant_turn_status(&persisted.session.turns()[1]),
        Some(TurnStatus::Interrupted)
    );
    assert_eq!(assistant_turn_ended_at(&persisted.session.turns()[1]).flatten().is_some(), true);
}

#[tokio::test]
async fn switching_to_missing_session_surfaces_error_and_keeps_current_session() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(vec![], ProviderObservations::default());
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let current = finalized_session("current", "history");
    store.write(&stored_record(current.clone(), Utc::now())).unwrap();
    let (runtime, session) = start_runtime(store, StartupSessionMode::Resume(current.id()));

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        provider,
        CallSettings::default(),
        session,
        runtime,
    ));

    let _ = next_snapshot(&mut event_rx).await;
    cmd_tx.send(Command::SwitchSession(Uuid::new_v4())).unwrap();

    wait_for_error(&mut event_rx, 500, |message| message.contains("not found")).await;

    drop(cmd_tx);
    let _ = handle.await;
}
