use async_stream::stream as async_stream;
use chrono::{Duration, Utc};
use futures::StreamExt;
use futures::stream;
use miso::agent::loop_task::{agent_task_with_modes, agent_task_with_modes_and_shell};
use miso::agent::projection::{PromptProjection, PromptTurn};
use miso::agent::protocol::{AgentError, AgentEvent, ApprovalBatch, Command};
use miso::agent::session_runtime::{SessionRuntime, StartupSessionMode};
use miso::agent::shell::ShellOutputChunk;
use miso::agent::types::{
    CallSettings, ItemId, Session, ToolItemStatus, Turn, TurnStatus, UserMessage, UserTurnStatus,
};
use miso::config::ToolLimits;
use miso::instructions::{InstructionFile, InstructionScope, InstructionSet};
use miso::project::Project;
use miso::prompt::{PromptMode, PromptModeRegistry};
use miso::provider::trait_def::Provider;
use miso::provider::types::{ProviderError, ProviderEvent, ProviderReasoningItem, StopReason};
use miso::session_store::{SessionRecord, SessionStore};
use std::collections::VecDeque;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::{fs, path::PathBuf};
use tokio::sync::Notify;
use uuid::Uuid;

enum StreamScript {
    Finite(Vec<ProviderEvent>),
    Hanging(Vec<ProviderEvent>),
    BlockedStartup,
    Gated(Vec<ProviderEvent>, Arc<Notify>, ProviderEvent),
}

#[tokio::test]
async fn default_todo_tool_executes_without_approval_in_every_mode() {
    for mode in ["code", "plan", "custom"] {
        let dir = tempfile::tempdir().unwrap();
        let store = session_store(dir.path());
        let (runtime, session) = start_runtime(store.clone(), StartupSessionMode::New);
        let observations = ProviderObservations::default();
        let arguments =
            serde_json::json!({"todos": [{"content": "Inspect", "status": "in_progress"}]})
                .to_string();
        let provider = ScriptedProvider::new(
            vec![
                StreamScript::Finite(vec![
                    ProviderEvent::ToolCallStarted {
                        item_id: "todo_1".into(),
                        call_id: "call_1".into(),
                        name: "todo".into(),
                    },
                    ProviderEvent::ToolCallArgumentsDone {
                        item_id: "todo_1".into(),
                        arguments: arguments.clone(),
                    },
                    ProviderEvent::Done {
                        stop_reason: StopReason::EndTurn,
                    },
                ]),
                StreamScript::Finite(vec![ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                }]),
            ],
            observations.clone(),
        );
        let (commands, command_rx) = tokio::sync::mpsc::unbounded_channel();
        let (event_tx, mut events) = tokio::sync::mpsc::channel(64);
        let task = tokio::spawn(agent_task_with_modes_and_shell(
            command_rx,
            event_tx,
            provider,
            CallSettings::default(),
            session,
            runtime,
            PromptModeRegistry::with_configured(vec![
                PromptMode::new("custom", "Custom", "custom").unwrap(),
            ]),
            mode.into(),
            InstructionSet::default(),
            dir.path().to_path_buf(),
            PathBuf::from("/bin/sh"),
            ToolLimits::default(),
        ));
        commands
            .send(Command::Enqueue {
                submission_id: Uuid::new_v4(),
                message: UserMessage::new("Track progress"),
            })
            .unwrap();
        let settled = wait_for_snapshot(&mut events, 2000, |session| {
            session
                .turns()
                .iter()
                .flat_map(provider_tool_items)
                .any(|tool| {
                    tool.name() == "todo"
                        && matches!(
                            tool.status(),
                            ToolItemStatus::Completed | ToolItemStatus::Failed
                        )
                })
        })
        .await;
        let tool = settled
            .turns()
            .iter()
            .flat_map(provider_tool_items)
            .find(|tool| tool.name() == "todo")
            .unwrap();
        assert_eq!(tool.status(), ToolItemStatus::Completed, "{mode}: {tool:?}");
        assert_eq!(
            serde_json::json!(settled.todos()),
            serde_json::from_str::<serde_json::Value>(&arguments).unwrap()["todos"]
        );
        assert_eq!(
            store.read(settled.id()).unwrap().session.todos(),
            settled.todos()
        );
        assert!(
            observations.tool_names.lock().unwrap()[0]
                .iter()
                .any(|name| name == "todo")
        );
        wait_for_snapshot(&mut events, 2000, |session| {
            !session.has_active_assistant_turn()
        })
        .await;
        {
            let contexts = observations.runtime_contexts.lock().unwrap();
            assert!(contexts[0].todos.is_empty());
            assert_eq!(contexts[1].todos, settled.todos());
        }
        commands.send(Command::Shutdown).unwrap();
        while events.recv().await.is_some() {}
        task.await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn todo_provider_context_tracks_replacement_invalid_input_and_clearing() {
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let accepted = serde_json::json!({"todos": [{"content": "Work", "status": "in_progress"}]});
    let mut scripts = Vec::new();
    for (index, arguments) in [
        accepted.clone(),
        serde_json::json!({"todos": [{"content": " ", "status": "done"}]}),
        serde_json::json!({"todos": []}),
    ]
    .into_iter()
    .enumerate()
    {
        scripts.push(StreamScript::Finite(vec![
            ProviderEvent::ToolCallStarted {
                item_id: format!("todo_{index}"),
                call_id: format!("call_{index}"),
                name: "todo".into(),
            },
            ProviderEvent::ToolCallArgumentsDone {
                item_id: format!("todo_{index}"),
                arguments: arguments.to_string(),
            },
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ]));
    }
    scripts.push(StreamScript::Finite(vec![ProviderEvent::Done {
        stop_reason: StopReason::EndTurn,
    }]));
    let mut agent =
        ShellTestAgent::start(&store, workspace.path(), StartupSessionMode::New, scripts);
    agent
        .commands
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("Track work"),
        })
        .unwrap();
    let final_session = wait_for_snapshot(&mut agent.events, 2000, |session| {
        !session.has_active_assistant_turn()
            && session.turns().iter().flat_map(provider_tool_items).count() == 3
    })
    .await;
    {
        let contexts = agent.observations.runtime_contexts.lock().unwrap();
        assert_eq!(contexts.len(), 4);
        assert!(contexts[0].todos.is_empty());
        assert_eq!(serde_json::json!(contexts[1].todos), accepted["todos"]);
        assert_eq!(contexts[1], contexts[2]);
        assert!(contexts[3].todos.is_empty());
    }
    assert!(final_session.todos().is_empty());
    assert!(
        store
            .read(final_session.id())
            .unwrap()
            .session
            .todos()
            .is_empty()
    );
    assert_eq!(
        final_session.turns().len(),
        2,
        "runtime context must not create Turns"
    );
    let tools: Vec<_> = final_session
        .turns()
        .iter()
        .flat_map(provider_tool_items)
        .collect();
    assert_eq!(
        tools[1].result().unwrap().code.as_deref(),
        Some("invalid_arguments")
    );
    assert_eq!(
        tools[0]
            .result()
            .unwrap()
            .output
            .as_ref()
            .unwrap()
            .data
            .as_deref(),
        Some(&accepted)
    );
    agent.shutdown().await;
}

#[derive(Clone, Default)]
struct ProviderObservations {
    prompts: Arc<Mutex<Vec<Vec<PromptTurn>>>>,
    tool_names: Arc<Mutex<Vec<Vec<String>>>>,
    runtime_contexts: Arc<Mutex<Vec<miso::agent::projection::RuntimeContext>>>,
    system_contexts: Arc<Mutex<Vec<String>>>,
    session_ids: Arc<Mutex<Vec<Uuid>>>,
    settings: Arc<Mutex<Vec<CallSettings>>>,
}

struct ScriptedProvider {
    scripts: Arc<Mutex<VecDeque<StreamScript>>>,
    observations: ProviderObservations,
}

struct BlockingStartupProvider;

struct ImmediatePendingStreamProvider {
    observations: ProviderObservations,
    stream_ready: Arc<Notify>,
}

struct DelayedDoneProvider {
    observations: ProviderObservations,
    release_done: Arc<Notify>,
    calls: Arc<Mutex<usize>>,
}

struct GatedEventProvider {
    before_release: ProviderEvent,
    after_release: ProviderEvent,
    release: Arc<Notify>,
}

impl ScriptedProvider {
    fn new(scripts: Vec<StreamScript>, observations: ProviderObservations) -> Self {
        Self {
            scripts: Arc::new(Mutex::new(scripts.into())),
            observations,
        }
    }
}

impl Provider for BlockingStartupProvider {
    #[allow(clippy::manual_async_fn)]
    fn stream(
        &self,
        _session_id: Uuid,
        _projection: &PromptProjection,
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

impl Provider for ImmediatePendingStreamProvider {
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
            .tool_names
            .lock()
            .unwrap()
            .push(projection.tool_names());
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
        let stream_ready = self.stream_ready.clone();

        async move {
            stream_ready.notify_one();
            Box::pin(futures::stream::pending())
                as Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>
        }
    }
}

impl Provider for DelayedDoneProvider {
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
            .tool_names
            .lock()
            .unwrap()
            .push(projection.tool_names());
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
            let call = *calls;
            *calls += 1;
            call
        };
        let release_done = self.release_done.clone();

        async move {
            if call == 0 {
                Box::pin(async_stream! {
                    yield ProviderEvent::ToolCallStarted {
                        item_id: "fc_1".to_string(),
                        call_id: "call_1".to_string(),
                        name: "read".to_string(),
                    };
                    yield ProviderEvent::ToolCallArgumentsDone {
                        item_id: "fc_1".to_string(),
                        arguments: r#"{"path":"src/lib.rs"}"#.to_string(),
                    };
                    release_done.notified().await;
                    yield ProviderEvent::Done {
                        stop_reason: StopReason::EndTurn,
                    };
                }) as Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>
            } else {
                Box::pin(stream::iter(vec![ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                }])) as Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>
            }
        }
    }
}

impl Provider for GatedEventProvider {
    #[allow(clippy::manual_async_fn)]
    fn stream(
        &self,
        _session_id: Uuid,
        _projection: &PromptProjection,
        _settings: &CallSettings,
    ) -> impl std::future::Future<
        Output = Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>,
    > + Send {
        let before_release = self.before_release.clone();
        let after_release = self.after_release.clone();
        let release = self.release.clone();

        async move {
            Box::pin(async_stream! {
                yield before_release;
                release.notified().await;
                yield after_release;
                futures::future::pending::<()>().await;
            }) as Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>
        }
    }
}

impl Provider for ScriptedProvider {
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
            .runtime_contexts
            .lock()
            .unwrap()
            .push(projection.runtime_context().clone());
        self.observations
            .prompts
            .lock()
            .unwrap()
            .push(projection.turns().to_vec());
        self.observations
            .tool_names
            .lock()
            .unwrap()
            .push(projection.tool_names());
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
                StreamScript::BlockedStartup => futures::future::pending().await,
                StreamScript::Gated(events, release, last) => Box::pin(async_stream! {
                    for event in events { yield event; }
                    release.notified().await;
                    yield last;
                })
                    as Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>,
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

async fn agent_task<P: Provider + Send + 'static>(
    command_rx: tokio::sync::mpsc::UnboundedReceiver<Command>,
    event_tx: tokio::sync::mpsc::Sender<AgentEvent>,
    provider: P,
    initial_settings: CallSettings,
    initial_session: Session,
    session_runtime: SessionRuntime,
) -> Result<(), AgentError> {
    agent_task_with_modes(
        command_rx,
        event_tx,
        provider,
        initial_settings,
        initial_session,
        session_runtime,
        PromptModeRegistry::built_in(),
        "code".to_string(),
        InstructionSet::default(),
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        ToolLimits::default(),
    )
    .await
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
    let turn_id = session.create_pending_user_turn(UserMessage::new(user_text));
    let _ = session.mark_user_turn_ready(turn_id);
    let turn_ids = session.select_ready_user_turns();
    let _ = session.mark_submitting_user_turns_done(&turn_ids);
    session.start_assistant_turn();
    session.append_response_text(assistant_text);
    session.finalize_assistant_turn().unwrap();
    session
}

fn materializing_session(items: &[&str]) -> (Session, Uuid) {
    let mut session = Session::default();
    let turn_id = session.create_pending_user_turn(UserMessage::new(items[0]));
    for item in &items[1..] {
        session
            .append_to_user_turn(turn_id, UserMessage::new(*item))
            .unwrap();
    }
    session.start_user_turn_materialization(turn_id).unwrap();
    (session, turn_id)
}

fn paused_tool_session(
    user_text: &str,
    assistant_text: &str,
    tool_status: ToolItemStatus,
) -> (Session, ItemId) {
    let mut session = Session::default();
    let turn_id = session.create_pending_user_turn(UserMessage::new(user_text));
    let _ = session.mark_user_turn_ready(turn_id);
    let turn_ids = session.select_ready_user_turns();
    let _ = session.mark_submitting_user_turns_done(&turn_ids);
    session.start_assistant_turn();
    session.append_response_text(assistant_text);
    let tool_item_id = session
        .append_tool_call("approval", "Need approval?", tool_status)
        .expect("streaming assistant turn should accept tool items");
    let _ = session.await_tool_response();
    (session, tool_item_id)
}

fn start_runtime(store: SessionStore, mode: StartupSessionMode) -> (SessionRuntime, Session) {
    SessionRuntime::start(store, mode).unwrap()
}

fn start_runtime_with_settings(
    store: SessionStore,
    mode: StartupSessionMode,
    settings: CallSettings,
) -> (SessionRuntime, Session) {
    let (runtime, mut session) = start_runtime(store, mode);
    session.replace_settings(settings);
    (runtime, session)
}

fn mode_registry() -> PromptModeRegistry {
    PromptModeRegistry::with_configured(vec![
        PromptMode::new("code", "Code", "code system").unwrap(),
        PromptMode::new("plan", "Plan", "plan system").unwrap(),
    ])
}

async fn wait_for_snapshot(
    event_rx: &mut tokio::sync::mpsc::Receiver<AgentEvent>,
    timeout_ms: u64,
    predicate: impl Fn(&Session) -> bool,
) -> Session {
    let deadline =
        tokio::time::Instant::now() + tokio::time::Duration::from_millis(timeout_ms.max(5_000));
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
            Ok(Some(
                AgentEvent::ApprovalBatch(_)
                | AgentEvent::ToolProgress { .. }
                | AgentEvent::Question(_),
            )) => {}
            Ok(Some(AgentEvent::ModeChanged(_))) => {}
            Ok(Some(
                AgentEvent::SubmissionAccepted { .. }
                | AgentEvent::UserTurnsRestored { .. }
                | AgentEvent::SubmissionFailed { .. },
            )) => {}
            Ok(Some(AgentEvent::Error(err))) => panic!("unexpected agent error: {err}"),
            Ok(Some(AgentEvent::SessionEvent { .. })) => {
                panic!("unexpected scoped event from legacy runner")
            }
            Ok(None) => panic!("Event channel closed before expected snapshot"),
            Err(_) => panic!("Timed out waiting for expected snapshot"),
        }
    }
}

// Keep these tests at the Agent boundary while using the real store and shell runtime.
struct ShellTestAgent {
    commands: tokio::sync::mpsc::UnboundedSender<Command>,
    events: tokio::sync::mpsc::Receiver<AgentEvent>,
    task: tokio::task::JoinHandle<Result<(), AgentError>>,
    observations: ProviderObservations,
}

impl ShellTestAgent {
    fn start(
        store: &SessionStore,
        workspace: &Path,
        mode: StartupSessionMode,
        scripts: Vec<StreamScript>,
    ) -> Self {
        Self::start_with_limits(store, workspace, mode, scripts, ToolLimits::default())
    }

    fn start_with_limits(
        store: &SessionStore,
        workspace: &Path,
        mode: StartupSessionMode,
        scripts: Vec<StreamScript>,
        limits: ToolLimits,
    ) -> Self {
        Self::start_with_skills(store, workspace, mode, scripts, limits, Arc::default())
    }

    fn start_with_skills(
        store: &SessionStore,
        workspace: &Path,
        mode: StartupSessionMode,
        scripts: Vec<StreamScript>,
        limits: ToolLimits,
        skills: Arc<miso::skills::SkillCatalog>,
    ) -> Self {
        let (commands, command_rx) = tokio::sync::mpsc::unbounded_channel();
        let (event_tx, events) = tokio::sync::mpsc::channel(64);
        let observations = ProviderObservations::default();
        let (runtime, session) = start_runtime(store.clone(), mode);
        let task = tokio::spawn(miso::agent::loop_task::agent_task_with_skills(
            command_rx,
            event_tx,
            ScriptedProvider::new(scripts, observations.clone()),
            CallSettings::default(),
            session,
            runtime,
            PromptModeRegistry::built_in(),
            "code".to_string(),
            InstructionSet::default(),
            workspace.to_path_buf(),
            PathBuf::from("/bin/sh"),
            limits,
            skills,
        ));
        Self {
            commands,
            events,
            task,
            observations,
        }
    }

    async fn assert_no_execution(&mut self, marker: &Path) {
        // Observe an idle interval, rather than checking a file before a spawned task can run.
        let idle = tokio::time::timeout(std::time::Duration::from_millis(100), async {
            loop {
                match self.events.recv().await {
                    Some(AgentEvent::SessionSnapshot(session)) => {
                        for turn in session.turns() {
                            assert!(
                                provider_tool_items(turn).iter().all(|tool| {
                                    !matches!(
                                        tool.status(),
                                        ToolItemStatus::Running | ToolItemStatus::Completed
                                    )
                                }),
                                "an unauthorized call started"
                            );
                        }
                    }
                    Some(AgentEvent::Error(error)) => panic!("unexpected agent error: {error}"),
                    Some(_) => {}
                    None => panic!("agent stopped before the negative execution check"),
                }
            }
        })
        .await;
        assert!(idle.is_err());
        assert!(
            !marker.exists(),
            "an unauthorized command produced a side effect"
        );
    }

    async fn shutdown(self) {
        self.commands.send(Command::Shutdown).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), self.task)
            .await
            .expect("agent did not shut down")
            .unwrap()
            .unwrap();
    }
}

fn shell_calls(calls: &[(&str, &str)]) -> StreamScript {
    let mut events = Vec::new();
    for (id, command) in calls {
        events.push(ProviderEvent::ToolCallStarted {
            item_id: (*id).to_string(),
            call_id: format!("call_{id}"),
            name: "shell".to_string(),
        });
        events.push(ProviderEvent::ToolCallArgumentsDone {
            item_id: (*id).to_string(),
            arguments: serde_json::json!({"command": command, "timeout_ms": 5000}).to_string(),
        });
    }
    events.push(ProviderEvent::Done {
        stop_reason: StopReason::EndTurn,
    });
    StreamScript::Finite(events)
}

async fn wait_for_shell_output(
    event_rx: &mut tokio::sync::mpsc::Receiver<AgentEvent>,
    tool_item_id: ItemId,
) -> Vec<ShellOutputChunk> {
    let deadline = tokio::time::Instant::now() + tokio::time::Duration::from_secs(2);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            panic!("Timed out waiting for shell output");
        }
        match tokio::time::timeout(remaining, event_rx.recv()).await {
            Ok(Some(AgentEvent::ToolProgress {
                tool_item_id: output_item_id,
                progress,
            })) if output_item_id == tool_item_id => {
                if let Some(chunks) = progress.data.as_ref().and_then(|data| data.get("chunks")) {
                    return serde_json::from_value(chunks.clone()).unwrap();
                }
            }
            Ok(Some(AgentEvent::SessionSnapshot(_)))
            | Ok(Some(AgentEvent::ApprovalBatch(_)))
            | Ok(Some(
                AgentEvent::ModeChanged(_)
                | AgentEvent::Question(_)
                | AgentEvent::ToolProgress { .. },
            )) => {}
            Ok(Some(
                AgentEvent::SubmissionAccepted { .. }
                | AgentEvent::UserTurnsRestored { .. }
                | AgentEvent::SubmissionFailed { .. },
            )) => {}
            Ok(Some(AgentEvent::Error(err))) => panic!("unexpected agent error: {err}"),
            Ok(Some(AgentEvent::SessionEvent { .. })) => {
                panic!("unexpected scoped event from legacy runner")
            }
            Ok(None) => panic!("Event channel closed before expected shell output"),
            Err(_) => panic!("Timed out waiting for shell output"),
        }
    }
}

async fn wait_for_approval_batch(
    event_rx: &mut tokio::sync::mpsc::Receiver<AgentEvent>,
) -> ApprovalBatch {
    loop {
        match tokio::time::timeout(tokio::time::Duration::from_secs(2), event_rx.recv()).await {
            Ok(Some(AgentEvent::ApprovalBatch(Some(batch)))) => return batch,
            Ok(Some(AgentEvent::SessionSnapshot(_)))
            | Ok(Some(AgentEvent::ApprovalBatch(None)))
            | Ok(Some(
                AgentEvent::ModeChanged(_)
                | AgentEvent::Question(_)
                | AgentEvent::ToolProgress { .. },
            )) => {}
            Ok(Some(
                AgentEvent::SubmissionAccepted { .. }
                | AgentEvent::UserTurnsRestored { .. }
                | AgentEvent::SubmissionFailed { .. },
            )) => {}
            Ok(Some(AgentEvent::Error(err))) => panic!("unexpected agent error: {err}"),
            Ok(Some(AgentEvent::SessionEvent { .. })) => {
                panic!("unexpected scoped event from legacy runner")
            }
            Ok(None) => panic!("event channel closed before approval batch"),
            Err(_) => panic!("timed out waiting for approval batch"),
        }
    }
}

async fn next_snapshot(event_rx: &mut tokio::sync::mpsc::Receiver<AgentEvent>) -> Session {
    loop {
        match tokio::time::timeout(tokio::time::Duration::from_secs(2), event_rx.recv()).await {
            Ok(Some(AgentEvent::SessionSnapshot(session))) => return session,
            Ok(Some(
                AgentEvent::ApprovalBatch(_)
                | AgentEvent::ToolProgress { .. }
                | AgentEvent::Question(_),
            )) => {}
            Ok(Some(AgentEvent::ModeChanged(mode_id))) => {
                panic!("unexpected mode change before snapshot: {mode_id}")
            }
            Ok(Some(
                AgentEvent::SubmissionAccepted { .. }
                | AgentEvent::UserTurnsRestored { .. }
                | AgentEvent::SubmissionFailed { .. },
            )) => {}
            Ok(Some(AgentEvent::Error(err))) => panic!("unexpected agent error: {err}"),
            Ok(Some(AgentEvent::SessionEvent { .. })) => {
                panic!("unexpected scoped event from legacy runner")
            }
            Ok(None) => panic!("Event channel closed before expected snapshot"),
            Err(_) => panic!("Timed out waiting for expected snapshot"),
        }
    }
}

async fn wait_for_error(
    event_rx: &mut tokio::sync::mpsc::Receiver<AgentEvent>,
    timeout_ms: u64,
    predicate: impl Fn(&str) -> bool,
) {
    let deadline =
        tokio::time::Instant::now() + tokio::time::Duration::from_millis(timeout_ms.max(5_000));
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
            Ok(Some(
                AgentEvent::ApprovalBatch(_)
                | AgentEvent::ToolProgress { .. }
                | AgentEvent::Question(_),
            )) => {}
            Ok(Some(AgentEvent::ModeChanged(_))) => {}
            Ok(Some(
                AgentEvent::SubmissionAccepted { .. }
                | AgentEvent::UserTurnsRestored { .. }
                | AgentEvent::SubmissionFailed { .. },
            )) => {}
            Ok(Some(AgentEvent::SessionEvent { .. })) => {
                panic!("unexpected scoped event from legacy runner")
            }
            Ok(None) => panic!("Event channel closed before expected error"),
            Err(_) => panic!("Timed out waiting for expected agent error"),
        }
    }
}

async fn wait_for_mode_changed(
    event_rx: &mut tokio::sync::mpsc::Receiver<AgentEvent>,
    timeout_ms: u64,
) -> String {
    let deadline =
        tokio::time::Instant::now() + tokio::time::Duration::from_millis(timeout_ms.max(5_000));
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            panic!("Timed out waiting for mode change");
        }
        match tokio::time::timeout(remaining, event_rx.recv()).await {
            Ok(Some(AgentEvent::ModeChanged(mode_id))) => return mode_id,
            Ok(Some(AgentEvent::SessionSnapshot(_))) => {}
            Ok(Some(
                AgentEvent::SubmissionAccepted { .. }
                | AgentEvent::UserTurnsRestored { .. }
                | AgentEvent::SubmissionFailed { .. },
            )) => {}
            Ok(Some(
                AgentEvent::ApprovalBatch(_)
                | AgentEvent::ToolProgress { .. }
                | AgentEvent::Question(_),
            )) => {}
            Ok(Some(AgentEvent::Error(err))) => panic!("unexpected agent error: {err}"),
            Ok(Some(AgentEvent::SessionEvent { .. })) => {
                panic!("unexpected scoped event from legacy runner")
            }
            Ok(None) => panic!("Event channel closed before expected mode change"),
            Err(_) => panic!("Timed out waiting for mode change"),
        }
    }
}

async fn wait_for_submission_accepted(
    event_rx: &mut tokio::sync::mpsc::Receiver<AgentEvent>,
    expected: Uuid,
) {
    loop {
        match tokio::time::timeout(tokio::time::Duration::from_secs(2), event_rx.recv()).await {
            Ok(Some(AgentEvent::SubmissionAccepted { submission_id }))
                if submission_id == expected =>
            {
                return;
            }
            Ok(Some(AgentEvent::SubmissionAccepted { .. } | AgentEvent::SessionSnapshot(_))) => {}
            Ok(Some(
                AgentEvent::ModeChanged(_)
                | AgentEvent::Question(_)
                | AgentEvent::ToolProgress { .. },
            )) => {}
            Ok(Some(
                AgentEvent::UserTurnsRestored { .. } | AgentEvent::SubmissionFailed { .. },
            )) => {
                panic!("unexpected User Turn event before submission acceptance")
            }
            Ok(Some(AgentEvent::Error(err))) => panic!("unexpected agent error: {err}"),
            Ok(Some(AgentEvent::SessionEvent { .. })) => {
                panic!("unexpected scoped event from legacy runner")
            }
            Ok(None) => panic!("event channel closed before submission acceptance"),
            Ok(Some(AgentEvent::ApprovalBatch(_))) => {}
            Err(_) => panic!("timed out waiting for submission acceptance"),
        }
    }
}

async fn wait_for_error_and_snapshot(
    event_rx: &mut tokio::sync::mpsc::Receiver<AgentEvent>,
    timeout_ms: u64,
    predicate: impl Fn(&Session) -> bool,
) -> Session {
    let deadline =
        tokio::time::Instant::now() + tokio::time::Duration::from_millis(timeout_ms.max(5_000));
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
            Ok(Some(
                AgentEvent::ApprovalBatch(_)
                | AgentEvent::ToolProgress { .. }
                | AgentEvent::Question(_),
            )) => {}
            Ok(Some(AgentEvent::ModeChanged(_))) => {}
            Ok(Some(
                AgentEvent::SubmissionAccepted { .. }
                | AgentEvent::UserTurnsRestored { .. }
                | AgentEvent::SubmissionFailed { .. },
            )) => {}
            Ok(Some(AgentEvent::Error(_))) => saw_error = true,
            Ok(Some(AgentEvent::SessionEvent { .. })) => {
                panic!("unexpected scoped event from legacy runner")
            }
            Ok(None) => panic!("Event channel closed before expected error and snapshot"),
            Err(_) => panic!("Timed out waiting for error and snapshot"),
        }
    }
}

async fn wait_for_prompt_count(observations: &ProviderObservations, expected: usize) {
    let deadline = tokio::time::Instant::now() + tokio::time::Duration::from_secs(2);
    loop {
        if observations.prompts.lock().unwrap().len() >= expected {
            return;
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            panic!("Timed out waiting for expected provider prompt count");
        }
        tokio::time::sleep(tokio::time::Duration::from_millis(10)).await;
    }
}

fn user_turn_text(turn: &Turn) -> Option<String> {
    match turn {
        Turn::User(user) => Some(user.text()),
        Turn::Assistant(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => None,
    }
}

fn assistant_turn_text(turn: &Turn) -> Option<String> {
    match turn {
        Turn::Assistant(assistant) => Some(assistant.response_text()),
        Turn::User(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => None,
    }
}

fn assistant_reasoning_text(turn: &Turn) -> Option<String> {
    match turn {
        Turn::Assistant(assistant) => Some(
            assistant
                .items()
                .iter()
                .filter_map(|item| match item {
                    miso::agent::types::Item::Reasoning(reasoning) => Some(reasoning.text()),
                    miso::agent::types::Item::Response(_) | miso::agent::types::Item::Tool(_) => {
                        None
                    }
                })
                .collect(),
        ),
        Turn::User(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => None,
    }
}

fn assistant_reasoning_encrypted_content(turn: &Turn) -> Option<&str> {
    match turn {
        Turn::Assistant(assistant) => assistant.items().iter().find_map(|item| match item {
            miso::agent::types::Item::Reasoning(reasoning) => reasoning.encrypted_content(),
            miso::agent::types::Item::Response(_) | miso::agent::types::Item::Tool(_) => None,
        }),
        Turn::User(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => None,
    }
}

fn assistant_turn_status(turn: &Turn) -> Option<TurnStatus> {
    match turn {
        Turn::Assistant(assistant) => Some(assistant.status()),
        Turn::User(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => None,
    }
}

fn assistant_turn_ended_at(turn: &Turn) -> Option<Option<chrono::DateTime<Utc>>> {
    match turn {
        Turn::Assistant(assistant) => Some(assistant.ended_at()),
        Turn::User(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => None,
    }
}

fn provider_tool_items(turn: &Turn) -> Vec<&miso::agent::types::ToolItem> {
    match turn {
        Turn::Assistant(assistant) => assistant
            .items()
            .iter()
            .filter_map(|item| match item {
                miso::agent::types::Item::Tool(tool) => Some(tool),
                miso::agent::types::Item::Response(_) | miso::agent::types::Item::Reasoning(_) => {
                    None
                }
            })
            .collect(),
        Turn::User(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => Vec::new(),
    }
}

fn hanging_write_events(count: usize) -> Vec<ProviderEvent> {
    let mut events = Vec::with_capacity(count * 2);
    for index in 0..count {
        events.push(ProviderEvent::ToolCallStarted {
            item_id: format!("write_{index}"),
            call_id: format!("call_write_{index}"),
            name: "write".to_string(),
        });
        events.push(ProviderEvent::ToolCallArgumentsDone {
            item_id: format!("write_{index}"),
            arguments: format!(
                r#"{{"path":"shared.txt","content":"{index}:{}"}}"#,
                "x".repeat(32 * 1024)
            ),
        });
    }
    events
}

fn provider_tools_are_terminal(session: &Session, turn_index: usize, count: usize) -> bool {
    session.turns().get(turn_index).is_some_and(|turn| {
        let tools = provider_tool_items(turn);
        tools.len() == count
            && tools.iter().all(|tool| {
                matches!(
                    tool.status(),
                    ToolItemStatus::Completed
                        | ToolItemStatus::Failed
                        | ToolItemStatus::Cancelled
                        | ToolItemStatus::Interrupted
                )
            })
    })
}

fn user_turn_status(turn: &Turn) -> Option<UserTurnStatus> {
    match turn {
        Turn::User(user) => Some(user.status()),
        Turn::Assistant(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => None,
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
            message: UserMessage::new("test"),
        })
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
async fn fragmented_tool_call_is_executed_after_durable_lifecycle_checkpoints() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![
            ProviderEvent::ToolCallStarted {
                item_id: "fc_1".to_string(),
                call_id: "call_1".to_string(),
                name: "read".to_string(),
            },
            ProviderEvent::ToolCallArgumentsDelta {
                item_id: "fc_1".to_string(),
                delta: r#"{"path":"src/"#.to_string(),
            },
            ProviderEvent::ToolCallArgumentsDone {
                item_id: "fc_1".to_string(),
                arguments: r#"{"path":"src/lib.rs"}"#.to_string(),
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
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("test"),
        })
        .unwrap();

    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(1).and_then(assistant_turn_status)
            == Some(TurnStatus::AwaitingToolResponse)
            && provider_tool_items(&session.turns()[1])
                .first()
                .is_some_and(|tool| tool.status() == ToolItemStatus::Completed)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert!(!session.has_open_tool_item());
    let tools = provider_tool_items(&session.turns()[1]);
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].provider_item_id(), Some("fc_1"));
    assert_eq!(tools[0].call_id(), Some("call_1"));
    assert_eq!(tools[0].name(), "read");
    assert_eq!(tools[0].input(), r#"{"path":"src/lib.rs"}"#);
    assert_eq!(tools[0].status(), ToolItemStatus::Completed);
    assert!(tools[0].output().is_some());
    assert_eq!(
        assistant_turn_status(&session.turns()[1]),
        Some(TurnStatus::AwaitingToolResponse)
    );
    let persisted = store.read(session.id()).unwrap();
    assert_eq!(
        provider_tool_items(&persisted.session.turns()[1])[0].status(),
        ToolItemStatus::Completed
    );
}

#[tokio::test]
async fn settled_provider_tool_calls_start_one_native_continuation() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Finite(vec![
                ProviderEvent::ToolCallStarted {
                    item_id: "fc_1".to_string(),
                    call_id: "call_1".to_string(),
                    name: "read".to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "fc_1".to_string(),
                    arguments: r#"{"path":"src/lib.rs"}"#.to_string(),
                },
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
            StreamScript::Finite(vec![
                ProviderEvent::ToolCallStarted {
                    item_id: "fc_2".to_string(),
                    call_id: "call_2".to_string(),
                    name: "read".to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "fc_2".to_string(),
                    arguments: r#"{"path":"README.md"}"#.to_string(),
                },
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
            StreamScript::Finite(vec![
                ProviderEvent::TextDelta("continued".to_string()),
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
        ],
        observations.clone(),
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
            message: UserMessage::new("test"),
        })
        .unwrap();

    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
            && assistant_turn_text(&session.turns()[1]).as_deref() == Some("continued")
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(session.turns().len(), 2);
    assert_eq!(observations.prompts.lock().unwrap().len(), 3);
    assert!(matches!(
        observations.prompts.lock().unwrap()[2].as_slice(),
        [
            PromptTurn::User { content },
            PromptTurn::ToolCall { call_id: first_call_id, name: first_name, .. },
            PromptTurn::ToolOutput { call_id: first_output_call_id, .. },
            PromptTurn::ToolCall { call_id: second_call_id, name: second_name, .. },
            PromptTurn::ToolOutput { call_id: second_output_call_id, .. },
        ] if content == "test"
            && first_call_id == "call_1"
            && first_name == "read"
            && first_output_call_id == "call_1"
            && second_call_id == "call_2"
            && second_name == "read"
            && second_output_call_id == "call_2"
    ));
}

#[tokio::test]
async fn approved_shell_call_executes_then_starts_native_continuation() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Finite(vec![
                ProviderEvent::ToolCallStarted {
                    item_id: "shell_1".to_string(),
                    call_id: "call_shell".to_string(),
                    name: "shell".to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "shell_1".to_string(),
                    arguments: r#"{"timeout_ms":120000,"command":"printf shell-ok; sleep 0.1"}"#
                        .to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "shell_1".to_string(),
                    arguments: r#"{"timeout_ms":120000,"command":"printf shell-ok; sleep 0.1"}"#
                        .to_string(),
                },
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
            StreamScript::Finite(vec![
                ProviderEvent::TextDelta("continued".to_string()),
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
        ],
        observations.clone(),
    );
    let settings = CallSettings::default();
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let handle = tokio::spawn(agent_task_with_modes_and_shell(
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
        PathBuf::from("/bin/sh"),
        ToolLimits::default(),
    ));

    cmd_tx
        .send(Command::Enqueue {
            submission_id: uuid::Uuid::new_v4(),
            message: UserMessage::new("run command"),
        })
        .unwrap();
    let awaiting = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(1).and_then(assistant_turn_status)
            == Some(TurnStatus::AwaitingToolResponse)
            && provider_tool_items(&session.turns()[1])
                .first()
                .is_some_and(|tool| tool.status() == ToolItemStatus::AwaitingApproval)
    })
    .await;
    let tool_item_id = provider_tool_items(&awaiting.turns()[1])[0].id();
    let approval = wait_for_approval_batch(&mut event_rx).await;
    assert_eq!(
        approval.calls[0].request.details["workspace_root"],
        workspace.path().display().to_string()
    );
    assert_eq!(approval.calls[0].request.details["shell"], "/bin/sh");
    assert_eq!(approval.calls.len(), 1);
    assert_eq!(approval.calls[0].tool_item_id, tool_item_id);
    assert_eq!(
        approval.calls[0].request.details["command"],
        "printf shell-ok; sleep 0.1"
    );
    assert_eq!(approval.calls[0].request.details["timeout_ms"], 120_000);

    cmd_tx
        .send(Command::ToolApproval {
            tool_item_id,
            approved: true,
        })
        .unwrap();
    cmd_tx.send(Command::ExecuteApprovedTools).unwrap();

    let live_output = wait_for_shell_output(&mut event_rx, tool_item_id).await;
    assert!(
        live_output
            .iter()
            .any(|chunk| matches!(chunk, ShellOutputChunk::Stdout(output) if output == "shell-ok"))
    );

    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
            && assistant_turn_text(&session.turns()[1]).as_deref() == Some("continued")
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    let tool = &provider_tool_items(&session.turns()[1])[0];
    assert_eq!(tool.status(), ToolItemStatus::Completed);
    assert_eq!(
        tool.input(),
        r#"{"timeout_ms":120000,"command":"printf shell-ok; sleep 0.1"}"#
    );
    assert_eq!(
        tool.result()
            .unwrap()
            .output
            .as_ref()
            .unwrap()
            .data
            .as_ref()
            .unwrap()["stdout"],
        "shell-ok"
    );
    assert!(matches!(
        observations.prompts.lock().unwrap()[1].as_slice(),
        [
            PromptTurn::User { content },
            PromptTurn::ToolCall { call_id, name, .. },
            PromptTurn::ToolOutput { call_id: output_call_id, .. },
        ] if content == "run command"
            && call_id == "call_shell"
            && name == "shell"
            && output_call_id == "call_shell"
    ));

    let persisted = store.read(session.id()).unwrap();
    let (_runtime, restored) =
        SessionRuntime::start(store, StartupSessionMode::Resume(session.id())).unwrap();
    let persisted_tool = &provider_tool_items(&persisted.session.turns()[1])[0];
    let restored_tool = &provider_tool_items(&restored.turns()[1])[0];
    assert_eq!(persisted_tool, restored_tool);
    assert_eq!(restored_tool.status(), ToolItemStatus::Completed);
}

#[tokio::test]
async fn duplicate_shell_completions_keep_first_arguments_without_user_errors() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let mut events = Vec::new();
    for (id, command) in [
        ("first", "printf first >> executions.txt"),
        ("valid", "printf shell-ok; printf shell-error >&2; exit 7"),
    ] {
        events.push(ProviderEvent::ToolCallStarted {
            item_id: id.to_string(),
            call_id: format!("call_{id}"),
            name: "shell".to_string(),
        });
        events.push(ProviderEvent::ToolCallArgumentsDone {
            item_id: id.to_string(),
            arguments: serde_json::json!({"command": command}).to_string(),
        });
    }
    events.push(ProviderEvent::ToolCallArgumentsDone {
        item_id: "first".to_string(),
        arguments: r#"{"command":"printf replaced >> executions.txt"}"#.to_string(),
    });
    events.push(ProviderEvent::ToolCallArgumentsDone {
        item_id: "first".into(),
        arguments: serde_json::json!({"command":"printf first >> executions.txt"}).to_string(),
    });
    events.push(ProviderEvent::Done {
        stop_reason: StopReason::EndTurn,
    });
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Finite(events),
            StreamScript::Finite(vec![
                ProviderEvent::TextDelta("continued".to_string()),
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
        ],
        observations.clone(),
    );
    let settings = CallSettings::default();
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let handle = tokio::spawn(agent_task_with_modes_and_shell(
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
        PathBuf::from("/bin/sh"),
        ToolLimits::default(),
    ));
    cmd_tx
        .send(Command::Enqueue {
            submission_id: uuid::Uuid::new_v4(),
            message: UserMessage::new("run commands"),
        })
        .unwrap();
    let batch = wait_for_approval_batch(&mut event_rx).await;
    assert_eq!(batch.calls.len(), 2);
    assert_eq!(
        batch.calls[0].request.details["command"],
        "printf first >> executions.txt"
    );
    cmd_tx
        .send(Command::ToolApproval {
            tool_item_id: batch.calls[0].tool_item_id,
            approved: true,
        })
        .unwrap();
    assert_eq!(
        batch.calls[1].request.details["command"],
        "printf shell-ok; printf shell-error >&2; exit 7"
    );
    cmd_tx
        .send(Command::ToolApproval {
            tool_item_id: batch.calls[1].tool_item_id,
            approved: true,
        })
        .unwrap();
    cmd_tx.send(Command::ExecuteApprovedTools).unwrap();
    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
            && assistant_turn_text(&session.turns()[1]).as_deref() == Some("continued")
    })
    .await;
    drop(cmd_tx);
    handle.await.unwrap().unwrap();

    let tools = provider_tool_items(&session.turns()[1]);
    assert_eq!(tools.len(), 2);
    assert_eq!(tools[0].status(), ToolItemStatus::Completed);
    assert_eq!(tools[1].status(), ToolItemStatus::Completed);
    assert_eq!(
        tools[1]
            .result()
            .unwrap()
            .output
            .as_ref()
            .unwrap()
            .data
            .as_ref()
            .unwrap()["stdout"],
        "shell-ok"
    );
    assert_eq!(
        fs::read_to_string(workspace.path().join("executions.txt")).unwrap(),
        "first"
    );
    let stored = store.read(session.id()).unwrap();
    assert_eq!(provider_tool_items(&stored.session.turns()[1]), tools);
    let prompts = observations.prompts.lock().unwrap();
    assert_eq!(prompts.len(), 2);
    let outputs = prompts[1]
        .iter()
        .filter_map(|turn| match turn {
            PromptTurn::ToolOutput { call_id, .. } => Some(call_id.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(outputs, ["call_first", "call_valid"]);
    let result = tools[1].result().unwrap().output.as_ref().unwrap();
    let data = result.data.as_ref().unwrap();
    assert_eq!(data["stderr"], "shell-error");
    assert_eq!(data["exit_code"], 7);
    let projected = prompts[1]
        .iter()
        .find_map(|turn| match turn {
            PromptTurn::ToolOutput { call_id, output } if call_id == "call_valid" => Some(output),
            _ => None,
        })
        .unwrap();
    assert_eq!(projected, &data.to_string());
}

#[tokio::test]
async fn approval_persistence_failure_blocks_execution_and_retry_executes_once() {
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let marker = workspace.path().join("executions");
    let store = session_store(state.path());
    let mut agent = ShellTestAgent::start(
        &store,
        workspace.path(),
        StartupSessionMode::New,
        vec![shell_calls(&[("retry", "printf retry >> executions")])],
    );
    agent
        .commands
        .send(Command::Enqueue {
            submission_id: uuid::Uuid::new_v4(),
            message: UserMessage::new("run command"),
        })
        .unwrap();
    let batch = wait_for_approval_batch(&mut agent.events).await;
    let tool_item_id = batch.calls[0].tool_item_id;
    let session_id = agent.observations.session_ids.lock().unwrap()[0];

    // Preserve the durable record while a regular file blocks writes to its directory.
    let project_dir = store
        .session_path(session_id)
        .parent()
        .unwrap()
        .to_path_buf();
    let backup = project_dir.with_extension("backup");
    fs::rename(&project_dir, &backup).unwrap();
    fs::write(&project_dir, "block session persistence").unwrap();
    agent
        .commands
        .send(Command::ToolApproval {
            tool_item_id,
            approved: true,
        })
        .unwrap();
    wait_for_error(&mut agent.events, 500, |error| {
        error.contains("session persistence failed")
    })
    .await;
    agent.commands.send(Command::ExecuteApprovedTools).unwrap();
    wait_for_error(&mut agent.events, 500, |error| {
        error.contains("every tool call must be approved or denied")
    })
    .await;
    agent.assert_no_execution(&marker).await;

    fs::remove_file(&project_dir).unwrap();
    fs::rename(&backup, &project_dir).unwrap();
    assert_eq!(
        store
            .read(session_id)
            .unwrap()
            .session
            .tool_item_status(tool_item_id),
        Some(ToolItemStatus::AwaitingApproval)
    );
    agent
        .commands
        .send(Command::ToolApproval {
            tool_item_id,
            approved: true,
        })
        .unwrap();
    wait_for_snapshot(&mut agent.events, 500, |session| {
        session.tool_item_status(tool_item_id) == Some(ToolItemStatus::Approved)
    })
    .await;
    assert_eq!(
        store
            .read(session_id)
            .unwrap()
            .session
            .tool_item_status(tool_item_id),
        Some(ToolItemStatus::Approved)
    );
    agent.commands.send(Command::ExecuteApprovedTools).unwrap();
    wait_for_snapshot(&mut agent.events, 500, |session| {
        session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
    })
    .await;
    assert_eq!(agent.observations.prompts.lock().unwrap().len(), 2);
    agent.shutdown().await;
    assert_eq!(fs::read_to_string(marker).unwrap(), "retry");
    assert_eq!(
        store
            .read(session_id)
            .unwrap()
            .session
            .tool_item_status(tool_item_id),
        Some(ToolItemStatus::Completed)
    );
}

#[tokio::test]
async fn shell_approval_requires_all_decisions_and_explicit_confirmation() {
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let marker = workspace.path().join("executions");
    let store = session_store(state.path());
    let mut agent = ShellTestAgent::start(
        &store,
        workspace.path(),
        StartupSessionMode::New,
        vec![shell_calls(&[
            ("first", "printf first >> executions"),
            ("second", "printf second >> executions"),
        ])],
    );
    agent
        .commands
        .send(Command::Enqueue {
            submission_id: uuid::Uuid::new_v4(),
            message: UserMessage::new("run commands"),
        })
        .unwrap();
    let batch = wait_for_approval_batch(&mut agent.events).await;

    for call in &batch.calls {
        // First with no approvals, then with only the first call approved.
        agent.commands.send(Command::ExecuteApprovedTools).unwrap();
        wait_for_error(&mut agent.events, 500, |error| {
            error.contains("every tool call must be approved or denied")
        })
        .await;
        agent.assert_no_execution(&marker).await;
        agent
            .commands
            .send(Command::ToolApproval {
                tool_item_id: call.tool_item_id,
                approved: true,
            })
            .unwrap();
        wait_for_snapshot(&mut agent.events, 500, |session| {
            session.tool_item_status(call.tool_item_id) == Some(ToolItemStatus::Approved)
        })
        .await;
    }
    // All decisions are durable; they still grant no permission to start without confirmation.
    agent.assert_no_execution(&marker).await;
    assert_eq!(agent.observations.prompts.lock().unwrap().len(), 1);
    agent.commands.send(Command::ExecuteApprovedTools).unwrap();
    let session = wait_for_snapshot(&mut agent.events, 500, |session| {
        session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
    })
    .await;
    agent.commands.send(Command::ExecuteApprovedTools).unwrap();
    wait_for_error(&mut agent.events, 500, |_| true).await;
    assert_eq!(agent.observations.prompts.lock().unwrap().len(), 2);
    agent.shutdown().await;
    let executed = fs::read_to_string(marker).unwrap();
    assert!(
        executed == "firstsecond" || executed == "secondfirst",
        "{executed}"
    );
    for call in batch.calls {
        assert_eq!(
            store
                .read(session.id())
                .unwrap()
                .session
                .tool_item_status(call.tool_item_id),
            Some(ToolItemStatus::Completed)
        );
    }
}

#[tokio::test]
async fn shell_cancellation_revokes_pending_and_approved_authority() {
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let marker = workspace.path().join("executions");
    let store = session_store(state.path());
    let mut agent = ShellTestAgent::start(
        &store,
        workspace.path(),
        StartupSessionMode::New,
        vec![shell_calls(&[
            ("approved", "printf approved >> executions"),
            ("awaiting", "printf awaiting >> executions"),
        ])],
    );
    agent
        .commands
        .send(Command::Enqueue {
            submission_id: uuid::Uuid::new_v4(),
            message: UserMessage::new("cancel commands"),
        })
        .unwrap();
    let batch = wait_for_approval_batch(&mut agent.events).await;
    agent
        .commands
        .send(Command::ToolApproval {
            tool_item_id: batch.calls[0].tool_item_id,
            approved: true,
        })
        .unwrap();
    wait_for_snapshot(&mut agent.events, 500, |session| {
        session.tool_item_status(batch.calls[0].tool_item_id) == Some(ToolItemStatus::Approved)
    })
    .await;
    agent.commands.send(Command::Cancel).unwrap();
    let session = wait_for_snapshot(&mut agent.events, 500, |session| {
        session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Interrupted)
    })
    .await;
    for call in &batch.calls {
        agent
            .commands
            .send(Command::ToolApproval {
                tool_item_id: call.tool_item_id,
                approved: true,
            })
            .unwrap();
        wait_for_error(&mut agent.events, 500, |error| {
            error.contains("paused assistant turn")
        })
        .await;
    }
    agent.commands.send(Command::ExecuteApprovedTools).unwrap();
    wait_for_error(&mut agent.events, 500, |error| {
        error.contains("no approval batch")
    })
    .await;
    agent.assert_no_execution(&marker).await;
    assert_eq!(agent.observations.prompts.lock().unwrap().len(), 1);
    agent.shutdown().await;
    assert!(!marker.exists());
    for call in batch.calls {
        assert_eq!(
            store
                .read(session.id())
                .unwrap()
                .session
                .tool_item_status(call.tool_item_id),
            Some(ToolItemStatus::Cancelled)
        );
    }
}

#[tokio::test]
async fn restored_shell_calls_cannot_regain_execution_authority() {
    for status in [
        ToolItemStatus::AwaitingApproval,
        ToolItemStatus::Approved,
        ToolItemStatus::Running,
    ] {
        let state = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let marker = workspace.path().join("executions");
        let store = session_store(state.path());
        let (mut runtime, mut session) = start_runtime(store.clone(), StartupSessionMode::New);
        let turn_id = session.create_pending_user_turn(UserMessage::new("old command"));
        session.mark_user_turn_ready(turn_id).unwrap();
        let selected = session.select_ready_user_turns();
        session.mark_submitting_user_turns_done(&selected).unwrap();
        session.start_assistant_turn();
        let tool_item_id = session
            .append_provider_tool_call(
                "old",
                "call_old",
                "shell",
                r#"{"command":"printf stale >> executions","timeout_ms":5000}"#,
            )
            .unwrap();
        let mut gate = miso::tool::GateRequest::new(
            serde_json::json!({"command":"printf stale >> executions", "timeout_ms":5000}),
        );
        gate.approval = Some(miso::tool::ToolApproval {
            title: "Run shell command".into(),
            details: serde_json::json!({}),
        });
        session.prepare_provider_tool(tool_item_id, gate).unwrap();
        if status != ToolItemStatus::AwaitingApproval {
            session.approve_provider_tool(tool_item_id).unwrap();
        }
        if status == ToolItemStatus::Running {
            session.start_provider_tool_item(tool_item_id).unwrap();
        }
        assert!(session.await_tool_response());
        runtime.persist(&session).unwrap();
        assert_eq!(
            store
                .read(session.id())
                .unwrap()
                .session
                .tool_item_status(tool_item_id),
            Some(status)
        );

        let mut agent = ShellTestAgent::start(
            &store,
            workspace.path(),
            StartupSessionMode::Resume(session.id()),
            vec![],
        );
        let restored = wait_for_snapshot(&mut agent.events, 500, |session| {
            session.tool_item_status(tool_item_id)
                == Some(if status == ToolItemStatus::Running {
                    ToolItemStatus::Interrupted
                } else {
                    ToolItemStatus::Cancelled
                })
        })
        .await;
        let result = provider_tool_items(&restored.turns()[1])[0]
            .result()
            .unwrap();
        assert_eq!(
            result.status,
            if status == ToolItemStatus::Running {
                miso::tool::ToolStatus::Interrupted
            } else {
                miso::tool::ToolStatus::Cancelled
            }
        );
        agent
            .commands
            .send(Command::ToolApproval {
                tool_item_id,
                approved: true,
            })
            .unwrap();
        wait_for_error(&mut agent.events, 500, |error| {
            error.contains("paused assistant turn")
        })
        .await;
        agent.commands.send(Command::ExecuteApprovedTools).unwrap();
        wait_for_error(&mut agent.events, 500, |error| {
            error.contains("no approval batch")
        })
        .await;
        agent.assert_no_execution(&marker).await;
        assert!(agent.observations.prompts.lock().unwrap().is_empty());
        agent.shutdown().await;
        assert!(!marker.exists(), "restored {status:?} call executed");
        assert_eq!(
            store
                .read(session.id())
                .unwrap()
                .session
                .tool_item_status(tool_item_id),
            Some(if status == ToolItemStatus::Running {
                ToolItemStatus::Interrupted
            } else {
                ToolItemStatus::Cancelled
            })
        );
    }
}

#[tokio::test]
async fn shell_batch_continues_once_after_denial_failure_and_gated_success_settle() {
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let mut agent = ShellTestAgent::start(
        &store,
        workspace.path(),
        StartupSessionMode::New,
        vec![shell_calls(&[
            ("denied", "printf forbidden > denied-marker"),
            ("failure", "printf failed; exit 7"),
            (
                "success",
                "printf ready; while [ ! -f release ]; do sleep 0.01; done; printf settled > success-marker",
            ),
        ])],
    );
    agent
        .commands
        .send(Command::Enqueue {
            submission_id: uuid::Uuid::new_v4(),
            message: UserMessage::new("run batch"),
        })
        .unwrap();
    let batch = wait_for_approval_batch(&mut agent.events).await;
    for (index, call) in batch.calls.iter().enumerate() {
        agent
            .commands
            .send(Command::ToolApproval {
                tool_item_id: call.tool_item_id,
                approved: index != 0,
            })
            .unwrap();
    }
    agent.commands.send(Command::ExecuteApprovedTools).unwrap();
    wait_for_snapshot(&mut agent.events, 500, |session| {
        session.tool_item_status(batch.calls[1].tool_item_id) == Some(ToolItemStatus::Completed)
            && session.tool_item_status(batch.calls[2].tool_item_id)
                == Some(ToolItemStatus::Running)
    })
    .await;
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(100),
            wait_for_prompt_count(&agent.observations, 2),
        )
        .await
        .is_err(),
        "provider continued before the gated shell call settled"
    );
    assert!(!workspace.path().join("success-marker").exists());
    assert!(!workspace.path().join("denied-marker").exists());
    fs::write(workspace.path().join("release"), "go").unwrap();
    let session = wait_for_snapshot(&mut agent.events, 500, |session| {
        session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
    })
    .await;
    let observations = agent.observations.clone();
    agent.shutdown().await;

    let stored = store.read(session.id()).unwrap();
    let tools = provider_tool_items(&stored.session.turns()[1]);
    assert_eq!(
        tools
            .iter()
            .map(|tool| tool.call_id().unwrap())
            .collect::<Vec<_>>(),
        ["call_denied", "call_failure", "call_success"]
    );
    assert_eq!(tools[0].status(), ToolItemStatus::Denied);
    assert_eq!(tools[1].status(), ToolItemStatus::Completed);
    assert_eq!(tools[2].status(), ToolItemStatus::Completed);
    let failed = tools[1]
        .result()
        .unwrap()
        .output
        .as_ref()
        .unwrap()
        .data
        .as_ref()
        .unwrap();
    assert_eq!(failed["exit_code"], 7);
    assert_eq!(
        fs::read_to_string(workspace.path().join("success-marker")).unwrap(),
        "settled"
    );
    assert!(!workspace.path().join("denied-marker").exists());
    let prompts = observations.prompts.lock().unwrap();
    assert_eq!(prompts.len(), 2);
    let outputs = prompts[1]
        .iter()
        .filter_map(|turn| match turn {
            PromptTurn::ToolOutput { call_id, output } => Some((call_id.as_str(), output.clone())),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        outputs,
        tools
            .iter()
            .map(|tool| (tool.call_id().unwrap(), tool.model_output().unwrap()))
            .collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn denied_shell_call_does_not_execute_and_starts_native_continuation() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let workspace = tempfile::tempdir().unwrap();
    let marker = workspace.path().join("denied-marker");
    let arguments = serde_json::json!({
        "command": format!("printf denied > {}", marker.display())
    })
    .to_string();
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Finite(vec![
                ProviderEvent::ToolCallStarted {
                    item_id: "shell_1".to_string(),
                    call_id: "call_shell".to_string(),
                    name: "shell".to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "shell_1".to_string(),
                    arguments,
                },
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
            StreamScript::Finite(vec![
                ProviderEvent::TextDelta("continued after denial".to_string()),
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
        ],
        observations.clone(),
    );
    let settings = CallSettings::default();
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let handle = tokio::spawn(agent_task_with_modes_and_shell(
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
        PathBuf::from("/bin/sh"),
        ToolLimits::default(),
    ));

    cmd_tx
        .send(Command::Enqueue {
            submission_id: uuid::Uuid::new_v4(),
            message: UserMessage::new("do not run command"),
        })
        .unwrap();
    let awaiting = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(1).and_then(assistant_turn_status)
            == Some(TurnStatus::AwaitingToolResponse)
            && provider_tool_items(&session.turns()[1])
                .first()
                .is_some_and(|tool| tool.status() == ToolItemStatus::AwaitingApproval)
    })
    .await;
    let tool_item_id = provider_tool_items(&awaiting.turns()[1])[0].id();

    cmd_tx
        .send(Command::ToolApproval {
            tool_item_id,
            approved: false,
        })
        .unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.tool_item_status(tool_item_id) == Some(ToolItemStatus::Denied)
    })
    .await;
    cmd_tx.send(Command::ExecuteApprovedTools).unwrap();

    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
            && assistant_turn_text(&session.turns()[1]).as_deref() == Some("continued after denial")
    })
    .await;

    drop(cmd_tx);
    handle.await.unwrap().unwrap();

    let tool = &provider_tool_items(&session.turns()[1])[0];
    assert_eq!(tool.status(), ToolItemStatus::Denied);
    assert_eq!(
        tool.result().unwrap().status,
        miso::tool::ToolStatus::Denied
    );
    assert!(!marker.exists());
    assert!(matches!(
        observations.prompts.lock().unwrap()[1].as_slice(),
        [
            PromptTurn::User { .. },
            PromptTurn::ToolCall { call_id, .. },
            PromptTurn::ToolOutput { call_id: output_call_id, output },
        ] if call_id == "call_shell"
            && output_call_id == "call_shell"
            && output == "Denied: denied by user"
    ));
    assert_eq!(
        provider_tool_items(&store.read(session.id()).unwrap().session.turns()[1])[0].status(),
        ToolItemStatus::Denied
    );
}

#[tokio::test]
async fn interrupted_shell_call_persists_partial_output_without_continuation() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![
            ProviderEvent::ToolCallStarted {
                item_id: "shell_1".to_string(),
                call_id: "call_shell".to_string(),
                name: "shell".to_string(),
            },
            ProviderEvent::ToolCallArgumentsDone {
                item_id: "shell_1".to_string(),
                arguments: r#"{"command":"printf run >> executions; printf partial; sleep 30"}"#
                    .to_string(),
            },
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ])],
        observations.clone(),
    );
    let settings = CallSettings::default();
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let handle = tokio::spawn(agent_task_with_modes_and_shell(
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
        PathBuf::from("/bin/sh"),
        ToolLimits::default(),
    ));

    cmd_tx
        .send(Command::Enqueue {
            submission_id: uuid::Uuid::new_v4(),
            message: UserMessage::new("start command"),
        })
        .unwrap();
    let awaiting = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(1).and_then(assistant_turn_status)
            == Some(TurnStatus::AwaitingToolResponse)
            && provider_tool_items(&session.turns()[1])
                .first()
                .is_some_and(|tool| tool.status() == ToolItemStatus::AwaitingApproval)
    })
    .await;
    let tool_item_id = provider_tool_items(&awaiting.turns()[1])[0].id();
    cmd_tx
        .send(Command::ToolApproval {
            tool_item_id,
            approved: true,
        })
        .unwrap();
    cmd_tx.send(Command::ExecuteApprovedTools).unwrap();

    let live_output = wait_for_shell_output(&mut event_rx, tool_item_id).await;
    assert!(
        live_output
            .iter()
            .any(|chunk| matches!(chunk, ShellOutputChunk::Stdout(output) if output == "partial"))
    );
    cmd_tx.send(Command::Cancel).unwrap();

    let session = wait_for_snapshot(&mut event_rx, 5_000, |session| {
        session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Interrupted)
            && session.tool_item_status(tool_item_id) == Some(ToolItemStatus::Interrupted)
    })
    .await;

    cmd_tx
        .send(Command::ToolApproval {
            tool_item_id,
            approved: true,
        })
        .unwrap();
    wait_for_error(&mut event_rx, 500, |error| {
        error.contains("paused assistant turn")
    })
    .await;
    cmd_tx.send(Command::ExecuteApprovedTools).unwrap();
    wait_for_error(&mut event_rx, 500, |_| true).await;
    drop(cmd_tx);
    handle.await.unwrap().unwrap();
    assert_eq!(
        fs::read_to_string(workspace.path().join("executions")).unwrap(),
        "run"
    );

    let output = provider_tool_items(&session.turns()[1])[0]
        .result()
        .unwrap()
        .output
        .as_ref()
        .unwrap()
        .data
        .as_ref()
        .unwrap();
    assert_eq!(output["status"], "interrupted");
    assert_eq!(output["stdout"], "partial");
    assert_eq!(observations.prompts.lock().unwrap().len(), 1);
    let persisted = store.read(session.id()).unwrap();
    assert_eq!(
        persisted.session.tool_item_status(tool_item_id),
        Some(ToolItemStatus::Interrupted)
    );
    let (_runtime, restored) =
        SessionRuntime::start(store, StartupSessionMode::Resume(session.id())).unwrap();
    assert_eq!(
        restored.tool_item_output(tool_item_id),
        session.tool_item_output(tool_item_id)
    );
}

#[tokio::test]
async fn complete_tool_loop_reads_writes_and_edits_in_an_isolated_workspace() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let workspace = tempfile::tempdir().unwrap();
    fs::write(workspace.path().join("source.txt"), "original\n").unwrap();
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Finite(vec![
                ProviderEvent::ToolCallStarted {
                    item_id: "read_1".to_string(),
                    call_id: "call_read".to_string(),
                    name: "read".to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "read_1".to_string(),
                    arguments: r#"{"path":"source.txt"}"#.to_string(),
                },
                ProviderEvent::ToolCallStarted {
                    item_id: "write_1".to_string(),
                    call_id: "call_write".to_string(),
                    name: "write".to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "write_1".to_string(),
                    arguments: r#"{"path":"generated.txt","content":"before\n"}"#.to_string(),
                },
                ProviderEvent::ToolCallStarted {
                    item_id: "edit_1".to_string(),
                    call_id: "call_edit".to_string(),
                    name: "edit".to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "edit_1".to_string(),
                    arguments:
                        r#"{"path":"generated.txt","old_string":"before","new_string":"after"}"#
                            .to_string(),
                },
                ProviderEvent::ToolCallStarted {
                    item_id: "escape_1".to_string(),
                    call_id: "call_escape".to_string(),
                    name: "write".to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "escape_1".to_string(),
                    arguments: r#"{"path":"../outside.txt","content":"blocked"}"#.to_string(),
                },
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
            StreamScript::Finite(vec![
                ProviderEvent::TextDelta("complete".to_string()),
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
        ],
        observations.clone(),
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
        PathBuf::from(workspace.path()),
        ToolLimits::default(),
    ));

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("update files"),
        })
        .unwrap();
    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
            && assistant_turn_text(&session.turns()[1]).as_deref() == Some("complete")
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        fs::read_to_string(workspace.path().join("generated.txt")).unwrap(),
        "after\n"
    );
    assert_eq!(
        observations.tool_names.lock().unwrap().as_slice(),
        &[
            vec![
                "read", "write", "edit", "shell", "skill", "todo", "question"
            ],
            vec![
                "read", "write", "edit", "shell", "skill", "todo", "question"
            ],
        ]
    );
    let tools = provider_tool_items(&session.turns()[1]);
    assert_eq!(tools.len(), 4);
    assert!(
        tools
            .iter()
            .take(3)
            .all(|tool| tool.status() == ToolItemStatus::Completed)
    );
    assert_eq!(tools[0].output(), Some("1: original"));
    assert_eq!(tools[3].status(), ToolItemStatus::Failed);
    assert_eq!(
        tools[3].result().unwrap().code.as_deref(),
        Some("outside_workspace")
    );
    assert!(matches!(
        observations.prompts.lock().unwrap()[1].as_slice(),
        [
            PromptTurn::User { content },
            PromptTurn::ToolCall { call_id: read_call, name: read_name, .. },
            PromptTurn::ToolOutput { call_id: read_output, .. },
            PromptTurn::ToolCall { call_id: write_call, name: write_name, .. },
            PromptTurn::ToolOutput { call_id: write_output, .. },
            PromptTurn::ToolCall { call_id: edit_call, name: edit_name, .. },
            PromptTurn::ToolOutput { call_id: edit_output, .. },
            PromptTurn::ToolCall { call_id: escape_call, name: escape_name, .. },
            PromptTurn::ToolOutput { call_id: escape_output, .. },
        ] if content == "update files"
            && read_call == "call_read"
            && read_name == "read"
            && read_output == "call_read"
            && write_call == "call_write"
            && write_name == "write"
            && write_output == "call_write"
            && edit_call == "call_edit"
            && edit_name == "edit"
            && edit_output == "call_edit"
            && escape_call == "call_escape"
            && escape_name == "write"
            && escape_output == "call_escape"
    ));
    let persisted = store.read(session.id()).unwrap();
    assert_eq!(provider_tool_items(&persisted.session.turns()[1]).len(), 4);
}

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
        .send(Command::Enqueue {
            submission_id: first_submission,
            message: UserMessage::new("first"),
        })
        .unwrap();
    wait_for_submission_accepted(&mut event_rx, first_submission).await;
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Streaming)
            && provider_tool_items(&session.turns()[1])
                .first()
                .is_some_and(|tool| tool.status() == ToolItemStatus::Completed)
    })
    .await;

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("steer"),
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
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("test"),
        })
        .unwrap();

    let session = wait_for_error_and_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(1).and_then(assistant_turn_status)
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
    assert_eq!(
        tools[1].result().unwrap().code.as_deref(),
        Some("unknown_tool")
    );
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
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("write"),
        })
        .unwrap();
    let session = wait_for_error_and_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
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
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("test"),
        })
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
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("first"),
        })
        .unwrap();
    wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().len() == 2
            && session
                .turns()
                .get(1)
                .and_then(assistant_turn_text)
                .as_deref()
                == Some("partial")
    })
    .await;

    let steering_submission = Uuid::new_v4();
    cmd_tx
        .send(Command::Enqueue {
            submission_id: steering_submission,
            message: UserMessage::new("second"),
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
    let Turn::User(user) = &session.turns()[2] else {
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
        .send(Command::Enqueue {
            submission_id: first_submission,
            message: UserMessage::new("first"),
        })
        .unwrap();
    wait_for_submission_accepted(&mut event_rx, first_submission).await;
    wait_for_snapshot(&mut event_rx, 500, Session::is_in_flight).await;

    let second_submission = Uuid::new_v4();
    cmd_tx
        .send(Command::Enqueue {
            submission_id: second_submission,
            message: UserMessage::new("second"),
        })
        .unwrap();
    wait_for_submission_accepted(&mut event_rx, second_submission).await;
    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("third"),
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
            && session.turns().get(1).and_then(assistant_turn_status)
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
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("first"),
        })
        .unwrap();
    wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().len() == 2
            && session
                .turns()
                .get(1)
                .and_then(assistant_turn_text)
                .as_deref()
                == Some("partial")
    })
    .await;

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("second"),
        })
        .unwrap();
    let terminal = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().len() == 3 && session.has_ready_user_turn()
    })
    .await;

    release_first.notify_waiters();

    let finalized = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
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
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("first"),
        })
        .unwrap();
    wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().len() == 2
            && session
                .turns()
                .get(1)
                .and_then(assistant_turn_text)
                .as_deref()
                == Some("partial")
    })
    .await;

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("second"),
        })
        .unwrap();
    wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().len() == 3 && session.has_ready_user_turn()
    })
    .await;

    release_first.notify_waiters();

    let interrupted = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Interrupted)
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
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("test"),
        })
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
    assert!(session.pending_user_turn_id().is_none());
    assert_eq!(observations.prompts.lock().unwrap().len(), 1);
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
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("test"),
        })
        .unwrap();

    let session = wait_for_error_and_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Interrupted)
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
            && session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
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
                content:
                    "assistant asks: \n\n[tool: approval]\ninput: Need approval?\noutput: approved"
                        .to_string(),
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
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("second"),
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
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("second"),
        })
        .unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| session.has_ready_user_turn()).await;

    cmd_tx.send(Command::Cancel).unwrap();

    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Interrupted)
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
        session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Interrupted)
            && session.tool_item_status(tool_item_id) == Some(ToolItemStatus::Cancelled)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        session.tool_item_status(tool_item_id),
        Some(ToolItemStatus::Cancelled)
    );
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
            concurrent_tools: 1,
            ..ToolLimits::default()
        },
    ));

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("write repeatedly"),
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
        session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Interrupted)
            && provider_tools_are_terminal(session, 1, 8)
    })
    .await;

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("continue"),
        })
        .unwrap();
    let recovered = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(3).and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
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
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("hello"),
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
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("hello"),
        })
        .unwrap();

    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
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
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("hello"),
        })
        .unwrap();

    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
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

#[tokio::test]
async fn initial_settings_are_passed_to_provider() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(vec![], observations.clone());

    let settings = CallSettings::with_model("gpt-test-model");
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
            message: UserMessage::new("hello"),
        })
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
        vec![
            StreamScript::Finite(vec![ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            }]),
            StreamScript::Finite(vec![ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            }]),
        ],
        observations.clone(),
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
            message: UserMessage::new("first"),
        })
        .unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| session.turns().len() == 2).await;

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("second"),
        })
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
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        }])],
        ProviderObservations::default(),
    );
    let settings = CallSettings::with_model("gpt-before-clear");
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
            message: UserMessage::new("hello"),
        })
        .unwrap();

    let populated =
        wait_for_snapshot(&mut event_rx, 500, |session| session.turns().len() == 2).await;
    let old_id = populated.id();
    let old_settings = populated.settings().clone();

    cmd_tx.send(Command::NewSession).unwrap();

    let cleared = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().is_empty() && session.pending_user_turn_id().is_none()
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_ne!(cleared.id(), old_id);
    assert_eq!(cleared.settings(), &old_settings);
    assert!(cleared.turns().is_empty());
    assert!(cleared.pending_user_turn_id().is_none());
}

#[tokio::test]
async fn set_model_updates_session_settings_model() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let settings = CallSettings::with_model("gpt-before");
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        ScriptedProvider::new(vec![], ProviderObservations::default()),
        settings,
        session,
        runtime,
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
async fn startup_mode_controls_future_request_projection() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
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
    let (runtime, session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task_with_modes(
        cmd_rx,
        event_tx,
        provider,
        settings,
        session,
        runtime,
        mode_registry(),
        "plan".to_string(),
        InstructionSet::default(),
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        ToolLimits::default(),
    ));

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("first"),
        })
        .unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| session.turns().len() == 2).await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        observations.system_contexts.lock().unwrap().as_slice(),
        &["plan system\n".to_string()]
    );
    assert_eq!(
        observations.tool_names.lock().unwrap().as_slice(),
        &[vec![
            "read".to_string(),
            "skill".to_string(),
            "todo".to_string(),
            "question".to_string()
        ]]
    );
}

#[tokio::test]
async fn set_mode_changes_future_projection_without_session_turn() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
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
    let (runtime, session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());
    let instructions = InstructionSet::new(vec![InstructionFile::new(
        InstructionScope::Global,
        "AGENTS.md",
        "global instruction",
    )]);

    let handle = tokio::spawn(agent_task_with_modes(
        cmd_rx,
        event_tx,
        provider,
        settings,
        session,
        runtime,
        mode_registry(),
        "code".to_string(),
        instructions,
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        ToolLimits::default(),
    ));

    cmd_tx.send(Command::SetMode("plan".to_string())).unwrap();
    assert_eq!(wait_for_mode_changed(&mut event_rx, 500).await, "plan");
    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("first"),
        })
        .unwrap();
    let session = wait_for_snapshot(&mut event_rx, 500, |session| session.turns().len() == 2).await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(session.turns().len(), 2);
    assert_eq!(
        observations.system_contexts.lock().unwrap().as_slice(),
        &[concat!(
            "plan system\n\n",
            "## Instruction File: global - AGENTS.md\n\n",
            "global instruction\n",
            "## End Instruction File: global - AGENTS.md\n"
        )
        .to_string()]
    );
    assert_eq!(
        observations.tool_names.lock().unwrap().as_slice(),
        &[vec!["read", "skill", "todo", "question"]]
    );
    let json = serde_json::to_string(&session).unwrap();
    assert!(!json.contains("plan"));
    assert!(!json.contains("global instruction"));
}

#[tokio::test]
async fn provider_receives_composed_instruction_context_without_session_history() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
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
    let (runtime, session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());
    let instructions = InstructionSet::new(vec![
        InstructionFile::new(
            InstructionScope::Local,
            "src/AGENTS.md",
            "local instruction",
        ),
        InstructionFile::new(
            InstructionScope::RepositoryRoot,
            "AGENTS.md",
            "repo instruction",
        ),
        InstructionFile::new(InstructionScope::Global, "AGENTS.md", "global instruction"),
    ]);

    let handle = tokio::spawn(agent_task_with_modes(
        cmd_rx,
        event_tx,
        provider,
        settings,
        session,
        runtime,
        mode_registry(),
        "code".to_string(),
        instructions,
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        ToolLimits::default(),
    ));

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("first"),
        })
        .unwrap();
    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        assert_instruction_free_snapshot(session);
        session.turns().len() == 2
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        observations.system_contexts.lock().unwrap().as_slice(),
        &[concat!(
            "code system\n\n",
            "## Instruction File: global - AGENTS.md\n\n",
            "global instruction\n",
            "## End Instruction File: global - AGENTS.md\n\n",
            "## Instruction File: repository root - AGENTS.md\n\n",
            "repo instruction\n",
            "## End Instruction File: repository root - AGENTS.md\n\n",
            "## Instruction File: local - src/AGENTS.md\n\n",
            "local instruction\n",
            "## End Instruction File: local - src/AGENTS.md\n"
        )
        .to_string()]
    );
    assert_instruction_free_snapshot(&session);
    while let Ok(event) = event_rx.try_recv() {
        if let AgentEvent::SessionSnapshot(session) = event {
            assert_instruction_free_snapshot(&session);
        }
    }
}

fn assert_instruction_free_snapshot(session: &Session) {
    let json = serde_json::to_string(session).unwrap();
    assert!(json.contains("first"));
    assert!(!json.contains("global instruction"));
    assert!(!json.contains("repo instruction"));
    assert!(!json.contains("local instruction"));
    assert!(!json.contains("Instruction File"));
    assert!(!json.contains("AGENTS.md"));
    assert!(!json.contains("repository root"));
}

#[tokio::test]
async fn plan_mode_rejects_unadvertised_write_without_filesystem_effects() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let workspace = tempfile::tempdir().unwrap();
    let observations = ProviderObservations::default();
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
                    arguments: r#"{"path":"blocked.txt","content":"blocked"}"#.to_string(),
                },
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
            StreamScript::Finite(vec![ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            }]),
        ],
        observations.clone(),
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
        mode_registry(),
        "plan".to_string(),
        InstructionSet::default(),
        workspace.path().to_path_buf(),
        ToolLimits::default(),
    ));

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("plan"),
        })
        .unwrap();
    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        provider_tool_items(&session.turns()[1])[0].status(),
        ToolItemStatus::Failed
    );
    assert_eq!(
        provider_tool_items(&session.turns()[1])[0].input(),
        r#"{"path":"blocked.txt","content":"blocked"}"#
    );
    assert!(observations.prompts.lock().unwrap()[1].iter().any(|turn| {
        matches!(
            turn,
            PromptTurn::ToolCall { call_id, arguments, .. }
                if call_id == "call_write"
                    && arguments == r#"{"path":"blocked.txt","content":"blocked"}"#
        )
    }));
    assert!(!workspace.path().join("blocked.txt").exists());
}

#[tokio::test]
async fn aborted_tool_stream_does_not_affect_a_later_tool_free_response() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Finite(vec![
                ProviderEvent::ToolCallStarted {
                    item_id: "read_1".to_string(),
                    call_id: "call_read".to_string(),
                    name: "read".to_string(),
                },
                ProviderEvent::Error(ProviderError::Api {
                    message: "aborted".to_string(),
                    status_code: Some(500),
                    error_code: None,
                }),
            ]),
            StreamScript::Finite(vec![
                ProviderEvent::TextDelta("recovered".to_string()),
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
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
    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("first"),
        })
        .unwrap();
    let _ = wait_for_error_and_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Interrupted)
    })
    .await;
    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("second"),
        })
        .unwrap();
    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(3).and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
            && assistant_turn_text(&session.turns()[3]).as_deref() == Some("recovered")
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        provider_tool_items(&session.turns()[1])[0].status(),
        ToolItemStatus::Failed
    );
    assert_eq!(
        assistant_turn_status(&session.turns()[3]),
        Some(TurnStatus::Finalized)
    );
}

#[tokio::test]
async fn out_of_order_tool_completions_execute_in_readiness_order() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let workspace = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Finite(vec![
                ProviderEvent::ToolCallStarted {
                    item_id: "first".to_string(),
                    call_id: "call_first".to_string(),
                    name: "write".to_string(),
                },
                ProviderEvent::ToolCallStarted {
                    item_id: "second".to_string(),
                    call_id: "call_second".to_string(),
                    name: "write".to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "second".to_string(),
                    arguments: r#"{"path":"ordered.txt","content":"second"}"#.to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "first".to_string(),
                    arguments: r#"{"path":"ordered.txt","content":"first"}"#.to_string(),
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
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("write"),
        })
        .unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        fs::read_to_string(workspace.path().join("ordered.txt")).unwrap(),
        "first"
    );
}

#[tokio::test]
async fn oversized_fragmented_tool_arguments_fail_without_filesystem_effects() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let workspace = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![
            ProviderEvent::ToolCallStarted {
                item_id: "write_1".to_string(),
                call_id: "call_write".to_string(),
                name: "write".to_string(),
            },
            ProviderEvent::ToolCallArgumentsDelta {
                item_id: "write_1".to_string(),
                delta: "x".repeat(600_000),
            },
            ProviderEvent::ToolCallArgumentsDelta {
                item_id: "write_1".to_string(),
                delta: "x".repeat(600_000),
            },
            ProviderEvent::ToolCallArgumentsDone {
                item_id: "write_1".to_string(),
                arguments: r#"{"path":"too-large.txt","content":"no"}"#.to_string(),
            },
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ])],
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
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("write"),
        })
        .unwrap();
    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().len() > 1
            && provider_tool_items(&session.turns()[1])
                .first()
                .is_some_and(|tool| tool.status() == ToolItemStatus::Failed)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        provider_tool_items(&session.turns()[1])[0].status(),
        ToolItemStatus::Failed
    );
    assert!(!workspace.path().join("too-large.txt").exists());
}

#[tokio::test]
async fn configured_argument_limit_rejects_fragmented_and_direct_payloads() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let workspace = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![
            ProviderEvent::ToolCallStarted {
                item_id: "fragmented".to_string(),
                call_id: "call_fragmented".to_string(),
                name: "write".to_string(),
            },
            ProviderEvent::ToolCallArgumentsDelta {
                item_id: "fragmented".to_string(),
                delta: "x".repeat(17),
            },
            ProviderEvent::ToolCallStarted {
                item_id: "direct".to_string(),
                call_id: "call_direct".to_string(),
                name: "write".to_string(),
            },
            ProviderEvent::ToolCallArgumentsDone {
                item_id: "direct".to_string(),
                arguments: r#"{"path":"direct.txt","content":"x"}"#.to_string(),
            },
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ])],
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
        ToolLimits {
            arguments_bytes: 16,
            ..ToolLimits::default()
        },
    ));

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("write"),
        })
        .unwrap();
    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().len() > 1
            && provider_tool_items(&session.turns()[1])
                .iter()
                .filter(|tool| tool.status() == ToolItemStatus::Failed)
                .count()
                == 2
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(provider_tool_items(&session.turns()[1]).len(), 2);
    assert!(!workspace.path().join("direct.txt").exists());
}

#[tokio::test]
async fn configured_call_limit_rejects_excess_calls_without_stalling_ordered_admission() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let workspace = tempfile::tempdir().unwrap();
    let start = |id: &str| ProviderEvent::ToolCallStarted {
        item_id: id.to_string(),
        call_id: format!("call_{id}"),
        name: "write".to_string(),
    };
    let done = |id: &str, path: &str| ProviderEvent::ToolCallArgumentsDone {
        item_id: id.to_string(),
        arguments: format!(r#"{{"path":"{path}","content":"written"}}"#),
    };
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![
            start("first"),
            start("second"),
            start("third"),
            done("second", "second.txt"),
            done("third", "third.txt"),
            done("first", "first.txt"),
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ])],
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
        ToolLimits {
            calls_per_turn: 1,
            ..ToolLimits::default()
        },
    ));

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("write"),
        })
        .unwrap();
    let session = wait_for_error_and_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Interrupted)
            && provider_tool_items(&session.turns()[1]).len() == 1
            && provider_tool_items(&session.turns()[1])[0].status() == ToolItemStatus::Completed
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    let tools = provider_tool_items(&session.turns()[1]);
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].status(), ToolItemStatus::Completed);
    assert_eq!(
        fs::read_to_string(workspace.path().join("first.txt")).unwrap(),
        "written"
    );
    assert!(!workspace.path().join("second.txt").exists());
    assert!(!workspace.path().join("third.txt").exists());
}

#[tokio::test]
async fn invalid_set_mode_emits_error_and_keeps_current_mode() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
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
    let (runtime, session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task_with_modes(
        cmd_rx,
        event_tx,
        provider,
        settings,
        session,
        runtime,
        mode_registry(),
        "code".to_string(),
        InstructionSet::default(),
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        ToolLimits::default(),
    ));

    cmd_tx
        .send(Command::SetMode("missing".to_string()))
        .unwrap();
    wait_for_error(&mut event_rx, 500, |err| {
        err.contains("unsupported mode 'missing'")
    })
    .await;
    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("first"),
        })
        .unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| session.turns().len() == 2).await;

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
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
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
    let (runtime, session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task_with_modes(
        cmd_rx,
        event_tx,
        provider,
        settings,
        session,
        runtime,
        mode_registry(),
        "code".to_string(),
        InstructionSet::default(),
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        ToolLimits::default(),
    ));

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("first"),
        })
        .unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| {
        session
            .turns()
            .get(1)
            .and_then(assistant_turn_text)
            .as_deref()
            == Some("partial")
    })
    .await;
    cmd_tx.send(Command::SetMode("plan".to_string())).unwrap();
    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("second"),
        })
        .unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| session.turns().len() == 3).await;
    cmd_tx.send(Command::Cancel).unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| session.turns().len() == 4).await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        observations.system_contexts.lock().unwrap().as_slice(),
        &["code system\n".to_string(), "plan system\n".to_string()]
    );
}

#[tokio::test]
async fn new_session_keeps_current_runtime_mode_for_future_calls() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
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
    let (runtime, session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task_with_modes(
        cmd_rx,
        event_tx,
        provider,
        settings,
        session,
        runtime,
        mode_registry(),
        "code".to_string(),
        InstructionSet::default(),
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        ToolLimits::default(),
    ));

    cmd_tx.send(Command::SetMode("plan".to_string())).unwrap();
    cmd_tx.send(Command::NewSession).unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| session.turns().is_empty()).await;
    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("first"),
        })
        .unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| session.turns().len() == 2).await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        observations.system_contexts.lock().unwrap().as_slice(),
        &["plan system\n".to_string()]
    );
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
async fn resumed_startup_emits_cleaned_snapshot_before_restored_turn() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(vec![], ProviderObservations::default());
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (session, turn_id) = materializing_session(&["first", "second"]);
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
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("follow up"),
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
    session.create_pending_user_turn(UserMessage::new("saved"));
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
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("hello"),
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
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("hello"),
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
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("hello"),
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
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("hello"),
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
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("hello"),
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
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("read"),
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
            concurrent_tools: 1,
            ..ToolLimits::default()
        },
    ));

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("write repeatedly"),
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
            concurrent_tools: 1,
            ..ToolLimits::default()
        },
    ));

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("write repeatedly"),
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

#[tokio::test]
async fn switching_prepares_durable_pending_input_from_every_runtime_state() {
    for state in ["idle", "streaming", "startup"] {
        for text in ["saved", "saved @src/lib.rs"] {
            let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
            let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
            let observations = ProviderObservations::default();
            let scripts = match state {
                "streaming" => vec![StreamScript::Hanging(vec![ProviderEvent::TextDelta(
                    "working".into(),
                )])],
                "startup" => vec![StreamScript::BlockedStartup],
                _ => vec![],
            };
            let provider = ScriptedProvider::new(scripts, observations.clone());
            let dir = tempfile::tempdir().unwrap();
            let store = session_store(dir.path());
            let mut target = Session::default();
            target.create_pending_user_turn(UserMessage::new(text));
            store
                .write(&stored_record(target.clone(), Utc::now()))
                .unwrap();
            let (runtime, session) = start_runtime(store, StartupSessionMode::New);
            let handle = tokio::spawn(agent_task(
                cmd_rx,
                event_tx,
                provider,
                CallSettings::default(),
                session,
                runtime,
            ));
            if state != "idle" {
                cmd_tx
                    .send(Command::Enqueue {
                        submission_id: Uuid::new_v4(),
                        message: UserMessage::new("source"),
                    })
                    .unwrap();
                if state == "streaming" {
                    wait_for_snapshot(&mut event_rx, 2_000, |session| {
                        session.has_active_assistant_turn()
                    })
                    .await;
                } else {
                    tokio::time::timeout(std::time::Duration::from_secs(2), async {
                        while observations.session_ids.lock().unwrap().is_empty() {
                            tokio::task::yield_now().await;
                        }
                    })
                    .await
                    .unwrap();
                }
            }
            cmd_tx.send(Command::SwitchSession(target.id())).unwrap();
            wait_for_snapshot(&mut event_rx, 2_000, |session| {
                session.id() == target.id() && session.turns().iter().any(|turn| matches!(turn, Turn::Assistant(assistant) if assistant.status() == TurnStatus::Finalized))
            }).await;
            cmd_tx
                .send(Command::Enqueue {
                    submission_id: Uuid::new_v4(),
                    message: UserMessage::new("next"),
                })
                .unwrap();
            let completed = wait_for_snapshot(&mut event_rx, 2_000, |session| {
                session.turns().iter().filter(|turn| matches!(turn, Turn::Assistant(assistant) if assistant.status() == TurnStatus::Finalized)).count() == 2
            }).await;
            assert!(completed.validate().is_ok());
            {
                let prompts = observations.prompts.lock().unwrap();
                let target_prompt = &prompts[usize::from(state != "idle")];
                assert!(
                    target_prompt.iter().any(
                        |turn| matches!(turn, PromptTurn::User { content } if content == text)
                    )
                );
                assert_eq!(
                    target_prompt
                        .iter()
                        .filter(|turn| matches!(turn, PromptTurn::ToolOutput { .. }))
                        .count(),
                    usize::from(text.contains('@'))
                );
            }
            drop(cmd_tx);
            handle.await.unwrap().unwrap();
        }
    }
}

#[tokio::test]
async fn switching_to_pending_invalid_reference_restores_text_before_any_provider_call() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(vec![], observations.clone());
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let mut target = Session::default();
    let turn_id = target.create_pending_user_turn(UserMessage::new("use @../outside"));
    store
        .write(&stored_record(target.clone(), Utc::now()))
        .unwrap();
    let (runtime, session) = start_runtime(store.clone(), StartupSessionMode::New);
    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        provider,
        CallSettings::default(),
        session,
        runtime,
    ));
    cmd_tx.send(Command::SwitchSession(target.id())).unwrap();
    let cleaned = wait_for_snapshot(&mut event_rx, 2_000, |session| {
        session.id() == target.id() && session.turns().is_empty()
    })
    .await;
    let event = event_rx.recv().await.unwrap();
    let AgentEvent::UserTurnsRestored {
        turns, failures, ..
    } = event
    else {
        panic!("expected restoration")
    };
    assert_eq!(turns[0].turn_id, turn_id);
    assert_eq!(turns[0].items, ["use @../outside"]);
    assert_eq!(failures.len(), 1);
    assert!(observations.prompts.lock().unwrap().is_empty());
    assert_eq!(store.read(target.id()).unwrap().session, cleaned);
    drop(cmd_tx);
    handle.await.unwrap().unwrap();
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
    store
        .write(&stored_record(first.clone(), Utc::now()))
        .unwrap();
    store
        .write(&stored_record(
            second.clone(),
            Utc::now() + Duration::seconds(1),
        ))
        .unwrap();
    let settings = CallSettings::default();
    let (runtime, session) = start_runtime_with_settings(
        store,
        StartupSessionMode::Resume(first.id()),
        settings.clone(),
    );

    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    let _ = next_snapshot(&mut event_rx).await;
    cmd_tx.send(Command::SwitchSession(second.id())).unwrap();

    let session =
        wait_for_snapshot(&mut event_rx, 500, |session| session.id() == second.id()).await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(session.id(), second.id());
}

#[tokio::test]
async fn switching_sessions_emits_cleaned_snapshot_before_restored_turn() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(vec![], ProviderObservations::default());
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let current = finalized_session("current", "history");
    let (next, turn_id) = materializing_session(&["restore me"]);
    let next_id = next.id();
    store
        .write(&stored_record(current.clone(), Utc::now()))
        .unwrap();
    store
        .write(&stored_record(next, Utc::now() + Duration::seconds(1)))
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
    cmd_tx.send(Command::SwitchSession(next_id)).unwrap();
    let snapshot = next_snapshot(&mut event_rx).await;
    let restored = event_rx.recv().await.unwrap();

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(snapshot.id(), next_id);
    assert!(snapshot.turns().is_empty());
    assert_eq!(
        restored,
        AgentEvent::UserTurnsRestored {
            session_id: next_id,
            turns: vec![miso::agent::types::RestoredUserTurn {
                turn_id,
                items: vec!["restore me".to_string()]
            }],
            failures: vec![],
        }
    );
}

#[tokio::test]
async fn switching_sessions_while_streaming_persists_partial_output_before_loading_next() {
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
    let next_session = finalized_session("next", "history");
    store
        .write(&stored_record(next_session.clone(), Utc::now()))
        .unwrap();
    let settings = CallSettings::default();
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("current"),
        })
        .unwrap();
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

    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.id() == next_session.id()
    })
    .await;

    let persisted = store.read(current.id()).unwrap();

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(session.id(), next_session.id());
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
async fn switching_sessions_drains_old_tools_before_new_session_events_and_work() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let workspace = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Hanging(hanging_write_events(8)),
            StreamScript::Finite(vec![
                ProviderEvent::TextDelta("new session response".to_string()),
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
        ],
        ProviderObservations::default(),
    );
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let next_session = finalized_session("next", "history");
    store
        .write(&stored_record(next_session.clone(), Utc::now()))
        .unwrap();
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
            concurrent_tools: 1,
            ..ToolLimits::default()
        },
    ));

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("old work"),
        })
        .unwrap();
    let old = wait_for_snapshot(&mut event_rx, 500, |session| {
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
    cmd_tx
        .send(Command::SwitchSession(next_session.id()))
        .unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.id() == next_session.id()
    })
    .await;

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("new work"),
        })
        .unwrap();
    let completed = loop {
        match tokio::time::timeout(tokio::time::Duration::from_secs(2), event_rx.recv()).await {
            Ok(Some(AgentEvent::SessionSnapshot(session))) => {
                assert_eq!(session.id(), next_session.id());
                if session.turns().last().and_then(assistant_turn_status)
                    == Some(TurnStatus::Finalized)
                    && session
                        .turns()
                        .last()
                        .and_then(assistant_turn_text)
                        .as_deref()
                        == Some("new session response")
                {
                    break session;
                }
            }
            Ok(Some(
                AgentEvent::ApprovalBatch(_)
                | AgentEvent::ToolProgress { .. }
                | AgentEvent::Question(_),
            )) => {}
            Ok(Some(AgentEvent::ModeChanged(_))) => {}
            Ok(Some(
                AgentEvent::SubmissionAccepted { .. }
                | AgentEvent::UserTurnsRestored { .. }
                | AgentEvent::SubmissionFailed { .. },
            )) => {}
            Ok(Some(AgentEvent::Error(err))) => panic!("unexpected agent error: {err}"),
            Ok(Some(AgentEvent::SessionEvent { .. })) => {
                panic!("unexpected scoped event from legacy runner")
            }
            Ok(None) => panic!("event channel closed before new session completed"),
            Err(_) => panic!("timed out waiting for new session completion"),
        }
    };

    drop(cmd_tx);
    handle.await.unwrap().unwrap();

    assert!(provider_tools_are_terminal(
        &store.read(old.id()).unwrap().session,
        1,
        8
    ));
    assert_eq!(completed.id(), next_session.id());
}

#[tokio::test]
async fn new_session_while_streaming_drops_interrupted_work_and_emits_empty_snapshot() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(
        vec![StreamScript::Hanging(vec![ProviderEvent::TextDelta(
            "partial".to_string(),
        )])],
        ProviderObservations::default(),
    );
    let settings = CallSettings::with_model("gpt-streaming");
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
        session.turns().is_empty() && session.pending_user_turn_id().is_none()
    })
    .await;

    let persisted = store.read(old_id).unwrap();

    drop(cmd_tx);
    let _ = handle.await;

    assert_ne!(cleared.id(), old_id);
    assert_eq!(cleared.settings(), &old_settings);
    assert_eq!(
        assistant_turn_status(&persisted.session.turns()[1]),
        Some(TurnStatus::Interrupted)
    );
}

#[tokio::test]
async fn new_session_drains_old_tools_before_subsequent_tool_work() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let workspace = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Hanging(hanging_write_events(8)),
            StreamScript::Finite(vec![
                ProviderEvent::ToolCallStarted {
                    item_id: "new_write".to_string(),
                    call_id: "call_new_write".to_string(),
                    name: "write".to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "new_write".to_string(),
                    arguments: r#"{"path":"new.txt","content":"new session"}"#.to_string(),
                },
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
            StreamScript::Finite(vec![
                ProviderEvent::TextDelta("finished".to_string()),
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
        ],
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
            concurrent_tools: 1,
            ..ToolLimits::default()
        },
    ));

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("old work"),
        })
        .unwrap();
    let old = wait_for_snapshot(&mut event_rx, 500, |session| {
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
    cmd_tx.send(Command::NewSession).unwrap();
    let fresh = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.id() != old.id() && session.turns().is_empty()
    })
    .await;

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("new work"),
        })
        .unwrap();
    let completed = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.id() == fresh.id()
            && session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
            && provider_tool_items(&session.turns()[1])
                .first()
                .is_some_and(|tool| tool.status() == ToolItemStatus::Completed)
    })
    .await;

    drop(cmd_tx);
    handle.await.unwrap().unwrap();

    assert!(provider_tools_are_terminal(
        &store.read(old.id()).unwrap().session,
        1,
        8
    ));
    assert_eq!(provider_tool_items(&completed.turns()[1]).len(), 1);
    assert_eq!(
        fs::read_to_string(workspace.path().join("new.txt")).unwrap(),
        "new session"
    );
}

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

#[tokio::test]
async fn registered_runtime_tool_persists_continues_and_replays_after_removal() {
    use miso::tool::{
        GateRequest, Tool, ToolContext, ToolDefinition, ToolEligibility, ToolError, ToolOutput,
        ToolRegistry, ToolScope,
    };
    struct RuntimeTool {
        definition: ToolDefinition,
        executions: Arc<std::sync::atomic::AtomicUsize>,
    }
    #[async_trait::async_trait]
    impl Tool for RuntimeTool {
        fn definition(&self) -> &ToolDefinition {
            &self.definition
        }
        async fn execute(
            &self,
            arguments: serde_json::Value,
            mut context: ToolContext,
        ) -> Result<ToolOutput, ToolError> {
            context.permission(GateRequest::new(arguments)).await?;
            self.executions
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok("runtime result".into())
        }
    }
    let root = tempfile::tempdir().unwrap();
    let store = session_store(root.path());
    let (runtime, session) = start_runtime(store.clone(), StartupSessionMode::New);
    let session_id = session.id();
    let executions = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut registry = ToolRegistry::default();
    registry
        .register(Arc::new(RuntimeTool {
            definition: ToolDefinition {
                name: "runtime_lookup".into(),
                description: "lookup".into(),
                parameters: serde_json::json!({"type":"object"}),
                eligibility: ToolEligibility::AllModes,
                scope: ToolScope::AllSessions,
            },
            executions: executions.clone(),
        }))
        .unwrap();
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Finite(vec![
                ProviderEvent::ToolCallStarted {
                    item_id: "runtime_item".into(),
                    call_id: "runtime_call".into(),
                    name: "runtime_lookup".into(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "runtime_item".into(),
                    arguments: "{}".into(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "runtime_item".into(),
                    arguments: "{}".into(),
                },
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
            StreamScript::Finite(vec![ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            }]),
        ],
        observations.clone(),
    );
    let (commands, command_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut events) = tokio::sync::mpsc::channel(64);
    let task = tokio::spawn(miso::agent::loop_task::agent_task_with_modes_and_tools(
        command_rx,
        event_tx,
        provider,
        CallSettings::default(),
        session,
        runtime,
        PromptModeRegistry::built_in(),
        "code".into(),
        InstructionSet::default(),
        Arc::new(registry),
        ToolLimits::default(),
    ));
    commands
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("lookup"),
        })
        .unwrap();
    wait_for_snapshot(&mut events, 2000, |session| {
        session
            .turns()
            .iter()
            .flat_map(provider_tool_items)
            .any(|tool| {
                tool.name() == "runtime_lookup" && tool.status() == ToolItemStatus::Completed
            })
    })
    .await;
    wait_for_snapshot(&mut events, 2000, |session| {
        !session.has_active_assistant_turn()
    })
    .await;
    let continuation = observations.prompts.lock().unwrap()[1].clone();
    assert!(continuation.iter().any(|turn| matches!(turn,
        PromptTurn::ToolOutput { call_id, output } if call_id == "runtime_call" && output.contains("runtime result")
    )));
    assert_eq!(executions.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(
        observations.tool_names.lock().unwrap()[0],
        ["runtime_lookup"]
    );
    commands.send(Command::Shutdown).unwrap();
    while events.recv().await.is_some() {}
    task.await.unwrap().unwrap();
    let stored = store.read(session_id).unwrap().session;
    assert_eq!(
        stored.turns().iter().flat_map(provider_tool_items).count(),
        1
    );
    let (runtime, recovered) = start_runtime(store, StartupSessionMode::Resume(session_id));
    assert_eq!(recovered.turns(), stored.turns());
    let replay = ProviderObservations::default();
    let provider = ScriptedProvider::new(vec![StreamScript::Hanging(vec![])], replay.clone());
    let (commands, command_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut events) = tokio::sync::mpsc::channel(64);
    let task = tokio::spawn(miso::agent::loop_task::agent_task_with_modes_and_tools(
        command_rx,
        event_tx,
        provider,
        CallSettings::default(),
        recovered,
        runtime,
        PromptModeRegistry::built_in(),
        "code".into(),
        InstructionSet::default(),
        Arc::new(ToolRegistry::default()),
        ToolLimits::default(),
    ));
    commands
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("continue"),
        })
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while replay.prompts.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(replay.tool_names.lock().unwrap()[0].is_empty());
    let replayed = replay.prompts.lock().unwrap()[0].clone();
    for turn in continuation.iter().filter(|turn| {
        matches!(
            turn,
            PromptTurn::ToolCall { .. } | PromptTurn::ToolOutput { .. }
        )
    }) {
        assert!(replayed.contains(turn));
    }
    assert_eq!(executions.load(std::sync::atomic::Ordering::SeqCst), 1);
    commands.send(Command::Shutdown).unwrap();
    while events.recv().await.is_some() {}
    task.await.unwrap().unwrap();
}

#[tokio::test]
async fn generic_approval_batch_waits_for_all_gates_without_blocking_ready_work() {
    use miso::tool::{
        GateRequest, Tool, ToolApproval, ToolContext, ToolDefinition, ToolEligibility, ToolError,
        ToolOutput, ToolRegistry, ToolScope,
    };
    use serde_json::json;
    struct RuntimeAction {
        definition: ToolDefinition,
        last_gate: Arc<Notify>,
        finish_ready: Arc<Notify>,
        executions: Arc<Mutex<Vec<u64>>>,
    }
    #[async_trait::async_trait]
    impl Tool for RuntimeAction {
        fn definition(&self) -> &ToolDefinition {
            &self.definition
        }
        async fn execute(
            &self,
            mut arguments: serde_json::Value,
            mut context: ToolContext,
        ) -> Result<ToolOutput, ToolError> {
            let index = arguments["index"].as_u64().unwrap();
            if index == 2 {
                self.last_gate.notified().await;
            }
            if index == 4 {
                return Err(ToolError::failure("runtime_validation", "invalid request"));
            }
            arguments["canonical"] = json!(true);
            let mut gate = GateRequest::new(arguments);
            gate.exclusive_resource = Some(PathBuf::from("shared-runtime-resource"));
            if index < 3 {
                gate.approval = Some(ToolApproval {
                    title: format!("Review action {index}"),
                    details: json!({"index":index}),
                });
            }
            context.permission(gate).await?;
            self.executions.lock().unwrap().push(index);
            if index == 3 {
                context.report_progress("ready work started".into());
                self.finish_ready.notified().await;
            }
            Ok(ToolOutput {
                text: format!("action {index}"),
                data: Some(Box::new(json!({"value": index}))),
                ui: Some(Box::new(json!({"private_presentation":"ui-only"}))),
                ..ToolOutput::default()
            })
        }
    }
    for deny_all in [false, true] {
        let state = tempfile::tempdir().unwrap();
        let store = session_store(state.path());
        let (runtime, session) = start_runtime(store.clone(), StartupSessionMode::New);
        let last_gate = Arc::new(Notify::new());
        let finish_ready = Arc::new(Notify::new());
        let executions = Arc::new(Mutex::new(Vec::new()));
        let mut registry = ToolRegistry::default();
        registry
            .register(Arc::new(RuntimeAction {
                definition: ToolDefinition {
                    name: "runtime_action".into(),
                    description: "runtime approval".into(),
                    parameters: json!({"type":"object","required":["index"]}),
                    eligibility: ToolEligibility::AllModes,
                    scope: ToolScope::AllSessions,
                },
                last_gate: last_gate.clone(),
                finish_ready: finish_ready.clone(),
                executions: executions.clone(),
            }))
            .unwrap();
        let mut provider_events = Vec::new();
        for index in 0..5 {
            provider_events.push(ProviderEvent::ToolCallStarted {
                item_id: format!("item_{index}"),
                call_id: format!("call_{index}"),
                name: "runtime_action".into(),
            });
            provider_events.push(ProviderEvent::ToolCallArgumentsDone {
                item_id: format!("item_{index}"),
                arguments: json!({"index":index}).to_string(),
            });
        }
        provider_events.push(ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        });
        let observations = ProviderObservations::default();
        let provider = ScriptedProvider::new(
            vec![
                StreamScript::Finite(provider_events),
                StreamScript::Finite(vec![
                    ProviderEvent::TextDelta("continued".into()),
                    ProviderEvent::Done {
                        stop_reason: StopReason::EndTurn,
                    },
                ]),
            ],
            observations.clone(),
        );
        let (commands, command_rx) = tokio::sync::mpsc::unbounded_channel();
        let (event_tx, mut events) = tokio::sync::mpsc::channel(64);
        let task = tokio::spawn(miso::agent::loop_task::agent_task_with_modes_and_tools(
            command_rx,
            event_tx,
            provider,
            CallSettings::default(),
            session,
            runtime,
            PromptModeRegistry::built_in(),
            "code".into(),
            InstructionSet::default(),
            Arc::new(registry),
            ToolLimits {
                concurrent_tools: 1,
                ..ToolLimits::default()
            },
        ));
        commands
            .send(Command::Enqueue {
                submission_id: Uuid::new_v4(),
                message: UserMessage::new("run actions"),
            })
            .unwrap();
        loop {
            let event = tokio::time::timeout(std::time::Duration::from_secs(5), events.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(
                !matches!(event, AgentEvent::ApprovalBatch(Some(_))),
                "batch formed before the last gate"
            );
            if matches!(event, AgentEvent::ToolProgress { progress, .. } if progress.text == "ready work started")
            {
                break;
            }
        }
        assert_eq!(*executions.lock().unwrap(), [3]);
        last_gate.notify_one();
        let batch = wait_for_approval_batch(&mut events).await;
        assert_eq!(batch.calls.len(), 3);
        for (index, call) in batch.calls.iter().enumerate() {
            assert_eq!(call.request.details["index"], index);
            commands
                .send(Command::ToolApproval {
                    tool_item_id: call.tool_item_id,
                    approved: !deny_all && index != 1,
                })
                .unwrap();
        }
        wait_for_snapshot(&mut events, 5000, |session| {
            batch.calls.iter().all(|call| {
                matches!(
                    session.tool_item_status(call.tool_item_id),
                    Some(ToolItemStatus::Approved | ToolItemStatus::Denied)
                )
            })
        })
        .await;
        assert_eq!(*executions.lock().unwrap(), [3]);
        finish_ready.notify_one();
        wait_for_snapshot(&mut events, 5000, |session| {
            provider_tool_items(&session.turns()[1]).iter().any(|tool| {
                tool.call_id() == Some("call_3") && tool.status() == ToolItemStatus::Completed
            })
        })
        .await;
        let early_continuation =
            tokio::time::timeout(std::time::Duration::from_millis(100), async {
                while let Some(event) = events.recv().await {
                    if let AgentEvent::SessionSnapshot(session) = event
                        && session.turns().get(1).and_then(assistant_turn_status)
                            == Some(TurnStatus::Finalized)
                    {
                        return;
                    }
                }
            })
            .await;
        assert!(
            early_continuation.is_err(),
            "continuation bypassed explicit batch confirmation"
        );
        commands.send(Command::ExecuteApprovedTools).unwrap();
        let finished = wait_for_snapshot(&mut events, 5000, |session| {
            session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
        })
        .await;
        assert_eq!(store.read(finished.id()).unwrap().session, finished);
        let tools = provider_tool_items(&finished.turns()[1]);
        assert_eq!(tools[1].status(), ToolItemStatus::Denied);
        assert_eq!(
            tools[4].result().unwrap().code.as_deref(),
            Some("runtime_validation")
        );
        let mut executed = executions.lock().unwrap().clone();
        executed.sort_unstable();
        assert_eq!(executed, if deny_all { vec![3] } else { vec![0, 2, 3] });
        let prompts = observations.prompts.lock().unwrap().clone();
        assert_eq!(prompts.len(), 2);
        assert!(prompts[1].iter().all(
        |turn| !matches!(turn, PromptTurn::ToolOutput { output, .. } if output.contains("ui-only"))
    ));
        commands.send(Command::Shutdown).unwrap();
        while events.recv().await.is_some() {}
        task.await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn both_read_origins_refresh_contents_and_source_hash_after_shell_mutation() {
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    fs::write(workspace.path().join("context.txt"), "before").unwrap();
    let store = session_store(state.path());
    let mut agent = ShellTestAgent::start(
        &store,
        workspace.path(),
        StartupSessionMode::New,
        vec![
            shell_calls(&[("mutate", "printf after > context.txt")]),
            StreamScript::Finite(vec![
                ProviderEvent::ToolCallStarted {
                    item_id: "read".into(),
                    call_id: "call_read".into(),
                    name: "read".into(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "read".into(),
                    arguments: r#"{"path":"context.txt"}"#.into(),
                },
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
        ],
    );
    agent
        .commands
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("change @context.txt"),
        })
        .unwrap();
    let batch = wait_for_approval_batch(&mut agent.events).await;
    agent
        .commands
        .send(Command::ToolApproval {
            tool_item_id: batch.calls[0].tool_item_id,
            approved: true,
        })
        .unwrap();
    agent.commands.send(Command::ExecuteApprovedTools).unwrap();
    let first = wait_for_snapshot(&mut agent.events, 5000, |session| {
        session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
    })
    .await;
    let Turn::User(user) = &first.turns()[0] else {
        panic!("expected user");
    };
    let before = user.tool_items()[0]
        .result()
        .unwrap()
        .output
        .as_ref()
        .unwrap();
    let tools = provider_tool_items(&first.turns()[1]);
    let after = tools[1].result().unwrap().output.as_ref().unwrap();
    assert_eq!(before.text, "1: before");
    assert_eq!(after.text, "1: after");
    assert!(before.source_sha256.is_some());
    assert!(after.source_sha256.is_some());
    assert_ne!(before.source_sha256, after.source_sha256);
    agent
        .commands
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("read again @context.txt"),
        })
        .unwrap();
    let second = wait_for_snapshot(&mut agent.events, 5000, |session| {
        session.turns().get(3).and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
    })
    .await;
    let Turn::User(user) = &second.turns()[2] else {
        panic!("expected user");
    };
    assert_eq!(
        user.tool_items()[0]
            .result()
            .unwrap()
            .output
            .as_ref()
            .unwrap(),
        after
    );
    assert_eq!(store.read(second.id()).unwrap().session, second);
    agent.shutdown().await;
}

fn question_calls(count: usize, hanging: bool) -> StreamScript {
    let mut events = Vec::new();
    for index in 0..count {
        let item_id = format!("question_{index}");
        events.push(ProviderEvent::ToolCallStarted {
            item_id: item_id.clone(),
            call_id: format!("call_question_{index}"),
            name: "question".into(),
        });
        events.push(ProviderEvent::ToolCallArgumentsDone { item_id, arguments: serde_json::json!({"questions":[{"id":"q", "question":"Choose?", "options":[{"label":"Rust"}]}]}).to_string() });
    }
    if hanging {
        StreamScript::Hanging(events)
    } else {
        events.push(ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        });
        StreamScript::Finite(events)
    }
}

async fn next_question_event(
    events: &mut tokio::sync::mpsc::Receiver<AgentEvent>,
) -> miso::agent::protocol::QuestionEvent {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            match events.recv().await {
                Some(AgentEvent::Question(event)) => return event,
                Some(AgentEvent::Error(error)) => panic!("unexpected agent error: {error}"),
                Some(_) => {}
                None => panic!("agent disconnected before question event"),
            }
        }
    })
    .await
    .expect("question event timed out")
}

#[tokio::test]
async fn question_queues_correlates_and_continues_after_durable_answers() {
    use miso::agent::protocol::{QuestionEvent, QuestionId, QuestionResponse};
    use miso::agent::question::QuestionReply;
    let root = tempfile::tempdir().unwrap();
    let store = session_store(root.path());
    let mut agent = ShellTestAgent::start(
        &store,
        root.path(),
        StartupSessionMode::New,
        vec![
            question_calls(2, false),
            StreamScript::Finite(vec![
                ProviderEvent::TextDelta("done".into()),
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
        ],
    );
    agent
        .commands
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("ask"),
        })
        .unwrap();
    let QuestionEvent::Presented { id: first, .. } = next_question_event(&mut agent.events).await
    else {
        panic!("expected question")
    };
    // Neither a mismatched Session nor malformed coverage can consume the waiter.
    for response in [
        QuestionResponse {
            id: QuestionId {
                session_id: Uuid::new_v4(),
                ..first
            },
            reply: QuestionReply::Declined {},
        },
        QuestionResponse {
            id: first,
            reply: QuestionReply::Answered {
                answers: Default::default(),
            },
        },
    ] {
        let id = response.id;
        agent
            .commands
            .send(Command::QuestionResponse(response))
            .unwrap();
        assert!(
            matches!(next_question_event(&mut agent.events).await, QuestionEvent::Failed { id: actual, .. } if actual == id)
        );
    }
    agent
        .commands
        .send(Command::QuestionResponse(QuestionResponse {
            id: first,
            reply: QuestionReply::Declined {},
        }))
        .unwrap();
    assert_eq!(
        next_question_event(&mut agent.events).await,
        QuestionEvent::Completed { id: first }
    );
    let saved = store.read(first.session_id).unwrap().session;
    assert_eq!(
        saved
            .provider_tool_item(first.tool_item_id)
            .unwrap()
            .result()
            .unwrap()
            .output
            .as_ref()
            .unwrap()
            .data
            .as_deref()
            .unwrap(),
        &serde_json::json!({"outcome":"declined"})
    );
    let QuestionEvent::Presented { id: second, .. } = next_question_event(&mut agent.events).await
    else {
        panic!("expected next question")
    };
    assert_ne!(first, second);
    agent
        .commands
        .send(Command::QuestionResponse(QuestionResponse {
            id: first,
            reply: QuestionReply::Declined {},
        }))
        .unwrap();
    assert!(
        matches!(next_question_event(&mut agent.events).await, QuestionEvent::Failed { id, .. } if id == first)
    );
    agent.commands.send(Command::QuestionResponse(QuestionResponse { id: second, reply: serde_json::from_value(serde_json::json!({"outcome":"answered", "answers":{"q":{"kind":"option", "option_index":0, "note":" keep "}}})).unwrap() })).unwrap();
    assert_eq!(
        next_question_event(&mut agent.events).await,
        QuestionEvent::Completed { id: second }
    );
    let finished = wait_for_snapshot(&mut agent.events, 5000, |s| {
        !s.is_in_flight() && s.turns().len() == 2 && !s.has_open_tool_item()
    })
    .await;
    assert_eq!(finished.turns().len(), 2);
    assert_eq!(agent.observations.prompts.lock().unwrap().len(), 2);
    agent.shutdown().await;
}

#[tokio::test]
async fn question_reply_is_processed_while_provider_stream_remains_open() {
    use miso::agent::protocol::{QuestionEvent, QuestionResponse};
    use miso::agent::question::QuestionReply;
    let root = tempfile::tempdir().unwrap();
    let store = session_store(root.path());
    let mut agent = ShellTestAgent::start(
        &store,
        root.path(),
        StartupSessionMode::New,
        vec![question_calls(1, true)],
    );
    agent
        .commands
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("ask"),
        })
        .unwrap();
    let QuestionEvent::Presented { id, .. } = next_question_event(&mut agent.events).await else {
        panic!("expected question")
    };
    agent
        .commands
        .send(Command::QuestionResponse(QuestionResponse {
            id,
            reply: QuestionReply::Declined {},
        }))
        .unwrap();
    assert_eq!(
        next_question_event(&mut agent.events).await,
        QuestionEvent::Completed { id }
    );
    assert_eq!(agent.observations.prompts.lock().unwrap().len(), 1);
    agent.shutdown().await;
}

#[tokio::test]
async fn question_runtime_cancellation_withdraws_without_declining() {
    use miso::agent::protocol::QuestionEvent;
    let root = tempfile::tempdir().unwrap();
    let store = session_store(root.path());
    let mut agent = ShellTestAgent::start(
        &store,
        root.path(),
        StartupSessionMode::New,
        vec![question_calls(2, true)],
    );
    agent
        .commands
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("ask"),
        })
        .unwrap();
    let QuestionEvent::Presented { id, .. } = next_question_event(&mut agent.events).await else {
        panic!("expected question")
    };
    agent.commands.send(Command::Cancel).unwrap();
    assert_eq!(
        next_question_event(&mut agent.events).await,
        QuestionEvent::Withdrawn { id }
    );
    let saved = store.read(id.session_id).unwrap().session;
    assert_eq!(
        saved.tool_item_status(id.tool_item_id),
        Some(ToolItemStatus::Interrupted)
    );
    assert_eq!(agent.observations.prompts.lock().unwrap().len(), 1);
    agent.shutdown().await;
}

#[tokio::test]
async fn question_persistence_retries_before_acknowledging_and_continuing_once() {
    use miso::agent::protocol::{QuestionEvent, QuestionResponse};
    let root = tempfile::tempdir().unwrap();
    let store = session_store(root.path());
    let mut agent = ShellTestAgent::start(
        &store,
        root.path(),
        StartupSessionMode::New,
        vec![
            question_calls(1, false),
            StreamScript::Finite(vec![ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            }]),
        ],
    );
    agent
        .commands
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("ask"),
        })
        .unwrap();
    let QuestionEvent::Presented { id, .. } = next_question_event(&mut agent.events).await else {
        panic!("expected question")
    };
    // Block only the session store so the completed answer must remain in memory.
    let directory = store
        .session_path(id.session_id)
        .parent()
        .unwrap()
        .to_path_buf();
    let backup = directory.with_extension("backup");
    fs::rename(&directory, &backup).unwrap();
    fs::write(&directory, "unavailable").unwrap();
    let expected = serde_json::json!({"outcome":"answered", "answers": {
        "q":{"kind":"option", "option_index":0, "label":"Rust", "note":"keep café"}
    }});
    agent
        .commands
        .send(Command::QuestionResponse(QuestionResponse {
            id,
            reply: serde_json::from_value(serde_json::json!({"outcome":"answered", "answers": {
                "q":{"kind":"option", "option_index":0, "note":" keep café "}
            }}))
            .unwrap(),
        }))
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            match agent.events.recv().await.expect("agent disconnected") {
                AgentEvent::Error(error) => {
                    assert!(error.to_string().contains("session persistence failed"));
                    break;
                }
                AgentEvent::Question(event) => panic!("question settled before saving: {event:?}"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    // Wait through a retry and check that no success or repeated error is published.
    let while_blocked =
        tokio::time::timeout(std::time::Duration::from_millis(1100), agent.events.recv()).await;
    let retained = !agent.task.is_finished();
    let calls_before_recovery = agent.observations.prompts.lock().unwrap().len();
    fs::remove_file(&directory).unwrap();
    fs::rename(&backup, &directory).unwrap();
    assert!(
        while_blocked.is_err(),
        "unexpected event while save was blocked: {while_blocked:?}"
    );
    assert!(retained, "agent discarded the completed answer");
    assert_eq!(calls_before_recovery, 1);
    assert_eq!(
        next_question_event(&mut agent.events).await,
        QuestionEvent::Completed { id }
    );
    let saved = store.read(id.session_id).unwrap().session;
    assert_eq!(
        saved
            .provider_tool_item(id.tool_item_id)
            .unwrap()
            .result()
            .unwrap()
            .output
            .as_ref()
            .unwrap()
            .data
            .as_deref(),
        Some(&expected)
    );
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            match agent.events.recv().await.expect("agent disconnected") {
                AgentEvent::SessionSnapshot(session)
                    if session.turns().get(1).and_then(assistant_turn_status)
                        == Some(TurnStatus::Finalized) =>
                {
                    break;
                }
                AgentEvent::Question(event) => panic!("duplicate question event: {event:?}"),
                AgentEvent::Error(error) => panic!("unexpected error: {error}"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    let prompts = agent.observations.prompts.lock().unwrap().clone();
    assert_eq!(prompts.len(), 2);
    let outputs: Vec<_> = prompts[1]
        .iter()
        .filter_map(|turn| match turn {
            PromptTurn::ToolOutput { call_id, output } if call_id == "call_question_0" => {
                Some(output)
            }
            _ => None,
        })
        .collect();
    assert_eq!(outputs.len(), 1);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(outputs[0]).unwrap(),
        expected
    );
    agent.commands.send(Command::Shutdown).unwrap();
    while let Some(event) =
        tokio::time::timeout(std::time::Duration::from_secs(5), agent.events.recv())
            .await
            .unwrap()
    {
        assert!(
            !matches!(event, AgentEvent::Question(_)),
            "question reopened or completed twice"
        );
    }
    agent.task.await.unwrap().unwrap();
}

#[tokio::test]
async fn question_progresses_with_one_slot_and_exhausted_capacity() {
    use miso::agent::protocol::{QuestionEvent, QuestionResponse};
    use miso::agent::question::QuestionReply;
    for concurrent_tools in [1, 2] {
        let root = tempfile::tempdir().unwrap();
        let store = session_store(root.path());
        let mut agent = ShellTestAgent::start_with_limits(
            &store,
            root.path(),
            StartupSessionMode::New,
            vec![
                question_calls(3, false),
                StreamScript::Finite(vec![ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                }]),
            ],
            ToolLimits {
                concurrent_tools,
                ..ToolLimits::default()
            },
        );
        agent
            .commands
            .send(Command::Enqueue {
                submission_id: Uuid::new_v4(),
                message: UserMessage::new("ask"),
            })
            .unwrap();
        for _ in 0..3 {
            let QuestionEvent::Presented { id, .. } = next_question_event(&mut agent.events).await
            else {
                panic!("expected question")
            };
            assert_eq!(agent.observations.prompts.lock().unwrap().len(), 1);
            agent
                .commands
                .send(Command::QuestionResponse(QuestionResponse {
                    id,
                    reply: QuestionReply::Declined {},
                }))
                .unwrap();
            assert_eq!(
                next_question_event(&mut agent.events).await,
                QuestionEvent::Completed { id }
            );
        }
        wait_for_snapshot(&mut agent.events, 5000, |s| {
            !s.is_in_flight() && s.turns().len() == 2
        })
        .await;
        assert_eq!(agent.observations.prompts.lock().unwrap().len(), 2);
        agent.shutdown().await;
    }
}

#[tokio::test]
async fn question_does_not_block_independent_tools_or_provider_events() {
    use miso::agent::protocol::QuestionEvent;
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("context.txt"), "context").unwrap();
    let store = session_store(root.path());
    let StreamScript::Hanging(mut events) = question_calls(1, true) else {
        unreachable!()
    };
    events.extend([
        ProviderEvent::ToolCallStarted {
            item_id: "read_1".into(),
            call_id: "call_read_1".into(),
            name: "read".into(),
        },
        ProviderEvent::ToolCallArgumentsDone {
            item_id: "read_1".into(),
            arguments: serde_json::json!({"path":"context.txt"}).to_string(),
        },
        ProviderEvent::TextDelta("still streaming".into()),
    ]);
    let mut agent = ShellTestAgent::start_with_limits(
        &store,
        root.path(),
        StartupSessionMode::New,
        vec![StreamScript::Hanging(events)],
        ToolLimits {
            concurrent_tools: 2,
            ..ToolLimits::default()
        },
    );
    agent
        .commands
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("ask"),
        })
        .unwrap();
    let QuestionEvent::Presented { id, .. } = next_question_event(&mut agent.events).await else {
        panic!("expected question")
    };
    let mut saved = store.read(id.session_id).unwrap().session;
    if !saved
        .turns()
        .iter()
        .flat_map(provider_tool_items)
        .any(|tool| tool.name() == "read" && tool.status() == ToolItemStatus::Completed)
    {
        saved = wait_for_snapshot(&mut agent.events, 5000, |s| {
            s.turns()
                .iter()
                .flat_map(provider_tool_items)
                .any(|tool| tool.name() == "read" && tool.status() == ToolItemStatus::Completed)
        })
        .await;
    }
    assert_eq!(
        saved.tool_item_status(id.tool_item_id),
        Some(ToolItemStatus::Running)
    );
    assert!(
        serde_json::to_string(&saved)
            .unwrap()
            .contains("still streaming")
    );
    agent.shutdown().await;
}

#[tokio::test]
async fn question_session_changes_withdraw_and_reject_late_replies() {
    use miso::agent::protocol::{QuestionEvent, QuestionResponse};
    use miso::agent::question::QuestionReply;
    for switch in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let store = session_store(root.path());
        let replacement = finalized_session("other", "done");
        store
            .write(&stored_record(replacement.clone(), Utc::now()))
            .unwrap();
        let mut agent = ShellTestAgent::start(
            &store,
            root.path(),
            StartupSessionMode::New,
            vec![question_calls(2, true)],
        );
        agent
            .commands
            .send(Command::Enqueue {
                submission_id: Uuid::new_v4(),
                message: UserMessage::new("ask"),
            })
            .unwrap();
        let QuestionEvent::Presented { id, .. } = next_question_event(&mut agent.events).await
        else {
            panic!("expected question")
        };
        agent
            .commands
            .send(if switch {
                Command::SwitchSession(replacement.id())
            } else {
                Command::NewSession
            })
            .unwrap();
        assert_eq!(
            next_question_event(&mut agent.events).await,
            QuestionEvent::Withdrawn { id }
        );
        agent
            .commands
            .send(Command::QuestionResponse(QuestionResponse {
                id,
                reply: QuestionReply::Declined {},
            }))
            .unwrap();
        assert!(
            matches!(next_question_event(&mut agent.events).await, QuestionEvent::Failed { id: actual, .. } if actual == id)
        );
        assert_eq!(
            store
                .read(id.session_id)
                .unwrap()
                .session
                .tool_item_status(id.tool_item_id),
            Some(ToolItemStatus::Interrupted)
        );
        assert_eq!(store.read(replacement.id()).unwrap().session, replacement);
        agent.shutdown().await;
    }
}

#[tokio::test]
async fn question_shutdown_and_channel_closure_release_all_calls() {
    use miso::agent::protocol::QuestionEvent;
    for closure in ["shutdown", "commands", "events"] {
        let root = tempfile::tempdir().unwrap();
        let store = session_store(root.path());
        let mut agent = ShellTestAgent::start(
            &store,
            root.path(),
            StartupSessionMode::New,
            vec![question_calls(2, true)],
        );
        agent
            .commands
            .send(Command::Enqueue {
                submission_id: Uuid::new_v4(),
                message: UserMessage::new("ask"),
            })
            .unwrap();
        let QuestionEvent::Presented { id, .. } = next_question_event(&mut agent.events).await
        else {
            panic!("expected question")
        };
        match closure {
            "shutdown" => agent.commands.send(Command::Shutdown).unwrap(),
            "commands" => drop(agent.commands),
            _ => agent.events.close(),
        }
        if closure != "events" {
            assert_eq!(
                next_question_event(&mut agent.events).await,
                QuestionEvent::Withdrawn { id }
            );
        }
        tokio::time::timeout(std::time::Duration::from_secs(5), agent.task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let saved = store.read(id.session_id).unwrap().session;
        assert_eq!(
            saved.tool_item_status(id.tool_item_id),
            Some(ToolItemStatus::Interrupted)
        );
        assert!(!saved.has_open_tool_item());
    }
}

#[tokio::test]
async fn question_provider_failure_withdraws_the_live_questionnaire() {
    use miso::agent::protocol::QuestionEvent;
    let root = tempfile::tempdir().unwrap();
    let store = session_store(root.path());
    let release = Arc::new(Notify::new());
    let StreamScript::Hanging(events) = question_calls(2, true) else {
        unreachable!()
    };
    let mut agent = ShellTestAgent::start(
        &store,
        root.path(),
        StartupSessionMode::New,
        vec![StreamScript::Gated(
            events,
            release.clone(),
            ProviderEvent::Error(ProviderError::Internal("provider failed".into())),
        )],
    );
    agent
        .commands
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("ask"),
        })
        .unwrap();
    let QuestionEvent::Presented { id, .. } = next_question_event(&mut agent.events).await else {
        panic!("expected question")
    };
    release.notify_one();
    let mut failed = false;
    loop {
        match tokio::time::timeout(std::time::Duration::from_secs(5), agent.events.recv())
            .await
            .unwrap()
            .unwrap()
        {
            AgentEvent::Error(_) => failed = true,
            AgentEvent::Question(event) => {
                assert_eq!(event, QuestionEvent::Withdrawn { id });
                break;
            }
            _ => {}
        }
    }
    assert!(failed);
    assert_eq!(
        store
            .read(id.session_id)
            .unwrap()
            .session
            .tool_item_status(id.tool_item_id),
        Some(ToolItemStatus::Interrupted)
    );
    agent.shutdown().await;
}

#[tokio::test]
async fn question_respects_common_argument_limits() {
    let root = tempfile::tempdir().unwrap();
    let store = session_store(root.path());
    let mut agent = ShellTestAgent::start_with_limits(
        &store,
        root.path(),
        StartupSessionMode::New,
        vec![question_calls(1, true)],
        ToolLimits {
            arguments_bytes: 1,
            ..ToolLimits::default()
        },
    );
    agent
        .commands
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("ask"),
        })
        .unwrap();
    let snapshot = wait_for_snapshot(&mut agent.events, 5000, |session| {
        session
            .turns()
            .iter()
            .flat_map(provider_tool_items)
            .any(|tool| tool.name() == "question" && tool.status() == ToolItemStatus::Failed)
    })
    .await;
    let tool = snapshot
        .turns()
        .iter()
        .flat_map(provider_tool_items)
        .find(|tool| tool.name() == "question")
        .unwrap();
    assert_eq!(
        tool.result().unwrap().code.as_deref(),
        Some("invalid_arguments")
    );
    agent.shutdown().await;
}

#[tokio::test]
async fn question_supports_injected_custom_registry_in_custom_mode() {
    use miso::agent::protocol::{QuestionEvent, QuestionResponse};
    use miso::agent::question::{QuestionClient, QuestionReply};
    use miso::agent::tools::question::QuestionTool;
    let root = tempfile::tempdir().unwrap();
    let store = session_store(root.path());
    let (runtime, session) = start_runtime(store, StartupSessionMode::New);
    let (client, requests) = QuestionClient::channel();
    let mut registry = miso::tool::ToolRegistry::default();
    registry
        .register(Arc::new(QuestionTool::new(client)))
        .unwrap();
    let (commands, command_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut events) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let task = tokio::spawn(
        miso::agent::loop_task::agent_task_with_modes_and_question_tools(
            command_rx,
            event_tx,
            ScriptedProvider::new(vec![question_calls(1, true)], observations.clone()),
            CallSettings::default(),
            session,
            runtime,
            PromptModeRegistry::with_configured(vec![
                PromptMode::new("custom", "Custom", "custom instructions").unwrap(),
            ]),
            "custom".into(),
            InstructionSet::default(),
            Arc::new(registry),
            ToolLimits::default(),
            Some(requests),
        ),
    );
    commands
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("ask"),
        })
        .unwrap();
    let QuestionEvent::Presented { id, .. } = next_question_event(&mut events).await else {
        panic!("expected question")
    };
    assert_eq!(
        observations.tool_names.lock().unwrap().as_slice(),
        &[vec!["question"]]
    );
    commands
        .send(Command::QuestionResponse(QuestionResponse {
            id,
            reply: QuestionReply::Declined {},
        }))
        .unwrap();
    assert_eq!(
        next_question_event(&mut events).await,
        QuestionEvent::Completed { id }
    );
    commands.send(Command::Shutdown).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn question_complete_results_continue_once_and_replay_without_registration() {
    use miso::agent::protocol::{QuestionEvent, QuestionResponse};
    for declined in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let store = session_store(root.path());
        let request = serde_json::json!({"questions": [
            {"id":"language", "question":"Which language?", "options":[{"label":"Rust"}]},
            {"id":"alternative", "question":"Which alternative?", "options":[{"label":"Default"}]},
            {"id":"later", "question":"When?", "options":[{"label":"Now"}]}
        ]});
        let reply = if declined {
            serde_json::json!({"outcome":"declined"})
        } else {
            serde_json::json!({"outcome":"answered", "answers": {
                "language":{"kind":"option","option_index":0,"note":" keep dependencies "},
                "alternative":{"kind":"none","note":" café\nelsewhere "},
                "later":{"kind":"skipped"}
            }})
        };
        let expected = if declined {
            reply.clone()
        } else {
            serde_json::json!({"outcome":"answered", "answers": {
                "language":{"kind":"option","option_index":0,"label":"Rust","note":"keep dependencies"},
                "alternative":{"kind":"none","note":"café\nelsewhere"},
                "later":{"kind":"skipped"}
            }})
        };
        let mut agent = ShellTestAgent::start(
            &store,
            root.path(),
            StartupSessionMode::New,
            vec![
                StreamScript::Finite(vec![
                    ProviderEvent::ToolCallStarted {
                        item_id: "question".into(),
                        call_id: "question_call".into(),
                        name: "question".into(),
                    },
                    ProviderEvent::ToolCallArgumentsDone {
                        item_id: "question".into(),
                        arguments: request.to_string(),
                    },
                    ProviderEvent::Done {
                        stop_reason: StopReason::EndTurn,
                    },
                ]),
                StreamScript::Finite(vec![
                    ProviderEvent::TextDelta("continued".into()),
                    ProviderEvent::Done {
                        stop_reason: StopReason::EndTurn,
                    },
                ]),
            ],
        );
        agent
            .commands
            .send(Command::Enqueue {
                submission_id: Uuid::new_v4(),
                message: UserMessage::new("ask"),
            })
            .unwrap();
        let QuestionEvent::Presented { id, .. } = next_question_event(&mut agent.events).await
        else {
            panic!("missing question")
        };
        agent
            .commands
            .send(Command::QuestionResponse(QuestionResponse {
                id,
                reply: serde_json::from_value(reply).unwrap(),
            }))
            .unwrap();
        assert_eq!(
            next_question_event(&mut agent.events).await,
            QuestionEvent::Completed { id }
        );
        let finished = wait_for_snapshot(&mut agent.events, 5000, |s| {
            s.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
        })
        .await;
        assert_eq!(finished.turns().len(), 2);
        let prompts = agent.observations.prompts.lock().unwrap().clone();
        assert_eq!(prompts.len(), 2);
        let outputs: Vec<_> = prompts[1]
            .iter()
            .filter_map(|turn| match turn {
                PromptTurn::ToolOutput { call_id, output } if call_id == "question_call" => {
                    Some(output)
                }
                _ => None,
            })
            .collect();
        assert_eq!(outputs.len(), 1);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(outputs[0]).unwrap(),
            expected
        );
        let saved = store.read(id.session_id).unwrap().session;
        let output = saved
            .provider_tool_item(id.tool_item_id)
            .unwrap()
            .result()
            .unwrap()
            .output
            .as_ref()
            .unwrap();
        assert!(output.text.is_empty());
        assert_eq!(output.data.as_deref(), Some(&expected));
        agent.shutdown().await;

        let (runtime, recovered) =
            start_runtime(store.clone(), StartupSessionMode::Resume(id.session_id));
        let observations = ProviderObservations::default();
        let (commands, command_rx) = tokio::sync::mpsc::unbounded_channel();
        let (event_tx, mut events) = tokio::sync::mpsc::channel(64);
        let task = tokio::spawn(miso::agent::loop_task::agent_task_with_modes_and_tools(
            command_rx,
            event_tx,
            ScriptedProvider::new(
                vec![StreamScript::Finite(vec![ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                }])],
                observations.clone(),
            ),
            CallSettings::default(),
            recovered,
            runtime,
            PromptModeRegistry::built_in(),
            "code".into(),
            InstructionSet::default(),
            Arc::new(miso::tool::ToolRegistry::default()),
            ToolLimits::default(),
        ));
        commands
            .send(Command::Enqueue {
                submission_id: Uuid::new_v4(),
                message: UserMessage::new("continue"),
            })
            .unwrap();
        wait_for_snapshot(&mut events, 5000, |s| {
            s.turns().get(3).and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
        })
        .await;
        assert!(observations.tool_names.lock().unwrap()[0].is_empty());
        let replay = observations.prompts.lock().unwrap()[0].clone();
        assert!(replay.iter().any(|turn| matches!(turn, PromptTurn::ToolOutput { call_id, output } if call_id == "question_call" && serde_json::from_str::<serde_json::Value>(output).unwrap() == expected)));
        commands.send(Command::Shutdown).unwrap();
        while let Some(event) = events.recv().await {
            assert!(!matches!(event, AgentEvent::Question(_)));
        }
        task.await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn question_crash_recovery_interrupts_without_reopening() {
    use miso::agent::protocol::QuestionEvent;
    let root = tempfile::tempdir().unwrap();
    let store = session_store(root.path());
    let mut agent = ShellTestAgent::start(
        &store,
        root.path(),
        StartupSessionMode::New,
        vec![question_calls(1, true)],
    );
    agent
        .commands
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("ask"),
        })
        .unwrap();
    let QuestionEvent::Presented { id, .. } = next_question_event(&mut agent.events).await else {
        panic!("missing question")
    };
    assert_eq!(
        store
            .read(id.session_id)
            .unwrap()
            .session
            .tool_item_status(id.tool_item_id),
        Some(ToolItemStatus::Running)
    );
    agent.task.abort();
    assert!(agent.task.await.unwrap_err().is_cancelled());
    let mut resumed = ShellTestAgent::start(
        &store,
        root.path(),
        StartupSessionMode::Resume(id.session_id),
        vec![],
    );
    let recovered = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            match resumed.events.recv().await.unwrap() {
                AgentEvent::Question(_) => panic!("reopened a recovered questionnaire"),
                AgentEvent::SessionSnapshot(session)
                    if session.tool_item_status(id.tool_item_id)
                        == Some(ToolItemStatus::Interrupted) =>
                {
                    break session;
                }
                AgentEvent::Error(error) => panic!("recovery failed: {error}"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert!(!recovered.has_open_tool_item());
    assert_eq!(store.read(id.session_id).unwrap().session, recovered);
    resumed.commands.send(Command::Shutdown).unwrap();
    while let Some(event) =
        tokio::time::timeout(std::time::Duration::from_secs(5), resumed.events.recv())
            .await
            .unwrap()
    {
        assert!(
            !matches!(event, AgentEvent::Question(_)),
            "reopened a recovered questionnaire"
        );
    }
    resumed.task.await.unwrap().unwrap();
    assert!(resumed.observations.prompts.lock().unwrap().is_empty());
}

#[tokio::test]
async fn question_queue_coexists_with_approval_and_running_shell() {
    use miso::agent::protocol::{QuestionEvent, QuestionResponse};
    let root = tempfile::tempdir().unwrap();
    let store = session_store(root.path());
    let StreamScript::Hanging(mut script) = question_calls(2, true) else {
        unreachable!()
    };
    let StreamScript::Finite(shell) = shell_calls(&[("shell", "printf independent")]) else {
        unreachable!()
    };
    script.extend(shell);
    let mut agent = ShellTestAgent::start(
        &store,
        root.path(),
        StartupSessionMode::New,
        vec![
            StreamScript::Finite(script),
            StreamScript::Finite(vec![ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            }]),
        ],
    );
    agent
        .commands
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("ask and run"),
        })
        .unwrap();
    let (first, shell_id) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let mut question = None;
        let mut shell = None;
        loop {
            match agent.events.recv().await.unwrap() {
                AgentEvent::Question(QuestionEvent::Presented { id, .. }) => {
                    assert!(question.replace(id).is_none());
                }
                AgentEvent::ApprovalBatch(Some(batch)) => shell = Some(batch.calls[0].tool_item_id),
                AgentEvent::Error(error) => panic!("{error}"),
                _ => {}
            }
            if let (Some(question), Some(shell)) = (question, shell) {
                break (question, shell);
            }
        }
    })
    .await
    .unwrap();
    agent
        .commands
        .send(Command::ToolApproval {
            tool_item_id: shell_id,
            approved: true,
        })
        .unwrap();
    agent.commands.send(Command::ExecuteApprovedTools).unwrap();
    let snapshot = wait_for_snapshot(&mut agent.events, 5000, |s| {
        s.tool_item_status(shell_id) == Some(ToolItemStatus::Completed)
    })
    .await;
    assert_eq!(
        snapshot.tool_item_status(first.tool_item_id),
        Some(ToolItemStatus::Running)
    );
    assert_eq!(agent.observations.prompts.lock().unwrap().len(), 1);
    let mut current = first;
    for index in 0..2 {
        agent
            .commands
            .send(Command::QuestionResponse(QuestionResponse {
                id: current,
                reply: miso::agent::question::QuestionReply::Declined {},
            }))
            .unwrap();
        assert_eq!(
            next_question_event(&mut agent.events).await,
            QuestionEvent::Completed { id: current }
        );
        if index == 0 {
            let QuestionEvent::Presented { id, .. } = next_question_event(&mut agent.events).await
            else {
                panic!("missing queued question")
            };
            assert_ne!(id, first);
            current = id;
        }
    }
    let finished = wait_for_snapshot(&mut agent.events, 5000, |s| {
        s.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
    })
    .await;
    assert_eq!(finished.turns().len(), 2);
    assert_eq!(agent.observations.prompts.lock().unwrap().len(), 2);
    agent.shutdown().await;
}

#[tokio::test]
async fn question_reply_and_cancellation_race_release_waiters() {
    use miso::agent::protocol::{QuestionEvent, QuestionResponse};
    for cancel_first in [true, false] {
        let root = tempfile::tempdir().unwrap();
        let store = session_store(root.path());
        let mut agent = ShellTestAgent::start(
            &store,
            root.path(),
            StartupSessionMode::New,
            vec![question_calls(2, true)],
        );
        agent
            .commands
            .send(Command::Enqueue {
                submission_id: Uuid::new_v4(),
                message: UserMessage::new("ask"),
            })
            .unwrap();
        let QuestionEvent::Presented { id, .. } = next_question_event(&mut agent.events).await
        else {
            panic!("missing question")
        };
        let reply = Command::QuestionResponse(QuestionResponse {
            id,
            reply: miso::agent::question::QuestionReply::Declined {},
        });
        let commands = if cancel_first {
            [Command::Cancel, reply]
        } else {
            [reply, Command::Cancel]
        };
        for command in commands {
            agent.commands.send(command).unwrap();
        }
        let stopped = wait_for_snapshot(&mut agent.events, 5000, |s| {
            !s.is_in_flight() && !s.has_open_tool_item()
        })
        .await;
        assert!(
            provider_tool_items(&stopped.turns()[1])
                .iter()
                .all(|tool| matches!(
                    tool.status(),
                    ToolItemStatus::Interrupted
                        | ToolItemStatus::Cancelled
                        | ToolItemStatus::Completed
                ))
        );
        assert_eq!(agent.observations.prompts.lock().unwrap().len(), 1);
        agent.shutdown().await;
    }
}

#[tokio::test]
async fn file_reference_snapshots_deduplicate_and_replay_after_source_deletion() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    fs::write(workspace.path().join("context.txt"), "original").unwrap();
    fs::write(workspace.path().join("space name.txt"), "quoted").unwrap();
    std::os::unix::fs::symlink("context.txt", workspace.path().join("alias.txt")).unwrap();
    let mut agent =
        ShellTestAgent::start(&store, workspace.path(), StartupSessionMode::New, vec![]);
    let texts = [
        "typed @context.txt pasted @./context.txt picker @\"space name.txt\" alias @alias.txt",
        "unchanged @context.txt",
        "changed @context.txt",
    ];
    let mut session_id = Uuid::nil();
    for (index, text) in texts.into_iter().enumerate() {
        if index == 2 {
            fs::write(workspace.path().join("context.txt"), "changed").unwrap();
        }
        let submission_id = Uuid::new_v4();
        agent
            .commands
            .send(Command::Enqueue {
                submission_id,
                message: UserMessage::new(text),
            })
            .unwrap();
        wait_for_submission_accepted(&mut agent.events, submission_id).await;
        let snapshot = wait_for_snapshot(&mut agent.events, 2000, |session| {
            session
                .turns()
                .get(index * 2 + 1)
                .and_then(assistant_turn_status)
                == Some(TurnStatus::Finalized)
        })
        .await;
        session_id = snapshot.id();
        let Turn::User(user) = &snapshot.turns()[index * 2] else {
            panic!("expected user")
        };
        assert_eq!(user.text(), text);
        assert_eq!(user.tool_items().len(), if index == 0 { 3 } else { 1 });
        let prompts = agent.observations.prompts.lock().unwrap();
        let prompt = &prompts[index];
        let pairs = prompt
            .windows(2)
            .filter_map(|pair| match pair {
                [
                    PromptTurn::ToolCall {
                        call_id, arguments, ..
                    },
                    PromptTurn::ToolOutput {
                        call_id: output_id,
                        output,
                    },
                ] => {
                    assert_eq!(call_id, output_id);
                    Some((
                        serde_json::from_str::<serde_json::Value>(arguments).unwrap()["path"]
                            .as_str()
                            .unwrap()
                            .to_owned(),
                        output.clone(),
                    ))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        let mut expected = vec![
            ("context.txt".into(), "1: original".into()),
            ("space name.txt".into(), "1: quoted".into()),
            ("alias.txt".into(), "1: original".into()),
        ];
        if index == 2 {
            expected.push(("context.txt".into(), "1: changed".into()));
        }
        assert_eq!(pairs, expected);
    }
    let previous = agent
        .observations
        .prompts
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .clone();
    agent.shutdown().await;
    fs::remove_file(workspace.path().join("context.txt")).unwrap();
    fs::remove_file(workspace.path().join("space name.txt")).unwrap();
    let resumed = ShellTestAgent::start(
        &store,
        workspace.path(),
        StartupSessionMode::Resume(session_id),
        vec![],
    );
    resumed
        .commands
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("repeat the stored context"),
        })
        .unwrap();
    wait_for_prompt_count(&resumed.observations, 1).await;
    let replay = resumed.observations.prompts.lock().unwrap()[0].clone();
    assert_eq!(&replay[..previous.len()], previous.as_slice());
    assert!(
        matches!(replay.last(), Some(PromptTurn::User { content }) if content == "repeat the stored context")
    );
    resumed.shutdown().await;
}

#[tokio::test]
async fn file_reference_rejection_restores_whole_input_without_partial_provider_context() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    fs::write(workspace.path().join("valid.txt"), "must not leak").unwrap();
    let mut agent =
        ShellTestAgent::start(&store, workspace.path(), StartupSessionMode::New, vec![]);
    let text = "keep my text @valid.txt and @missing.txt";
    let submission_id = Uuid::new_v4();
    agent
        .commands
        .send(Command::Enqueue {
            submission_id,
            message: UserMessage::new(text),
        })
        .unwrap();
    wait_for_submission_accepted(&mut agent.events, submission_id).await;
    let session_id = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if let Some(AgentEvent::UserTurnsRestored {
                session_id,
                turns,
                failures,
            }) = agent.events.recv().await
            {
                assert_eq!(turns.len(), 1);
                assert_eq!(turns[0].items, vec![text]);
                assert_eq!(failures.len(), 1);
                break session_id;
            }
        }
    })
    .await
    .unwrap();
    let stored = store.read(session_id).unwrap().session;
    assert!(stored.turns().is_empty());
    assert_eq!(stored.pending_restorations().len(), 1);
    assert!(agent.observations.prompts.lock().unwrap().is_empty());
    agent
        .commands
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("ordinary follow-up"),
        })
        .unwrap();
    wait_for_prompt_count(&agent.observations, 1).await;
    assert_eq!(
        agent.observations.prompts.lock().unwrap()[0],
        vec![PromptTurn::User {
            content: "ordinary follow-up".into()
        }]
    );
    agent.shutdown().await;
}

fn write_review_skill(workspace: &Path, flags: &str, body: &str) -> PathBuf {
    let package = workspace.join(".agents/skills/review");
    fs::create_dir_all(&package).unwrap();
    let path = package.join("SKILL.md");
    fs::write(
        &path,
        format!("---\nname: review\ndescription: Review code\n{flags}---\n{body}"),
    )
    .unwrap();
    path
}

fn review_message(arguments: &str) -> UserMessage {
    UserMessage::with_skill(
        format!("/review {arguments}"),
        miso::agent::types::SkillRequest {
            name: "review".into(),
            arguments: arguments.into(),
        },
    )
}

fn model_skill_call(arguments: &str) -> StreamScript {
    StreamScript::Finite(vec![
        ProviderEvent::ToolCallStarted {
            item_id: "skill_item".into(),
            call_id: "skill_call".into(),
            name: "skill".into(),
        },
        ProviderEvent::ToolCallArgumentsDone {
            item_id: "skill_item".into(),
            arguments: serde_json::json!({"name":"review", "arguments":arguments}).to_string(),
        },
        ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        },
    ])
}

#[tokio::test]
async fn skill_loads_deduplicate_across_origins_and_replay_after_package_deletion() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let source = write_review_skill(workspace.path(), "", "UNIQUE BODY A");
    fs::write(workspace.path().join("context.txt"), "file context").unwrap();
    let limits = ToolLimits::default();
    let catalog = Arc::new(miso::skills::SkillCatalog::discover(
        None,
        workspace.path(),
        None,
        &limits,
    ));
    let mut agent = ShellTestAgent::start_with_skills(
        &store,
        workspace.path(),
        StartupSessionMode::New,
        vec![model_skill_call("model arguments")],
        limits,
        catalog,
    );
    let mut session_id = Uuid::nil();
    for (index, body) in [
        "UNIQUE BODY A",
        "UNIQUE BODY A",
        "UNIQUE BODY B",
        "UNIQUE BODY A",
    ]
    .into_iter()
    .enumerate()
    {
        write_review_skill(workspace.path(), "", body);
        let arguments = format!("request {index} @context.txt");
        agent
            .commands
            .send(Command::Enqueue {
                submission_id: Uuid::new_v4(),
                message: review_message(&arguments),
            })
            .unwrap();
        let snapshot = wait_for_snapshot(&mut agent.events, 5000, |s| {
            s.turns().get(index * 2 + 1).and_then(assistant_turn_status)
                == Some(TurnStatus::Finalized)
        })
        .await;
        session_id = snapshot.id();
        let stored = store.read(session_id).unwrap().session;
        let Turn::User(user) = &stored.turns()[index * 2] else {
            panic!("expected user turn")
        };
        assert_eq!(user.text(), format!("/review {arguments}"));
        assert_eq!(
            user.tool_items()
                .iter()
                .map(|t| t.name())
                .collect::<Vec<_>>(),
            ["skill", "read"]
        );
        let result = user.tool_items()[0]
            .result()
            .unwrap()
            .output
            .as_ref()
            .unwrap();
        assert_eq!(result.text, body);
        assert_eq!(result.data.as_ref().unwrap()["arguments"], arguments);
        assert_eq!(
            result.data.as_ref().unwrap()["base_directory"],
            source
                .parent()
                .unwrap()
                .canonicalize()
                .unwrap()
                .to_str()
                .unwrap()
        );
    }
    let stored = store.read(session_id).unwrap().session;
    assert_eq!(
        provider_tool_items(&stored.turns()[1])[0]
            .result()
            .unwrap()
            .output
            .as_ref()
            .unwrap()
            .text,
        "UNIQUE BODY A"
    );
    let previous = agent
        .observations
        .prompts
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .clone();
    let outputs: Vec<_> = previous
        .iter()
        .filter_map(|turn| match turn {
            PromptTurn::ToolOutput { output, .. } => Some(output.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        outputs
            .iter()
            .filter(|o| o.contains("UNIQUE BODY A"))
            .count(),
        2
    );
    assert_eq!(
        outputs
            .iter()
            .filter(|o| o.contains("UNIQUE BODY B"))
            .count(),
        1
    );
    assert_eq!(
        outputs
            .iter()
            .filter(|o| o.contains("previously loaded instructions"))
            .count(),
        2
    );
    assert!(outputs.iter().any(|o| o.contains("model arguments")));
    let initial = agent.observations.prompts.lock().unwrap()[0].clone();
    assert!(initial.iter().any(
        |t| matches!(t, PromptTurn::ToolOutput { output, .. } if output.contains("UNIQUE BODY A"))
    ));
    assert!(initial.iter().any(
        |t| matches!(t, PromptTurn::ToolOutput { output, .. } if output.contains("file context"))
    ));
    agent.shutdown().await;
    fs::remove_file(source).unwrap();
    fs::remove_file(workspace.path().join("context.txt")).unwrap();
    let mut resumed = ShellTestAgent::start(
        &store,
        workspace.path(),
        StartupSessionMode::Resume(session_id),
        vec![],
    );
    resumed
        .commands
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("Use stored instructions"),
        })
        .unwrap();
    wait_for_snapshot(&mut resumed.events, 5000, |s| {
        s.turns().last().and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
    })
    .await;
    let replay = resumed.observations.prompts.lock().unwrap()[0].clone();
    assert_eq!(&replay[..previous.len()], previous.as_slice());
    assert!(
        matches!(replay.last(), Some(PromptTurn::User { content }) if content == "Use stored instructions")
    );
    resumed.shutdown().await;
}

#[tokio::test]
async fn skill_model_disabled_returns_a_durable_tool_error_and_continues() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    write_review_skill(
        workspace.path(),
        "disable-model-invocation: true\n",
        "PRIVATE BODY",
    );
    let limits = ToolLimits::default();
    let catalog = Arc::new(miso::skills::SkillCatalog::discover(
        None,
        workspace.path(),
        None,
        &limits,
    ));
    let mut agent = ShellTestAgent::start_with_skills(
        &store,
        workspace.path(),
        StartupSessionMode::New,
        vec![model_skill_call("attempt")],
        limits,
        catalog,
    );
    agent
        .commands
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("Review"),
        })
        .unwrap();
    let finished = wait_for_snapshot(&mut agent.events, 5000, |s| {
        s.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
    })
    .await;
    let stored = store.read(finished.id()).unwrap().session;
    let tool = provider_tool_items(&stored.turns()[1])[0];
    assert_eq!(tool.status(), ToolItemStatus::Failed);
    assert_eq!(
        tool.result().unwrap().code.as_deref(),
        Some("skill_invocation_disabled")
    );
    {
        let prompts = agent.observations.prompts.lock().unwrap();
        assert_eq!(prompts.len(), 2);
        assert!(prompts[1].iter().any(|t| matches!(t, PromptTurn::ToolOutput { call_id, output } if call_id == "skill_call" && output.contains("skill_invocation_disabled"))));
        assert!(!format!("{prompts:?}").contains("PRIVATE BODY"));
    }
    agent.shutdown().await;
}

#[tokio::test]
async fn skill_mixed_preparation_rejects_atomically_and_restores_input() {
    use miso::agent::protocol::PreparationFailureReason;
    for scenario in [
        "missing_file",
        "missing_skill",
        "call_limit",
        "output_limit",
    ] {
        let workspace = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let store = session_store(state.path());
        let source = write_review_skill(workspace.path(), "", "12345678");
        fs::write(workspace.path().join("context.txt"), "abcdefgh").unwrap();
        let mut limits = ToolLimits::default();
        if scenario == "call_limit" {
            limits.calls_per_turn = 1;
        }
        // Each output fits alone, but their combined text exceeds this budget.
        if scenario == "output_limit" {
            limits.materialization_output_bytes = 12;
        }
        let catalog = Arc::new(miso::skills::SkillCatalog::discover(
            None,
            workspace.path(),
            None,
            &limits,
        ));
        if scenario == "missing_skill" {
            fs::remove_file(source).unwrap();
        }
        let arguments = if scenario == "missing_file" {
            "@context.txt @missing.txt"
        } else {
            "@context.txt"
        };
        let message = review_message(arguments);
        let text = message.content.clone();
        let mut agent = ShellTestAgent::start_with_skills(
            &store,
            workspace.path(),
            StartupSessionMode::New,
            vec![],
            limits,
            catalog,
        );
        agent
            .commands
            .send(Command::Enqueue {
                submission_id: Uuid::new_v4(),
                message,
            })
            .unwrap();
        let session_id =
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                loop {
                    if let Some(AgentEvent::UserTurnsRestored {
                        session_id,
                        turns,
                        failures,
                    }) = agent.events.recv().await
                    {
                        assert_eq!(turns.len(), 1, "{scenario}");
                        assert_eq!(
                            turns[0].items.as_slice(),
                            std::slice::from_ref(&text),
                            "{scenario}"
                        );
                        assert!(!failures.is_empty(), "{scenario}");
                        if scenario == "call_limit" {
                            assert!(
                                failures.iter().any(
                                    |f| f.reason == PreparationFailureReason::CallLimitExceeded
                                )
                            );
                        }
                        if scenario == "output_limit" {
                            assert!(
                                failures.iter().any(|f| f.reason
                                    == PreparationFailureReason::AggregateLimitExceeded)
                            );
                        }
                        break session_id;
                    }
                }
            })
            .await
            .unwrap();
        let stored = store.read(session_id).unwrap().session;
        assert!(stored.turns().is_empty(), "{scenario}");
        assert_eq!(stored.pending_restorations()[0].items, [text]);
        assert!(
            agent.observations.prompts.lock().unwrap().is_empty(),
            "{scenario}"
        );
        agent
            .commands
            .send(Command::Enqueue {
                submission_id: Uuid::new_v4(),
                message: UserMessage::new("follow-up"),
            })
            .unwrap();
        wait_for_snapshot(&mut agent.events, 5000, |s| {
            s.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
        })
        .await;
        assert_eq!(
            agent.observations.prompts.lock().unwrap()[0],
            [PromptTurn::User {
                content: "follow-up".into()
            }]
        );
        agent.shutdown().await;
    }
}

#[tokio::test]
async fn skill_queued_during_streaming_is_prepared_before_next_inference() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    write_review_skill(workspace.path(), "", "STEERING INSTRUCTIONS");
    let limits = ToolLimits::default();
    let catalog = Arc::new(miso::skills::SkillCatalog::discover(
        None,
        workspace.path(),
        None,
        &limits,
    ));
    let release = Arc::new(Notify::new());
    let mut agent = ShellTestAgent::start_with_skills(
        &store,
        workspace.path(),
        StartupSessionMode::New,
        vec![StreamScript::Gated(
            vec![ProviderEvent::TextDelta("Working".into())],
            release.clone(),
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        )],
        limits,
        catalog,
    );
    agent
        .commands
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("first"),
        })
        .unwrap();
    wait_for_snapshot(&mut agent.events, 5000, |s| {
        s.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Streaming)
    })
    .await;
    agent
        .commands
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: review_message("steering arguments"),
        })
        .unwrap();
    let ready = wait_for_snapshot(&mut agent.events, 5000, |s| s.has_ready_user_turn()).await;
    assert_eq!(agent.observations.prompts.lock().unwrap().len(), 1);
    let stored = store.read(ready.id()).unwrap().session;
    // Streaming text is transient, so its Assistant Turn is absent from storage.
    let Some(Turn::User(user)) = stored.turns().last() else {
        panic!("expected steering user turn")
    };
    assert_eq!(
        user.tool_items()[0]
            .result()
            .unwrap()
            .output
            .as_ref()
            .unwrap()
            .text,
        "STEERING INSTRUCTIONS"
    );
    release.notify_one();
    wait_for_snapshot(&mut agent.events, 5000, |s| {
        s.turns().get(3).and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
    })
    .await;
    assert!(agent.observations.prompts.lock().unwrap()[1].iter().any(|t| matches!(t, PromptTurn::ToolOutput { output, .. } if output.contains("STEERING INSTRUCTIONS"))));
    agent.shutdown().await;
}
