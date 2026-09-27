use crate::agent::definitions::AgentCatalog;
use crate::agent::protocol::{AgentError, AgentEvent, Command};
use crate::agent::session_runtime::{SessionRuntime, StartupSessionMode};
use crate::agent::types::{
    AssignmentProvenance, CallSettings, DelegatedAssignment, DelegationMetadata, RunOutcome,
    Session,
};
use crate::config::ToolLimits;
use crate::instructions::InstructionSet;
use crate::prompt::PromptMode;
use crate::provider::factory::ProviderPool;
use crate::provider::trait_def::Provider;
use crate::session_store::SessionStore;
use crate::tool::{SharedAdmission, ToolRegistry};
use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use tokio::sync::{mpsc, oneshot};
use tokio::task::{JoinHandle, JoinSet};
use uuid::Uuid;

/// Snapshot at the root tool invocation boundary, never shared mutable settings.
#[derive(Clone)]
pub(crate) struct LaunchContext {
    pub provider: String,
    pub settings: CallSettings,
    pub mode: PromptMode,
    pub instructions: InstructionSet,
    pub tools: Arc<ToolRegistry>,
}

pub(crate) struct SpawnRequest {
    pub definition: String,
    pub assignment: String,
    pub label: String,
    /// The originating provider tool-call identity, retained for attribution.
    pub spawn_tool_call_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SpawnReceipt {
    pub child_session_id: Uuid,
    pub definition: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum StopStatus {
    Cancelling,
    Terminal(RunOutcome),
}

/// Root identity is immutable even when these messages are consumed after navigation.
#[derive(Debug)]
pub(crate) enum ChildEvent {
    Event {
        delegating_session_id: Uuid,
        child_session_id: Uuid,
        event: AgentEvent,
    },
    Finished {
        delegating_session_id: Uuid,
        child_session_id: Uuid,
        result: Result<Session, AgentError>,
    },
}

pub(crate) struct CoordinatorConfig {
    pub delegating_session_id: Uuid,
    pub store: SessionStore,
    pub catalog: Arc<AgentCatalog>,
    pub limits: ToolLimits,
    pub admission: SharedAdmission,
    pub max_concurrent: usize,
}

type Reply<T> = oneshot::Sender<Result<T, AgentError>>;
enum Request {
    Spawn(SpawnRequest, Box<LaunchContext>, Reply<SpawnReceipt>),
    Stop(Uuid, Reply<StopStatus>),
    Command(Uuid, Command, Reply<()>),
    Drain {
        close: bool,
        reply: Option<Reply<()>>,
    },
}

#[derive(Clone)]
pub(crate) struct SubagentHandle {
    tx: mpsc::UnboundedSender<Request>,
}
impl SubagentHandle {
    pub async fn spawn(
        &self,
        request: SpawnRequest,
        context: LaunchContext,
    ) -> Result<SpawnReceipt, AgentError> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(Request::Spawn(request, Box::new(context), tx))
            .map_err(|_| closed())?;
        rx.await.map_err(|_| closed())?
    }
    /// Requests cancellation immediately; capacity remains reserved until cleanup finishes.
    pub async fn stop(&self, id: Uuid) -> Result<StopStatus, AgentError> {
        let (tx, rx) = oneshot::channel();
        self.tx.send(Request::Stop(id, tx)).map_err(|_| closed())?;
        rx.await.map_err(|_| closed())?
    }
}

/// Only the root owner can drain children or route approval decisions.
pub(crate) struct SubagentCoordinator {
    pub delegating_session_id: Uuid,
    handle: SubagentHandle,
    task: Option<JoinHandle<()>>,
}
impl SubagentCoordinator {
    pub fn new(
        config: CoordinatorConfig,
        providers: ProviderPool,
    ) -> (Self, mpsc::UnboundedReceiver<ChildEvent>) {
        Self::start_with(config, move |provider| {
            let providers = providers.clone();
            async move { providers.get(&provider).await.map_err(AgentError::from) }
        })
    }
    pub(crate) fn start_with<P, F, Fut>(
        config: CoordinatorConfig,
        resolve: F,
    ) -> (Self, mpsc::UnboundedReceiver<ChildEvent>)
    where
        P: Provider + Send + Sync + 'static,
        F: Fn(String) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Arc<P>, AgentError>> + Send + 'static,
    {
        let (tx, rx) = mpsc::unbounded_channel();
        let (events, event_rx) = mpsc::unbounded_channel();
        let delegating_session_id = config.delegating_session_id;
        let task = tokio::spawn(coordinate(config, Arc::new(resolve), rx, events));
        (
            Self {
                delegating_session_id,
                handle: SubagentHandle { tx },
                task: Some(task),
            },
            event_rx,
        )
    }
    pub fn handle(&self) -> SubagentHandle {
        self.handle.clone()
    }
    pub async fn command(&self, id: Uuid, command: Command) -> Result<(), AgentError> {
        if !matches!(
            command,
            Command::ToolApproval { .. } | Command::ExecuteApprovedTools
        ) {
            return Err(AgentError::Other(
                "children accept only approval commands".into(),
            ));
        }
        let (tx, rx) = oneshot::channel();
        self.handle
            .tx
            .send(Request::Command(id, command, tx))
            .map_err(|_| closed())?;
        rx.await.map_err(|_| closed())?
    }
    pub async fn cancel_all(&self) -> Result<(), AgentError> {
        self.drain(false).await
    }

    /// Signal child cancellation before the root begins its own cleanup.
    pub fn request_cancel_all(&self) -> Result<(), AgentError> {
        self.handle
            .tx
            .send(Request::Drain {
                close: false,
                reply: None,
            })
            .map_err(|_| closed())
    }
    async fn drain(&self, close: bool) -> Result<(), AgentError> {
        let (tx, rx) = oneshot::channel();
        self.handle
            .tx
            .send(Request::Drain {
                close,
                reply: Some(tx),
            })
            .map_err(|_| closed())?;
        rx.await.map_err(|_| closed())?
    }
    pub async fn shutdown(mut self) -> Result<(), AgentError> {
        self.drain(true).await?;
        if let Some(task) = self.task.take() {
            task.await
                .map_err(|err| AgentError::Other(err.to_string()))?;
        }
        Ok(())
    }
}
impl Drop for SubagentCoordinator {
    fn drop(&mut self) {
        // Dropping the root owner cannot leave cloned tool handles accepting new work.
        let _ = self.handle.tx.send(Request::Drain {
            close: true,
            reply: None,
        });
    }
}
fn closed() -> AgentError {
    AgentError::Other("subagent coordinator is closed".into())
}
fn unknown() -> AgentError {
    AgentError::Other("unknown child or child belongs to another Session".into())
}

async fn coordinate<P, F, Fut>(
    config: CoordinatorConfig,
    resolve: Arc<F>,
    mut requests: mpsc::UnboundedReceiver<Request>,
    events: mpsc::UnboundedSender<ChildEvent>,
) where
    P: Provider + Send + Sync + 'static,
    F: Fn(String) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Arc<P>, AgentError>> + Send + 'static,
{
    let mut active = HashMap::<Uuid, mpsc::UnboundedSender<Command>>::new();
    let mut terminal = HashMap::new();
    let mut tasks = JoinSet::<(Uuid, Option<Result<Session, AgentError>>)>::new();
    // Stop, for an id neither active nor terminal, reads the store to check whether
    // it's a persisted-but-forgotten child. That's blocking disk I/O; running it here
    // directly would stall Spawn/Stop/Command/Drain for every other child while it's
    // in flight, so it goes through spawn_blocking and rejoins via this JoinSet.
    let mut stop_lookups =
        JoinSet::<(Uuid, Reply<StopStatus>, Result<StopStatus, AgentError>)>::new();
    let mut draining = false;
    let mut closing = false;
    let mut waiters = Vec::<Reply<()>>::new();
    loop {
        if draining && active.is_empty() {
            for reply in waiters.drain(..) {
                let _ = reply.send(Ok(()));
            }
            if closing {
                break;
            }
            draining = false;
        }
        tokio::select! {
            biased;
            Some(completion) = tasks.join_next(), if !tasks.is_empty() => {
                let (id, result) = completion.expect("child wrapper catches panics");
                active.remove(&id);
                if let Some(result) = result {
                    let outcome = match &result {
                        Ok(session) => session.delegation().and_then(|metadata| metadata.outcome.clone()),
                        Err(error) => Some(RunOutcome::Failed { error: error.to_string(), incomplete_response: String::new() }),
                    };
                    if let Some(outcome) = outcome { terminal.insert(id, outcome); }
                    let _ = events.send(ChildEvent::Finished { delegating_session_id: config.delegating_session_id, child_session_id: id, result });
                }
            }
            Some(completion) = stop_lookups.join_next(), if !stop_lookups.is_empty() => {
                let (id, reply, outcome) = completion.expect("stop lookup task panicked");
                if let Ok(StopStatus::Terminal(ref result)) = outcome {
                    terminal.insert(id, result.clone());
                }
                let _ = reply.send(outcome);
            }
            request = requests.recv(), if !closing => match request {
                Some(Request::Spawn(request, context, reply)) => {
                    if draining {
                        let _ = reply.send(Err(closed()));
                        continue;
                    }
                    if active.len() >= config.max_concurrent {
                        let _ = reply.send(Err(AgentError::Other("maximum concurrent subagents reached".into())));
                        continue;
                    }
                    let Some(definition) = config.catalog.get(&request.definition) else {
                        let _ = reply.send(Err(AgentError::Config(format!("unknown agent definition '{}'", request.definition))));
                        continue;
                    };
                    if request.assignment.trim().is_empty() {
                        let _ = reply.send(Err(AgentError::Config("assignment must not be empty".into())));
                        continue;
                    }
                    let settings = definition.resolve(
                        &context.provider, &context.settings, &context.mode,
                        &context.instructions, &context.tools,
                    );
                    if settings.call_settings.model.trim().is_empty() {
                        let _ = reply.send(Err(AgentError::Config("child model must not be empty".into())));
                        continue;
                    }
                    let mut session = Session::with_settings(settings.call_settings.clone());
                    let id = session.id();
                    session.delegation = Some(Box::new(DelegationMetadata {
                        delegating_session_id: config.delegating_session_id,
                        spawn_tool_call_id: request.spawn_tool_call_id,
                        definition: request.definition,
                        color: definition.color,
                        assignment: DelegatedAssignment {
                            provenance: AssignmentProvenance::DelegatingAssistant,
                            text: request.assignment,
                        },
                        label: request.label,
                        outcome: None,
                    }));
                    let (command_tx, command_rx) = mpsc::unbounded_channel();
                    // Registration is the reservation: startup and cleanup both count.
                    active.insert(id, command_tx);
                    let resolve = resolve.clone();
                    let store = config.store.clone();
                    let limits = config.limits.clone();
                    let admission = config.admission.clone();
                    let events = events.clone();
                    tasks.spawn(async move {
                        use futures::FutureExt;
                        let result = std::panic::AssertUnwindSafe(launch(
                            session, settings, store, resolve, command_rx, reply,
                            events, limits, admission,
                        )).catch_unwind().await;
                        (id, result.unwrap_or_else(|_| Some(Err(AgentError::Other("child task panicked".into())))))
                    });
                }
                Some(Request::Stop(id, reply)) => {
                    if let Some(commands) = active.get(&id) {
                        let _ = commands.send(Command::Cancel);
                        let _ = reply.send(Ok(StopStatus::Cancelling));
                    } else if let Some(outcome) = terminal.get(&id) {
                        let _ = reply.send(Ok(StopStatus::Terminal(outcome.clone())));
                    } else {
                        let store = config.store.clone();
                        let delegating_session_id = config.delegating_session_id;
                        stop_lookups.spawn(async move {
                            let joined = tokio::task::spawn_blocking(move || {
                                store.read_child(delegating_session_id, id)
                            })
                            .await;
                            let record = joined.ok().and_then(|read| read.ok());
                            let persisted = record.and_then(|record| {
                                let metadata = record.session.delegation()?;
                                (metadata.delegating_session_id == delegating_session_id)
                                    .then(|| metadata.outcome.clone()).flatten()
                            });
                            let outcome = persisted.map(StopStatus::Terminal).ok_or_else(unknown);
                            (id, reply, outcome)
                        });
                    }
                }
                Some(Request::Command(id, command, reply)) => {
                    let result = active.get(&id).ok_or_else(unknown).and_then(|commands| commands.send(command).map_err(|_| closed()));
                    let _ = reply.send(result);
                }
                Some(Request::Drain { close, reply }) => {
                    draining = true; closing |= close;
                    if let Some(reply) = reply { waiters.push(reply); }
                    for commands in active.values() { let _ = commands.send(Command::Cancel); }
                }
                None => { draining = true; closing = true; for commands in active.values() { let _ = commands.send(Command::Cancel); } }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn launch<P, F, Fut>(
    mut session: Session,
    settings: crate::agent::definitions::ChildSettings,
    store: SessionStore,
    resolve: Arc<F>,
    mut commands: mpsc::UnboundedReceiver<Command>,
    mut reply: Reply<SpawnReceipt>,
    events: mpsc::UnboundedSender<ChildEvent>,
    limits: ToolLimits,
    admission: SharedAdmission,
) -> Option<Result<Session, AgentError>>
where
    P: Provider + Send + Sync + 'static,
    F: Fn(String) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Arc<P>, AgentError>> + Send + 'static,
{
    let provider = tokio::select! {
        biased;
        _ = reply.closed() => return None,
        _ = commands.recv() => { let _ = reply.send(Err(AgentError::Other("child launch cancelled".into()))); return None; }
        result = resolve(settings.provider.clone()) => match result { Ok(provider) => provider, Err(error) => { let _ = reply.send(Err(error)); return None; } }
    };
    // Session creation and the first persist are blocking std::fs calls; this task
    // already runs off the coordinator's own loop, but still shouldn't tie up a
    // tokio worker thread for disk I/O.
    let persisted_session = session.clone();
    let prepared = tokio::task::spawn_blocking(move || {
        SessionRuntime::start(store, StartupSessionMode::New).and_then(|(mut runtime, _)| {
            runtime.persist(&persisted_session)?;
            Ok(runtime)
        })
    })
    .await;
    let mut runtime = match prepared {
        Ok(Ok(runtime)) => runtime,
        Ok(Err(error)) => {
            let _ = reply.send(Err(AgentError::Other(error.to_string())));
            return None;
        }
        Err(join_error) => {
            let _ = reply.send(Err(AgentError::Other(join_error.to_string())));
            return None;
        }
    };
    let metadata = session
        .delegation()
        .expect("coordinator created child metadata");
    let parent = metadata.delegating_session_id;
    let id = session.id();
    if reply
        .send(Ok(SpawnReceipt {
            child_session_id: id,
            definition: metadata.definition.clone(),
            label: metadata.label.clone(),
        }))
        .is_err()
    {
        session.delegation_mut().expect("child metadata").outcome =
            Some(crate::agent::types::RunOutcome::Cancelled {
                incomplete_response: String::new(),
            });
        return Some(
            tokio::task::spawn_blocking(move || {
                runtime
                    .persist(&session)
                    .map(|_| session)
                    .map_err(|error| AgentError::Other(error.to_string()))
            })
            .await
            .unwrap_or_else(|join_error| Err(AgentError::Other(join_error.to_string()))),
        );
    }
    let (event_tx, mut event_rx) = mpsc::channel(64);
    let task = crate::agent::loop_task::child_task(
        commands, event_tx, provider, session, runtime, settings, limits, admission,
    );
    tokio::pin!(task);
    // `SessionSnapshot` carries a full cloned Session and fires on every streamed
    // token; forwarding every one into the coordinator's unbounded channel grows
    // it unboundedly if the root falls behind. Coalesce to the latest snapshot,
    // flushed on this tick, while every other event (approvals, errors, the
    // terminal Finished) still forwards immediately, unbuffered.
    let mut snapshot_tick = tokio::time::interval(std::time::Duration::from_millis(250));
    snapshot_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut pending_snapshot: Option<AgentEvent> = None;
    let result = loop {
        tokio::select! {
            result = &mut task => break result,
            Some(event) = event_rx.recv() => {
                if matches!(event, AgentEvent::SessionSnapshot(_)) {
                    pending_snapshot = Some(event);
                } else {
                    let _ = events.send(ChildEvent::Event { delegating_session_id: parent, child_session_id: id, event });
                }
            }
            _ = snapshot_tick.tick() => {
                if let Some(event) = pending_snapshot.take() {
                    let _ = events.send(ChildEvent::Event { delegating_session_id: parent, child_session_id: id, event });
                }
            }
        }
    };
    // The terminal Finished event below carries its own full Session, superseding
    // any snapshot still pending here.
    while let Ok(event) = event_rx.try_recv() {
        if matches!(event, AgentEvent::SessionSnapshot(_)) {
            continue;
        }
        let _ = events.send(ChildEvent::Event {
            delegating_session_id: parent,
            child_session_id: id,
            event,
        });
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::projection::PromptProjection;
    use crate::agent::types::RunOutcome;
    use crate::project::Project;
    use crate::provider::types::ProviderEvent;
    use futures::Stream;
    use std::num::NonZeroUsize;
    use std::pin::Pin;

    struct Pending;
    impl Provider for Pending {
        async fn stream(
            &self,
            _: Uuid,
            _: &PromptProjection,
            _: &CallSettings,
        ) -> Pin<Box<dyn Stream<Item = ProviderEvent> + Send>> {
            Box::pin(futures::stream::pending())
        }
    }
    fn context() -> LaunchContext {
        LaunchContext {
            provider: "test".into(),
            settings: CallSettings::default(),
            mode: crate::prompt::PromptModeRegistry::built_in()
                .get("code")
                .unwrap()
                .clone(),
            instructions: InstructionSet::default(),
            tools: Arc::new(ToolRegistry::default()),
        }
    }
    fn request() -> SpawnRequest {
        SpawnRequest {
            definition: "general".into(),
            assignment: "inspect".into(),
            label: "inspection".into(),
            spawn_tool_call_id: Uuid::new_v4().to_string(),
        }
    }
    fn fixture(
        limit: usize,
    ) -> (
        tempfile::TempDir,
        SubagentCoordinator,
        mpsc::UnboundedReceiver<ChildEvent>,
        SessionStore,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(
            dir.path().to_owned(),
            Project::from_cwd(dir.path()).unwrap(),
        );
        let config = CoordinatorConfig {
            delegating_session_id: Uuid::new_v4(),
            store: store.clone(),
            catalog: Arc::new(AgentCatalog::default()),
            limits: ToolLimits::default(),
            admission: SharedAdmission::new(NonZeroUsize::new(4).unwrap()),
            max_concurrent: limit,
        };
        let (owner, events) =
            SubagentCoordinator::start_with(config, |_| async { Ok(Arc::new(Pending)) });
        (dir, owner, events, store)
    }
    #[tokio::test]
    async fn concurrent_launches_reserve_four_slots_and_reject_fifth() {
        let (_dir, owner, _events, store) = fixture(4);
        let mut launches = tokio::task::JoinSet::new();
        for _ in 0..5 {
            let handle = owner.handle();
            launches.spawn(async move { handle.spawn(request(), context()).await });
        }
        let mut receipts = vec![];
        let mut failures = 0;
        while let Some(result) = launches.join_next().await {
            match result.unwrap() {
                Ok(receipt) => receipts.push(receipt),
                Err(_) => failures += 1,
            }
        }
        assert_eq!(receipts.len(), 4);
        assert_eq!(failures, 1);
        let parent = owner.delegating_session_id;
        for receipt in &receipts {
            assert!(
                store
                    .read_child(parent, receipt.child_session_id)
                    .unwrap()
                    .session
                    .delegation()
                    .unwrap()
                    .outcome
                    .is_none()
            );
        }
        owner.shutdown().await.unwrap();
        for receipt in receipts {
            assert!(matches!(
                store
                    .read_child(parent, receipt.child_session_id)
                    .unwrap()
                    .session
                    .delegation()
                    .unwrap()
                    .outcome,
                Some(RunOutcome::Cancelled { .. })
            ));
        }
    }
    #[tokio::test]
    async fn targeted_stop_is_idempotent_and_rejects_foreign_ids() {
        let (_dir, owner, mut events, _store) = fixture(2);
        let handle = owner.handle();
        let a = handle.spawn(request(), context()).await.unwrap();
        let b = handle.spawn(request(), context()).await.unwrap();
        assert!(handle.stop(Uuid::new_v4()).await.is_err());
        assert_eq!(
            handle.stop(a.child_session_id).await.unwrap(),
            StopStatus::Cancelling
        );
        loop {
            if let ChildEvent::Finished {
                child_session_id, ..
            } = events.recv().await.unwrap()
            {
                assert_eq!(child_session_id, a.child_session_id);
                break;
            }
        }
        assert_eq!(
            handle.stop(a.child_session_id).await.unwrap(),
            StopStatus::Terminal(RunOutcome::Cancelled {
                incomplete_response: String::new()
            })
        );
        assert_eq!(
            handle.stop(b.child_session_id).await.unwrap(),
            StopStatus::Cancelling
        );
        owner.shutdown().await.unwrap();
    }
    #[tokio::test]
    async fn validation_and_persistence_failure_release_reservation() {
        let (dir, owner, _events, store) = fixture(1);
        let handle = owner.handle();
        let mut bad = request();
        bad.definition = "missing".into();
        assert!(handle.spawn(bad, context()).await.is_err());
        // Make the store root unusable after project identification.
        let moved = dir.path().with_extension("blocked-test");
        std::fs::rename(dir.path(), &moved).unwrap();
        std::fs::write(dir.path(), "blocked").unwrap();
        assert!(handle.spawn(request(), context()).await.is_err());
        std::fs::remove_file(dir.path()).unwrap();
        std::fs::rename(&moved, dir.path()).unwrap();
        let receipt = handle.spawn(request(), context()).await.unwrap();
        assert_eq!(
            store.children(owner.delegating_session_id).unwrap().len(),
            1
        );
        assert!(
            store
                .read_child(owner.delegating_session_id, receipt.child_session_id)
                .is_ok()
        );
        owner.shutdown().await.unwrap();
    }
    #[tokio::test]
    async fn cancel_all_drains_and_allows_new_work_with_original_attribution() {
        let (_dir, owner, mut events, store) = fixture(1);
        let handle = owner.handle();
        let a = handle.spawn(request(), context()).await.unwrap();
        owner.cancel_all().await.unwrap();
        assert!(
            store
                .read_child(owner.delegating_session_id, a.child_session_id)
                .unwrap()
                .session
                .delegation()
                .unwrap()
                .outcome
                .is_some()
        );
        let b = handle.spawn(request(), context()).await.unwrap();
        assert_ne!(a.child_session_id, b.child_session_id);
        let parent = owner.delegating_session_id;
        owner.shutdown().await.unwrap();
        while let Some(event) = events.recv().await {
            match event {
                ChildEvent::Event {
                    delegating_session_id,
                    ..
                }
                | ChildEvent::Finished {
                    delegating_session_id,
                    ..
                } => assert_eq!(delegating_session_id, parent),
            }
        }
        assert!(handle.spawn(request(), context()).await.is_err());
    }
    fn config(dir: &tempfile::TempDir) -> CoordinatorConfig {
        CoordinatorConfig {
            delegating_session_id: Uuid::new_v4(),
            store: SessionStore::new(
                dir.path().to_owned(),
                Project::from_cwd(dir.path()).unwrap(),
            ),
            catalog: Arc::new(AgentCatalog::default()),
            limits: ToolLimits::default(),
            admission: SharedAdmission::new(NonZeroUsize::new(4).unwrap()),
            max_concurrent: 1,
        }
    }
    #[tokio::test]
    async fn shutdown_cancels_pending_credentials_without_waiting_for_resolution() {
        let dir = tempfile::tempdir().unwrap();
        let config = config(&dir);
        let store = config.store.clone();
        let parent = config.delegating_session_id;
        let entered = Arc::new(tokio::sync::Notify::new());
        let signal = entered.clone();
        let (owner, _events) = SubagentCoordinator::start_with(config, move |_| {
            let signal = signal.clone();
            async move {
                signal.notify_one();
                std::future::pending::<Result<Arc<Pending>, AgentError>>().await
            }
        });
        let handle = owner.handle();
        let launch = tokio::spawn(async move { handle.spawn(request(), context()).await });
        entered.notified().await;
        // A queued fifth-style request cannot wait for credential resolution either.
        assert!(
            owner
                .handle()
                .spawn(request(), context())
                .await
                .unwrap_err()
                .to_string()
                .contains("maximum")
        );
        tokio::time::timeout(std::time::Duration::from_secs(2), owner.shutdown())
            .await
            .unwrap()
            .unwrap();
        assert!(launch.await.unwrap().is_err());
        assert!(store.children(parent).unwrap().is_empty());
    }
    #[tokio::test]
    async fn credentials_failure_leaves_no_orphan_and_releases_slot() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let dir = tempfile::tempdir().unwrap();
        let config = config(&dir);
        let store = config.store.clone();
        let parent = config.delegating_session_id;
        let attempts = AtomicUsize::new(0);
        let (owner, _events) = SubagentCoordinator::start_with(config, move |_| {
            let fail = attempts.fetch_add(1, Ordering::SeqCst) == 0;
            async move {
                if fail {
                    Err(AgentError::Config("credentials unavailable".into()))
                } else {
                    Ok(Arc::new(Pending))
                }
            }
        });
        assert!(owner.handle().spawn(request(), context()).await.is_err());
        assert!(store.children(parent).unwrap().is_empty());
        owner.handle().spawn(request(), context()).await.unwrap();
        owner.shutdown().await.unwrap();
        assert_eq!(store.children(parent).unwrap().len(), 1);
    }
    #[tokio::test]
    async fn abandoned_startup_receipt_prevents_model_execution() {
        let dir = tempfile::tempdir().unwrap();
        let config = config(&dir);
        let store = config.store.clone();
        let parent = config.delegating_session_id;
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let (signal, gate) = (entered.clone(), release.clone());
        let (owner, mut events) = SubagentCoordinator::start_with(config, move |_| {
            let (signal, gate) = (signal.clone(), gate.clone());
            async move {
                signal.notify_one();
                gate.notified().await;
                Ok(Arc::new(Pending))
            }
        });
        let handle = owner.handle();
        let launch = tokio::spawn(async move { handle.spawn(request(), context()).await });
        entered.notified().await;
        launch.abort();
        let _ = launch.await;
        release.notify_one();
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), events.recv())
                .await
                .is_err(),
            "abandoned startup must not begin model execution"
        );
        owner.shutdown().await.unwrap();
        assert!(store.children(parent).unwrap().is_empty());
    }
    #[tokio::test]
    async fn root_owner_drop_closes_cloned_handles_and_drains_children() {
        let (_dir, owner, mut events, store) = fixture(1);
        let handle = owner.handle();
        let receipt = handle.spawn(request(), context()).await.unwrap();
        let parent = owner.delegating_session_id;
        drop(owner);
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while let Some(event) = events.recv().await {
                if let ChildEvent::Finished {
                    child_session_id,
                    result,
                    ..
                } = event
                {
                    assert_eq!(child_session_id, receipt.child_session_id);
                    assert!(result.is_ok());
                }
            }
        })
        .await
        .unwrap();
        assert!(
            store
                .read_child(parent, receipt.child_session_id)
                .unwrap()
                .session
                .delegation()
                .unwrap()
                .outcome
                .is_some()
        );
        assert!(handle.spawn(request(), context()).await.is_err());
    }
    #[tokio::test]
    async fn only_owned_child_approval_commands_are_routed() {
        let (_dir, owner, _events, _store) = fixture(1);
        let id = owner
            .handle()
            .spawn(request(), context())
            .await
            .unwrap()
            .child_session_id;
        assert!(owner.command(id, Command::NewSession).await.is_err());
        assert!(
            owner
                .command(Uuid::new_v4(), Command::ExecuteApprovedTools)
                .await
                .is_err()
        );
        owner
            .command(
                id,
                Command::ToolApproval {
                    tool_item_id: Uuid::new_v4(),
                    approved: true,
                },
            )
            .await
            .unwrap();
        owner.shutdown().await.unwrap();
    }
    #[tokio::test]
    async fn model_execution_observes_durable_startup_and_completion_releases_capacity() {
        struct Completed {
            store: SessionStore,
            delegating_session_id: Uuid,
        }
        impl Provider for Completed {
            async fn stream(
                &self,
                id: Uuid,
                _: &PromptProjection,
                _: &CallSettings,
            ) -> Pin<Box<dyn Stream<Item = ProviderEvent> + Send>> {
                let record = self
                    .store
                    .read_child(self.delegating_session_id, id)
                    .expect("startup must be durable before inference");
                assert_eq!(
                    record.session.delegation().unwrap().color,
                    Some(crate::agent::types::AgentColor::Purple)
                );
                assert_eq!(record.session.delegation().unwrap().definition, "Reviewer");
                Box::pin(futures::stream::iter([
                    ProviderEvent::TextDelta("done".into()),
                    ProviderEvent::Done {
                        stop_reason: crate::provider::types::StopReason::EndTurn,
                    },
                ]))
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let mut config = config(&dir);
        std::fs::create_dir_all(dir.path().join("agents")).unwrap();
        std::fs::write(
            dir.path().join("agents/review.md"),
            "---\nname: Reviewer\ncolor: purple\ndescription: Review\n---\nReview.",
        )
        .unwrap();
        config.catalog = Arc::new(AgentCatalog::load(
            &dir.path().join("miso.toml"),
            dir.path(),
        ));
        let request = || SpawnRequest {
            definition: "Reviewer".into(),
            ..request()
        };
        let store = config.store.clone();
        let provider_store = store.clone();
        let delegating_session_id = config.delegating_session_id;
        let (owner, mut events) = SubagentCoordinator::start_with(config, move |_| {
            let store = provider_store.clone();
            async move {
                Ok(Arc::new(Completed {
                    store,
                    delegating_session_id,
                }))
            }
        });
        let first = owner.handle().spawn(request(), context()).await.unwrap();
        loop {
            if let ChildEvent::Finished {
                child_session_id,
                result,
                ..
            } = events.recv().await.unwrap()
            {
                assert_eq!(child_session_id, first.child_session_id);
                assert!(
                    matches!(result.unwrap().delegation().unwrap().outcome, Some(RunOutcome::Completed { ref response }) if response == "done")
                );
                break;
            }
        }
        assert_eq!(
            owner.handle().stop(first.child_session_id).await.unwrap(),
            StopStatus::Terminal(RunOutcome::Completed {
                response: "done".into()
            })
        );
        let second = owner.handle().spawn(request(), context()).await.unwrap();
        assert_ne!(first.child_session_id, second.child_session_id);
        owner.shutdown().await.unwrap();
    }
    #[tokio::test]
    async fn rapid_child_deltas_coalesce_into_fewer_snapshots_but_deliver_the_final_state() {
        const DELTAS: usize = 200;
        // A real (short) pause partway through crosses at least one snapshot-tick
        // boundary, so the test exercises the periodic flush, not just the "so fast
        // it all lands before the first tick" case.
        struct Bursty;
        impl Provider for Bursty {
            async fn stream(
                &self,
                _: Uuid,
                _: &PromptProjection,
                _: &CallSettings,
            ) -> Pin<Box<dyn Stream<Item = ProviderEvent> + Send>> {
                Box::pin(futures::stream::unfold(0usize, |i| async move {
                    if i == DELTAS / 2 {
                        tokio::time::sleep(std::time::Duration::from_millis(350)).await;
                    }
                    if i < DELTAS {
                        Some((ProviderEvent::TextDelta(format!("{i} ")), i + 1))
                    } else if i == DELTAS {
                        Some((
                            ProviderEvent::Done {
                                stop_reason: crate::provider::types::StopReason::EndTurn,
                            },
                            i + 1,
                        ))
                    } else {
                        None
                    }
                }))
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let (owner, mut events) =
            SubagentCoordinator::start_with(config(&dir), |_| async { Ok(Arc::new(Bursty)) });
        let receipt = owner.handle().spawn(request(), context()).await.unwrap();

        let mut snapshot_count = 0usize;
        let mut last_response = String::new();
        loop {
            match tokio::time::timeout(std::time::Duration::from_secs(5), events.recv())
                .await
                .expect("child must settle within the timeout")
                .unwrap()
            {
                ChildEvent::Event {
                    event: AgentEvent::SessionSnapshot(session),
                    ..
                } => {
                    snapshot_count += 1;
                    if let Some(crate::agent::types::Turn::Assistant(turn)) = session.turns().last()
                    {
                        last_response = turn.response_text();
                    }
                }
                ChildEvent::Finished {
                    child_session_id,
                    result,
                    ..
                } => {
                    assert_eq!(child_session_id, receipt.child_session_id);
                    let outcome = result.unwrap().delegation().unwrap().outcome.clone();
                    if let Some(RunOutcome::Completed { response }) = outcome {
                        last_response = response;
                    }
                    break;
                }
                _ => {}
            }
        }
        assert!(
            snapshot_count > 0,
            "the periodic flush must deliver at least one coalesced snapshot \
             while the child is still working"
        );
        // Uncoalesced, this scenario delivers well over 100 snapshots (measured:
        // 143); coalesced, it delivers a small handful bounded by the number of
        // ~250ms tick windows crossed (measured: 1). 20 leaves generous margin
        // for scheduling variance while still failing hard if coalescing regresses.
        assert!(
            snapshot_count < 20,
            "expected coalescing to reduce {DELTAS} deltas to a handful of \
             snapshots, got {snapshot_count}"
        );
        let expected_final: String = (0..DELTAS).map(|i| format!("{i} ")).collect();
        assert_eq!(last_response, expected_final);
        owner.shutdown().await.unwrap();
    }
    #[tokio::test]
    async fn terminal_stop_survives_coordinator_recreation_without_accepting_foreign_children() {
        let (dir, owner, _events, store) = fixture(1);
        let parent = owner.delegating_session_id;
        let id = owner
            .handle()
            .spawn(request(), context())
            .await
            .unwrap()
            .child_session_id;
        owner.shutdown().await.unwrap();
        let mut resumed_config = config(&dir);
        resumed_config.delegating_session_id = parent;
        let (resumed, _events) =
            SubagentCoordinator::start_with(resumed_config, |_| async { Ok(Arc::new(Pending)) });
        assert_eq!(
            resumed.handle().stop(id).await.unwrap(),
            StopStatus::Terminal(
                store
                    .read_child(parent, id)
                    .unwrap()
                    .session
                    .delegation()
                    .unwrap()
                    .outcome
                    .clone()
                    .unwrap()
            )
        );
        resumed.shutdown().await.unwrap();
        let (foreign, _events) =
            SubagentCoordinator::start_with(config(&dir), |_| async { Ok(Arc::new(Pending)) });
        assert!(foreign.handle().stop(id).await.is_err());
        foreign.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn concurrent_stop_lookups_for_the_same_unknown_id_both_resolve() {
        // The store-read fallback in Stop now runs through spawn_blocking and
        // rejoins via a JoinSet, so two Stop requests for the same id can have
        // lookups in flight at once; both must still resolve correctly rather
        // than panicking or leaving one hanging.
        let (_dir, owner, _events, _store) = fixture(1);
        let unknown = uuid::Uuid::new_v4();
        let handle = owner.handle();
        let first = handle.clone();
        let second = handle.clone();
        let (a, b) = tokio::join!(
            tokio::spawn(async move { first.stop(unknown).await }),
            tokio::spawn(async move { second.stop(unknown).await }),
        );
        assert!(a.unwrap().is_err());
        assert!(b.unwrap().is_err());
        owner.shutdown().await.unwrap();
    }
}
