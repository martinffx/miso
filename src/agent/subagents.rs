use crate::agent::definitions::AgentCatalog;
use crate::agent::live_session::LiveSession;
use crate::agent::protocol::{AgentError, AgentEvent, Command};
use crate::agent::shell_permissions::ShellPermissions;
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
    /// Read access to the root's shell Permission Rules, handed to every child loop. Children
    /// never receive the writer.
    pub shell_rules: ShellPermissions,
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
    /// Test support: a barrier on each child's background saver, so a test can wait for a
    /// child's record to be written before reading it.
    #[cfg(test)]
    flushers: ChildFlushers,
}

/// The flush barriers of every child this coordinator launched.
#[cfg(test)]
pub(crate) type ChildFlushers = Arc<std::sync::Mutex<Vec<crate::agent::live_session::FlushHandle>>>;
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
        #[cfg(test)]
        let flushers = ChildFlushers::default();
        let task = tokio::spawn(coordinate(
            config,
            Arc::new(resolve),
            rx,
            events,
            #[cfg(test)]
            flushers.clone(),
        ));
        (
            Self {
                delegating_session_id,
                handle: SubagentHandle { tx },
                task: Some(task),
                #[cfg(test)]
                flushers,
            },
            event_rx,
        )
    }
    pub fn handle(&self) -> SubagentHandle {
        self.handle.clone()
    }

    /// Test support: waits until every launched child's latest durable state is on disk.
    #[cfg(test)]
    pub(crate) async fn flush_children(&self) {
        let handles = self.flushers.lock().unwrap().clone();
        for handle in handles {
            handle.flush().await;
        }
    }
    pub async fn command(&self, id: Uuid, command: Command) -> Result<(), AgentError> {
        if !matches!(command, Command::ToolApproval { .. }) {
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

/// The coordinator loop's shutdown progress. `Draining` waits for active
/// children to finish before accepting new spawns again; `Closing` is a
/// draining that must not bounce back to `Active` once children finish, but
/// break the loop instead. `Closing` without `Draining` first is not a state
/// this type can express — matching the fact that a drain is always
/// requested at the same time a close is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum CoordinatorLifecycle {
    #[default]
    Active,
    Draining,
    Closing,
}

impl CoordinatorLifecycle {
    fn is_draining(self) -> bool {
        !matches!(self, CoordinatorLifecycle::Active)
    }

    fn is_closing(self) -> bool {
        matches!(self, CoordinatorLifecycle::Closing)
    }

    /// Requests a drain; `close` additionally requests a close. Closing is
    /// sticky: once requested, a later drain-only request cannot downgrade
    /// it back to a plain drain.
    fn request_drain(&mut self, close: bool) {
        *self = if close || self.is_closing() {
            CoordinatorLifecycle::Closing
        } else {
            CoordinatorLifecycle::Draining
        };
    }

    /// Clears a spent drain now that no children remain active. A pending
    /// close is never cleared this way — the coordinator loop breaks instead.
    fn clear_drain(&mut self) {
        if *self == CoordinatorLifecycle::Draining {
            *self = CoordinatorLifecycle::Active;
        }
    }
}

async fn coordinate<P, F, Fut>(
    config: CoordinatorConfig,
    resolve: Arc<F>,
    mut requests: mpsc::UnboundedReceiver<Request>,
    events: mpsc::UnboundedSender<ChildEvent>,
    #[cfg(test)] flushers: ChildFlushers,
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
    let mut lifecycle = CoordinatorLifecycle::Active;
    let mut waiters = Vec::<Reply<()>>::new();
    loop {
        if lifecycle.is_draining() && active.is_empty() {
            for reply in waiters.drain(..) {
                let _ = reply.send(Ok(()));
            }
            if lifecycle.is_closing() {
                break;
            }
            lifecycle.clear_drain();
        }
        tokio::select! {
            biased;
            Some(completion) = tasks.join_next(), if !tasks.is_empty() => {
                let (id, result) = completion.expect("child wrapper catches panics");
                active.remove(&id);
                if let Some(result) = result {
                    let outcome = match &result {
                        Ok(session) => session.delegation().and_then(|metadata| metadata.outcome().cloned()),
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
            request = requests.recv(), if !lifecycle.is_closing() => match request {
                Some(Request::Spawn(request, context, reply)) => {
                    if lifecycle.is_draining() {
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
                    let (definition_name, label) = (request.definition.clone(), request.label.clone());
                    let session = Session::delegated(settings.call_settings.clone(), DelegationMetadata::new(config.delegating_session_id, request.spawn_tool_call_id, request.definition, definition.color, DelegatedAssignment {
                            provenance: AssignmentProvenance::DelegatingAssistant,
                            text: request.assignment,
                        }, request.label));
                    let id = session.id();
                    let receipt = SpawnReceipt { child_session_id: id, definition: definition_name, label };
                    let parent = config.delegating_session_id;
                    let (command_tx, command_rx) = mpsc::unbounded_channel();
                    // Registration is the reservation: startup and cleanup both count.
                    active.insert(id, command_tx);
                    let resolve = resolve.clone();
                    let store = config.store.clone();
                    let limits = config.limits.clone();
                    let admission = config.admission.clone();
                    let shell_rules = config.shell_rules.clone();
                    let events = events.clone();
                    #[cfg(test)]
                    let flushers = flushers.clone();
                    tasks.spawn(async move {
                        use futures::FutureExt;
                        let result = std::panic::AssertUnwindSafe(launch(
                            session, receipt, parent, settings, store, resolve, command_rx, reply,
                            events, limits, admission, shell_rules,
                            #[cfg(test)] flushers,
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
                                    .then(|| metadata.outcome().cloned()).flatten()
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
                    lifecycle.request_drain(close);
                    if let Some(reply) = reply { waiters.push(reply); }
                    for commands in active.values() { let _ = commands.send(Command::Cancel); }
                }
                None => { lifecycle.request_drain(true); for commands in active.values() { let _ = commands.send(Command::Cancel); } }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn launch<P, F, Fut>(
    mut session: Session,
    receipt: SpawnReceipt,
    parent: uuid::Uuid,
    settings: crate::agent::definitions::ChildSettings,
    store: SessionStore,
    resolve: Arc<F>,
    mut commands: mpsc::UnboundedReceiver<Command>,
    mut reply: Reply<SpawnReceipt>,
    events: mpsc::UnboundedSender<ChildEvent>,
    limits: ToolLimits,
    admission: SharedAdmission,
    shell_rules: ShellPermissions,
    #[cfg(test)] flushers: ChildFlushers,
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
    let first_session = session.clone();
    let prepared = tokio::task::spawn_blocking(move || {
        LiveSession::start_child(store, first_session).map(|(runtime, _view)| runtime)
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
    #[cfg(test)]
    flushers.lock().unwrap().push(runtime.flush_handle());
    let id = receipt.child_session_id;
    if reply.send(Ok(receipt)).is_err() {
        if let Err(error) = session.settle_delegation(crate::agent::types::RunOutcome::Cancelled {
            incomplete_response: String::new(),
        }) {
            return Some(Err(AgentError::Other(error.to_string())));
        }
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
        commands,
        event_tx,
        provider,
        session,
        runtime,
        settings,
        limits,
        admission,
        shell_rules,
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
mod tests;
