use async_stream::stream as async_stream;
use chrono::{Duration, Utc};
use futures::StreamExt;
use futures::stream;
use miso::agent::live_session::{FlushHandle, LiveSession, SessionView, StartupSessionMode};
use miso::agent::loop_task::agent_task_with_modes;
use miso::agent::projection::{PromptProjection, PromptTurn};
use miso::agent::protocol::{AgentError, AgentEvent, Command, DecisionRejection};
use miso::agent::shell::ShellOutputChunk;
use miso::agent::types::{
    CallSettings, ItemId, PromptFailure, PromptKey, Session, ToolItemStatus, Turn, TurnStatus,
    UserMessage, UserTurnStatus,
};
use miso::config::ToolLimits;
use miso::instructions::InstructionSet;
use miso::project::Project;
use miso::prompt::{PromptMode, PromptModeRegistry};
use miso::provider::trait_def::Provider;
use miso::provider::types::{ProviderEvent, StopReason};
use miso::session_store::{SessionRecord, SessionStore};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;
use uuid::Uuid;

pub(crate) enum StreamScript {
    Finite(Vec<ProviderEvent>),
    Hanging(Vec<ProviderEvent>),
    Gated(Vec<ProviderEvent>, Arc<Notify>, ProviderEvent),
}

#[derive(Clone, Default)]
pub(crate) struct ProviderObservations {
    pub(crate) prompts: Arc<Mutex<Vec<Vec<PromptTurn>>>>,
    pub(crate) tool_names: Arc<Mutex<Vec<Vec<String>>>>,
    pub(crate) runtime_contexts: Arc<Mutex<Vec<miso::agent::projection::RuntimeContext>>>,
    pub(crate) system_contexts: Arc<Mutex<Vec<String>>>,
    pub(crate) session_ids: Arc<Mutex<Vec<Uuid>>>,
    pub(crate) settings: Arc<Mutex<Vec<CallSettings>>>,
}

pub(crate) struct ScriptedProvider {
    pub(crate) scripts: Arc<Mutex<VecDeque<StreamScript>>>,
    pub(crate) observations: ProviderObservations,
}

pub(crate) struct BlockingStartupProvider;

pub(crate) struct ImmediatePendingStreamProvider {
    pub(crate) observations: ProviderObservations,
    pub(crate) stream_ready: Arc<Notify>,
}

pub(crate) struct DelayedDoneProvider {
    pub(crate) observations: ProviderObservations,
    pub(crate) release_done: Arc<Notify>,
    pub(crate) calls: Arc<Mutex<usize>>,
}

pub(crate) struct GatedEventProvider {
    pub(crate) before_release: ProviderEvent,
    pub(crate) after_release: ProviderEvent,
    pub(crate) release: Arc<Notify>,
}

impl ScriptedProvider {
    pub(crate) fn new(scripts: Vec<StreamScript>, observations: ProviderObservations) -> Self {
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

pub(crate) async fn agent_task<P: Provider + Send + 'static>(
    command_rx: tokio::sync::mpsc::UnboundedReceiver<Command>,
    event_tx: tokio::sync::mpsc::Sender<AgentEvent>,
    provider: P,
    initial_settings: CallSettings,
    initial_session: Session,
    session_runtime: LiveSession,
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

pub(crate) fn project() -> Project {
    Project::from_cwd(Path::new("/tmp/projects/miso")).unwrap()
}

pub(crate) fn session_store(root: &Path) -> SessionStore {
    SessionStore::new(root.to_path_buf(), project())
}

pub(crate) fn stored_record(session: Session, updated_at: chrono::DateTime<Utc>) -> SessionRecord {
    SessionRecord::new(
        Some("main".to_string()),
        updated_at - Duration::seconds(5),
        updated_at,
        session,
    )
}

pub(crate) fn finalized_session(user_text: &str, assistant_text: &str) -> Session {
    let mut session = Session::default();
    let turn_id = session
        .create_pending_user_turn(UserMessage::new(user_text))
        .unwrap();
    let _ = session.mark_user_turn_ready(turn_id);
    let turn_ids = session.select_ready_user_turns();
    let _ = session.mark_submitting_user_turns_done(&turn_ids);
    session.start_assistant_turn().unwrap();
    session.append_response_text(assistant_text);
    session.finalize_assistant_turn().unwrap();
    session
}

pub(crate) fn materializing_session(items: &[&str]) -> (Session, Uuid) {
    let mut session = Session::default();
    let turn_id = session
        .create_pending_user_turn(UserMessage::new(items[0]))
        .unwrap();
    for item in &items[1..] {
        session
            .append_to_user_turn(turn_id, UserMessage::new(*item))
            .unwrap();
    }
    session.start_user_turn_materialization(turn_id).unwrap();
    (session, turn_id)
}

pub(crate) fn paused_tool_session(
    user_text: &str,
    assistant_text: &str,
    tool_status: ToolItemStatus,
) -> (Session, ItemId) {
    let mut session = Session::default();
    let turn_id = session
        .create_pending_user_turn(UserMessage::new(user_text))
        .unwrap();
    let _ = session.mark_user_turn_ready(turn_id);
    let turn_ids = session.select_ready_user_turns();
    let _ = session.mark_submitting_user_turns_done(&turn_ids);
    session.start_assistant_turn().unwrap();
    session.append_response_text(assistant_text);
    // A terminal status can no longer be constructed directly through
    // `append_tool_call` (miso-0ff.27: `ToolItemLifecycle` requires a real
    // `ToolResult` for any terminal status) -- reach `Completed` through the
    // same Pending -> AwaitingToolResponse -> Completed transition the
    // runtime itself uses, rather than constructing an already-terminal
    // state directly. A provider call is only completed once the scheduler
    // has resolved its canonical arguments, so a pending item is prepared.
    let tool_item_id = session
        .append_tool_call(
            "approval",
            "Need approval?",
            if tool_status == ToolItemStatus::Completed {
                ToolItemStatus::Pending
            } else {
                tool_status
            },
        )
        .expect("streaming assistant turn should accept tool items");
    if matches!(
        tool_status,
        ToolItemStatus::Pending | ToolItemStatus::Completed
    ) {
        session
            .prepare_provider_tool(
                tool_item_id,
                miso::tool::GateRequest::new(serde_json::json!({})),
            )
            .expect("a pending provider call can be prepared");
    }
    let _ = session.await_tool_response();
    if tool_status == ToolItemStatus::Completed {
        session
            .complete_tool_item(tool_item_id, UserMessage::new("approved"))
            .expect("pending tool item should accept completion");
    }
    (session, tool_item_id)
}

/// Saver barriers by store, so a test can wait for the background saver without holding the
/// `LiveSession` that the loop owns.
static FLUSHERS: Mutex<Vec<(PathBuf, FlushHandle)>> = Mutex::new(Vec::new());

thread_local! {
    /// The view of the Live Session most recently started on this test's thread. Tests that wait
    /// on published state (errors, the mode) read it without threading a view through.
    static LAST_VIEW: std::cell::RefCell<Option<SessionView>> = const { std::cell::RefCell::new(None) };
}

fn remember_view(view: &SessionView) {
    LAST_VIEW.with(|last| *last.borrow_mut() = Some(view.clone()));
}

/// The error the Agent had published when a wait began. The root records errors in its live
/// state instead of sending them, so a wait fails on any error that differs from this one.
fn error_baseline() -> Option<Arc<AgentError>> {
    LAST_VIEW.with(|last| {
        last.borrow()
            .as_ref()
            .and_then(|view| view.observe().live().error().cloned())
    })
}

fn assert_no_new_error(baseline: &Option<Arc<AgentError>>, session: &Session) {
    if let Some(error) = session.live().error() {
        assert!(
            baseline
                .as_ref()
                .is_some_and(|known| Arc::ptr_eq(known, error)),
            "unexpected agent error: {error}"
        );
    }
}

/// The Session most recently published by the Live Session started on this thread.
pub(crate) fn last_published() -> Session {
    last_view().observe()
}

fn last_view() -> SessionView {
    LAST_VIEW
        .with(|last| last.borrow().clone())
        .expect("a Live Session was started on this thread")
}

/// Waits until a published Session satisfies `pred` and returns it, draining the event
/// channel meanwhile so the Agent never blocks on it.
pub(crate) async fn wait_for_published(
    event_rx: &mut tokio::sync::mpsc::Receiver<AgentEvent>,
    timeout_ms: u64,
    pred: impl FnMut(&Session) -> bool,
) -> Session {
    wait_for_published_checking(event_rx, timeout_ms, pred, |_| {}).await
}

/// Like `wait_for_published`, and runs `check` on every snapshot event that arrives meanwhile,
/// so an invariant is tested on the versions the root sends as well as the ones the view shows.
pub(crate) async fn wait_for_published_checking(
    event_rx: &mut tokio::sync::mpsc::Receiver<AgentEvent>,
    timeout_ms: u64,
    mut pred: impl FnMut(&Session) -> bool,
    check: impl Fn(&Session),
) -> Session {
    let mut view = last_view();
    let mut found = None;
    let deadline =
        tokio::time::Instant::now() + tokio::time::Duration::from_millis(timeout_ms.max(5_000));
    {
        let wait = view.wait_for(|session| {
            let matched = pred(session);
            if matched {
                found = Some(session.clone());
            }
            matched
        });
        tokio::pin!(wait);
        loop {
            tokio::select! {
                matched = &mut wait => {
                    assert!(matched, "the Live Session ended before the expected state");
                    break;
                }
                event = event_rx.recv() => {
                    if let Some(AgentEvent::SessionSnapshot(snapshot)) = event {
                        check(&snapshot);
                    }
                }
                () = tokio::time::sleep_until(deadline) => {
                    panic!("Timed out waiting for the expected published Session");
                }
            }
        }
    }
    found.expect("a published Session matched")
}

fn store_key(store: &SessionStore) -> PathBuf {
    store.session_path(Uuid::nil())
}

/// Registers `runtime`'s saver for `flush_store`. `start_runtime` does this already.
pub(crate) fn track_flush(store: &SessionStore, runtime: &LiveSession) {
    FLUSHERS
        .lock()
        .unwrap()
        .push((store_key(store), runtime.flush_handle()));
}

/// Waits until every Live Session started on `store` has written its latest durable state.
/// Call it before reading the store: saving is asynchronous.
pub(crate) async fn flush_store(store: &SessionStore) {
    let key = store_key(store);
    let handles: Vec<FlushHandle> = FLUSHERS
        .lock()
        .unwrap()
        .iter()
        .filter(|(candidate, _)| *candidate == key)
        .map(|(_, handle)| handle.clone())
        .collect();
    for handle in handles {
        handle.flush().await;
    }
}

/// A root Session without turns is never left on disk: one that lost its last turn (a rejection or
/// cancellation) has its record removed, so `--continue` cannot resume it.
pub(crate) async fn assert_no_empty_root_written(store: &SessionStore, id: Uuid) {
    flush_store(store).await;
    assert!(
        store.read(id).is_err(),
        "a root without turns must not be on disk"
    );
}

pub(crate) fn start_runtime(
    store: SessionStore,
    mode: StartupSessionMode,
) -> (LiveSession, Session) {
    let (runtime, view) = LiveSession::start(store.clone(), mode).unwrap();
    track_flush(&store, &runtime);
    remember_view(&view);
    (runtime, view.observe())
}

pub(crate) fn start_runtime_with_settings(
    store: SessionStore,
    mode: StartupSessionMode,
    settings: CallSettings,
) -> (LiveSession, Session) {
    let (runtime, mut session) = start_runtime(store, mode);
    session.replace_settings(settings);
    (runtime, session)
}

pub(crate) fn mode_registry() -> PromptModeRegistry {
    PromptModeRegistry::with_configured(vec![
        PromptMode::new("code", "Code", "code system").unwrap(),
        PromptMode::new("plan", "Plan", "plan system").unwrap(),
    ])
}

pub(crate) async fn wait_for_snapshot(
    event_rx: &mut tokio::sync::mpsc::Receiver<AgentEvent>,
    timeout_ms: u64,
    predicate: impl Fn(&Session) -> bool,
) -> Session {
    let baseline = error_baseline();
    let deadline =
        tokio::time::Instant::now() + tokio::time::Duration::from_millis(timeout_ms.max(5_000));
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            panic!("Timed out waiting for expected session snapshot");
        }
        match tokio::time::timeout(remaining, event_rx.recv()).await {
            Ok(Some(AgentEvent::SessionSnapshot(session))) => {
                assert_no_new_error(&baseline, &session);
                if predicate(&session) {
                    return session;
                }
            }
            Ok(Some(
                AgentEvent::ToolProgress { .. }
                | AgentEvent::Question(_)
                | AgentEvent::DecisionRejected { .. }
                | AgentEvent::RememberRules(_),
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
pub(crate) struct ShellTestAgent {
    pub(crate) commands: tokio::sync::mpsc::UnboundedSender<Command>,
    pub(crate) events: tokio::sync::mpsc::Receiver<AgentEvent>,
    pub(crate) task: tokio::task::JoinHandle<Result<(), AgentError>>,
    pub(crate) observations: ProviderObservations,
    /// What the loop publishes.
    pub(crate) view: SessionView,
}

impl ShellTestAgent {
    pub(crate) fn start(
        store: &SessionStore,
        workspace: &Path,
        mode: StartupSessionMode,
        scripts: Vec<StreamScript>,
    ) -> Self {
        Self::start_with_limits(store, workspace, mode, scripts, ToolLimits::default())
    }

    pub(crate) fn start_with_limits(
        store: &SessionStore,
        workspace: &Path,
        mode: StartupSessionMode,
        scripts: Vec<StreamScript>,
        limits: ToolLimits,
    ) -> Self {
        Self::start_with_skills(store, workspace, mode, scripts, limits, Arc::default())
    }

    pub(crate) fn start_with_skills(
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
        let (runtime, view) = LiveSession::start(store.clone(), mode).unwrap();
        track_flush(store, &runtime);
        remember_view(&view);
        let session = view.observe();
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
            view,
        }
    }

    pub(crate) async fn assert_no_execution(&mut self, marker: &Path) {
        let baseline = error_baseline();
        // Observe an idle interval, rather than checking a file before a spawned task can run.
        let idle = tokio::time::timeout(std::time::Duration::from_millis(100), async {
            loop {
                match self.events.recv().await {
                    Some(AgentEvent::SessionSnapshot(session)) => {
                        assert_no_new_error(&baseline, &session);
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

    pub(crate) async fn shutdown(self) {
        self.commands.send(Command::Shutdown).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), self.task)
            .await
            .expect("agent did not shut down")
            .unwrap()
            .unwrap();
    }
}

pub(crate) fn shell_calls(calls: &[(&str, &str)]) -> StreamScript {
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

pub(crate) async fn wait_for_shell_output(
    event_rx: &mut tokio::sync::mpsc::Receiver<AgentEvent>,
    tool_item_id: ItemId,
) -> Vec<ShellOutputChunk> {
    let published = wait_for_published(event_rx, 2_000, |session| {
        session
            .live()
            .tool_progress()
            .get(&tool_item_id)
            .is_some_and(|progress| {
                progress
                    .data
                    .as_ref()
                    .is_some_and(|data| data.get("chunks").is_some())
            })
    })
    .await;
    let progress = &published.live().tool_progress()[&tool_item_id];
    serde_json::from_value(progress.data.as_ref().unwrap()["chunks"].clone()).unwrap()
}

/// A call waiting for the user's decision, as a snapshot shows it.
pub(crate) struct WaitingCall {
    pub(crate) tool_item_id: miso::agent::types::ItemId,
    pub(crate) request: miso::tool::ApprovalRequest,
}

/// The calls a snapshot offers for approval.
pub(crate) struct WaitingApprovals {
    pub(crate) calls: Vec<WaitingCall>,
}

impl WaitingApprovals {
    pub(crate) fn from_session(session: &Session) -> Option<Self> {
        let calls: Vec<WaitingCall> = session
            .awaiting_approvals()
            .into_iter()
            .filter_map(|tool| {
                Some(WaitingCall {
                    tool_item_id: tool.id(),
                    request: tool.approval()?.clone(),
                })
            })
            .collect();
        (!calls.is_empty()).then_some(Self { calls })
    }
}

/// Waits for a snapshot whose response is complete with calls waiting for approval.
pub(crate) async fn wait_for_awaiting_approvals(
    event_rx: &mut tokio::sync::mpsc::Receiver<AgentEvent>,
) -> WaitingApprovals {
    let baseline = error_baseline();
    loop {
        match tokio::time::timeout(tokio::time::Duration::from_secs(2), event_rx.recv()).await {
            Ok(Some(AgentEvent::SessionSnapshot(session))) => {
                assert_no_new_error(&baseline, &session);
                if let Some(waiting) = WaitingApprovals::from_session(&session) {
                    return waiting;
                }
            }
            Ok(Some(
                AgentEvent::ModeChanged(_)
                | AgentEvent::Question(_)
                | AgentEvent::DecisionRejected { .. }
                | AgentEvent::RememberRules(_)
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
            Ok(None) => panic!("event channel closed before approvals were waiting"),
            Err(_) => panic!("timed out waiting for approvals"),
        }
    }
}

pub(crate) async fn next_snapshot(
    event_rx: &mut tokio::sync::mpsc::Receiver<AgentEvent>,
) -> Session {
    let baseline = error_baseline();
    loop {
        match tokio::time::timeout(tokio::time::Duration::from_secs(2), event_rx.recv()).await {
            Ok(Some(AgentEvent::SessionSnapshot(session))) => {
                assert_no_new_error(&baseline, &session);
                return session;
            }
            Ok(Some(
                AgentEvent::ToolProgress { .. }
                | AgentEvent::Question(_)
                | AgentEvent::DecisionRejected { .. }
                | AgentEvent::RememberRules(_),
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

pub(crate) async fn wait_for_error(
    event_rx: &mut tokio::sync::mpsc::Receiver<AgentEvent>,
    timeout_ms: u64,
    predicate: impl Fn(&str) -> bool,
) {
    wait_for_published(event_rx, timeout_ms, |session| {
        session
            .live()
            .error()
            .is_some_and(|error| predicate(&error.to_string()))
    })
    .await;
}

thread_local! {
    /// The prompt failures already handed out on this thread, kept alive so their pointers stay
    /// unique. The UI acts on a failure when its pointer changes; the helpers below do the same.
    static SEEN_FAILURES: std::cell::RefCell<Vec<Arc<PromptFailure>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Waits for a published prompt failure no earlier call has returned and `pick` accepts.
async fn next_prompt_failure<T>(
    event_rx: &mut tokio::sync::mpsc::Receiver<AgentEvent>,
    pick: impl Fn(&PromptKey, &PromptFailure) -> Option<T>,
) -> T {
    let mut found = None;
    wait_for_published(event_rx, 5_000, |session| {
        SEEN_FAILURES.with(|seen| {
            let mut seen = seen.borrow_mut();
            for (key, failure) in session.live().prompt_failures() {
                if seen.iter().any(|old| Arc::ptr_eq(old, failure)) {
                    continue;
                }
                if let Some(value) = pick(key, failure) {
                    seen.push(failure.clone());
                    found = Some(value);
                    return true;
                }
            }
            false
        })
    })
    .await;
    found.expect("a prompt failure matched")
}

/// The next rejected decision, read from the published Session. A plain error does not stand in
/// for it: a refused decision must never end in one.
pub(crate) async fn wait_for_rejection(
    event_rx: &mut tokio::sync::mpsc::Receiver<AgentEvent>,
) -> (Uuid, DecisionRejection) {
    next_prompt_failure(event_rx, |key, failure| match failure {
        PromptFailure::Decision(reason) => Some((key.tool_item_id, *reason)),
        PromptFailure::Question(_) => None,
    })
    .await
}

/// The next question reply the Agent could not apply, read from the published Session.
pub(crate) async fn next_question_failure(
    event_rx: &mut tokio::sync::mpsc::Receiver<AgentEvent>,
) -> miso::agent::protocol::QuestionId {
    next_prompt_failure(event_rx, |key, failure| match failure {
        PromptFailure::Question(_) => Some(miso::agent::protocol::QuestionId {
            session_id: key.session_id,
            tool_item_id: key.tool_item_id,
        }),
        PromptFailure::Decision(_) => None,
    })
    .await
}

/// The next mode the Agent publishes, which differs from the mode published when this is called.
pub(crate) async fn wait_for_mode_changed(
    event_rx: &mut tokio::sync::mpsc::Receiver<AgentEvent>,
    timeout_ms: u64,
) -> String {
    let before = last_view().observe().live().mode().to_owned();
    wait_for_published(event_rx, timeout_ms, |session| {
        let mode = session.live().mode();
        !mode.is_empty() && mode != before
    })
    .await
    .live()
    .mode()
    .to_owned()
}

/// Waits until the Agent records the outcome for `expected` in the published Session, and
/// panics when that outcome is a failure. The event stream is left untouched, so the snapshots
/// that follow the acceptance are still there for the caller to read in order.
pub(crate) async fn wait_for_submission_accepted(
    _event_rx: &mut tokio::sync::mpsc::Receiver<AgentEvent>,
    expected: Uuid,
) {
    let mut view = last_view();
    let outcome = tokio::time::timeout(
        tokio::time::Duration::from_secs(5),
        view.wait_for(|session| {
            session
                .live()
                .submission()
                .is_some_and(|outcome| outcome.id == expected)
        }),
    )
    .await
    .expect("timed out waiting for the submission outcome");
    assert!(
        outcome,
        "the Live Session ended before the submission was answered"
    );
    let result = view
        .observe()
        .live()
        .submission()
        .expect("outcome was awaited")
        .result
        .clone();
    assert!(result.is_ok(), "submission was not accepted: {result:?}");
}

/// The first snapshot event that satisfies `predicate`, once an error has also been published
/// (the error may come before or after it). Snapshots come from the event stream because the
/// published Session skips intermediate versions.
pub(crate) async fn wait_for_error_and_snapshot(
    event_rx: &mut tokio::sync::mpsc::Receiver<AgentEvent>,
    timeout_ms: u64,
    predicate: impl Fn(&Session) -> bool,
) -> Session {
    let mut view = last_view();
    let deadline =
        tokio::time::Instant::now() + tokio::time::Duration::from_millis(timeout_ms.max(5_000));
    let mut matching = None;
    let mut errored = false;
    let error_published = view.wait_for(|session| session.live().error().is_some());
    tokio::pin!(error_published);
    loop {
        if errored && let Some(session) = matching.take() {
            return session;
        }
        tokio::select! {
            event = event_rx.recv() => match event {
                Some(AgentEvent::SessionSnapshot(session))
                    if matching.is_none() && predicate(&session) =>
                {
                    matching = Some(session);
                }
                Some(_) => {}
                None => panic!("Event channel closed before expected error and snapshot"),
            },
            published = &mut error_published, if !errored => {
                assert!(published, "the Live Session ended before an error");
                errored = true;
            }
            () = tokio::time::sleep_until(deadline) => {
                panic!("Timed out waiting for error and snapshot");
            }
        }
    }
}

pub(crate) async fn wait_for_prompt_count(observations: &ProviderObservations, expected: usize) {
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

pub(crate) fn user_turn_text(turn: &Turn) -> Option<String> {
    turn.as_user().map(|user| user.text())
}

pub(crate) fn assistant_turn_text(turn: &Turn) -> Option<String> {
    turn.as_assistant()
        .map(|assistant| assistant.response_text())
}

pub(crate) fn assistant_reasoning_text(turn: &Turn) -> Option<String> {
    turn.as_assistant().map(|assistant| {
        assistant
            .items()
            .iter()
            .filter_map(|item| match &**item {
                miso::agent::types::Item::Reasoning(reasoning) => Some(reasoning.text()),
                miso::agent::types::Item::Response(_) | miso::agent::types::Item::Tool(_) => None,
            })
            .collect()
    })
}

pub(crate) fn assistant_reasoning_encrypted_content(turn: &Turn) -> Option<&str> {
    turn.as_assistant()?
        .items()
        .iter()
        .find_map(|item| match &**item {
            miso::agent::types::Item::Reasoning(reasoning) => reasoning.encrypted_content(),
            miso::agent::types::Item::Response(_) | miso::agent::types::Item::Tool(_) => None,
        })
}

pub(crate) fn assistant_turn_status(turn: &Turn) -> Option<TurnStatus> {
    turn.as_assistant().map(|assistant| assistant.status())
}

pub(crate) fn assistant_turn_ended_at(turn: &Turn) -> Option<Option<chrono::DateTime<Utc>>> {
    turn.as_assistant().map(|assistant| assistant.ended_at())
}

pub(crate) fn provider_tool_items(turn: &Turn) -> Vec<&miso::agent::types::ToolItem> {
    turn.as_assistant()
        .map(|assistant| {
            assistant
                .items()
                .iter()
                .filter_map(|item| match &**item {
                    miso::agent::types::Item::Tool(tool) => Some(tool),
                    miso::agent::types::Item::Response(_)
                    | miso::agent::types::Item::Reasoning(_) => None,
                })
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn hanging_write_events(count: usize) -> Vec<ProviderEvent> {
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

pub(crate) fn provider_tools_are_terminal(
    session: &Session,
    turn_index: usize,
    count: usize,
) -> bool {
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

pub(crate) fn user_turn_status(turn: &Turn) -> Option<UserTurnStatus> {
    turn.as_user().map(|user| user.status())
}
