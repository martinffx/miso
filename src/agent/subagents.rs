use crate::agent::agent_loop::ChildAutoApproval;
use crate::agent::definitions::AgentCatalog;
use crate::agent::live_session::attach::{Attachment, ChildFeeds, FeedHandle, Lagged, Start};
use crate::agent::live_session::{LiveSession, SharedReplies};
use crate::agent::protocol::{Action, AgentError, Command, ReplySender, RequestId};
use crate::agent::replica::Replica;
use crate::agent::shell_permissions::ShellPermissions;
use crate::agent::types::{
    AssignmentProvenance, CallSettings, DelegatedAssignment, DelegationMetadata, RunOutcome,
    Session,
};
use crate::config::ToolLimits;
use crate::identity::Same;
use crate::instructions::InstructionSet;
use crate::prompt::PromptMode;
use crate::provider::factory::ProviderPool;
use crate::provider::trait_def::Provider;
use crate::session_store::SessionStore;
use crate::tool::{SharedAdmission, ToolRegistry};
use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use tokio::sync::{mpsc, oneshot};
use tokio::task::{JoinHandle, JoinSet};
use uuid::Uuid;

/// Snapshot at the root tool invocation boundary, never shared mutable settings.
#[derive(Clone)]
pub(crate) struct LaunchContext {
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

/// A Cancel the coordinator sends to a child's loop. It names no turn: whoever asked (the root
/// loop's check, a drain, a model's stop) already decided to stop the child, and a child loop
/// does not compare turns.
fn cancel_child(id: Uuid) -> Command {
    Command::request(
        id,
        Action::Cancel {
            turn_id: Uuid::nil(),
        },
    )
}

/// A running child: where its loop reads commands, whether it still polls them, and the replies
/// it settled. The flag is cleared when `run_agent_loop` stops serving, before its cleanup and
/// final flush, so a command sent meanwhile is refused rather than queued for a task that will
/// never read it. The replies are shared with the child's Live Session for its whole life.
pub(crate) struct ActiveChild {
    commands: mpsc::UnboundedSender<Command>,
    servicing: Arc<AtomicBool>,
    replies: SharedReplies,
}

/// What a child's loop needs from its coordinator: the servicing flag it clears when it stops, and
/// the index it writes each settled reply into, shared with the coordinator.
pub(crate) struct ChildHandoff {
    pub(crate) servicing: Arc<AtomicBool>,
    pub(crate) replies: SharedReplies,
}

/// A finished child's terminal outcome, with the same shared reply index so a same-id retry
/// through the root still gets the child's original answer.
struct TerminalChild {
    outcome: RunOutcome,
    replies: SharedReplies,
}

/// Locks a mutex, tolerating a poisoned one: a child's reply index is only ever inserted into or
/// read, never left half-updated, so a panic elsewhere must not take the coordinator down with it.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Answers a command addressed to child `id`: replays a settled reply, hands the command to a
/// serving child, or refuses it. A request settled while this function is looking (before the
/// servicing flag is cleared, or before the queue send fails) is re-read from the shared index and
/// replayed, so a same-id retry never flips an `Accepted` into a `NotWaiting`.
fn deliver_child_command(
    active: &HashMap<Uuid, ActiveChild>,
    terminal: &HashMap<Uuid, TerminalChild>,
    id: Uuid,
    command: Command,
    client_reply: &ReplySender,
) -> ChildCommand {
    let request_id = match &command {
        Command::Request { request_id, .. } => *request_id,
        Command::Shutdown | Command::Reload(_) => return ChildCommand::Unknown,
    };
    // A retry of a request the child already settled is answered with the original reply,
    // whichever side of exit the child is on. The child wrote it into this index as it settled it.
    let indexed_reply = |replies: &SharedReplies| lock(replies).get(&request_id).cloned();
    let indexed = active
        .get(&id)
        .map(|child| &child.replies)
        .or_else(|| terminal.get(&id).map(|child| &child.replies))
        .and_then(indexed_reply);
    if let Some(original) = indexed {
        client_reply.send(original);
        return ChildCommand::Delivered;
    }
    match active.get(&id) {
        // A child that has stopped serving never reads the queue again. `finish_request` writes a
        // settled reply before `servicing` is cleared, so re-read once before refusing: a request
        // settled in that window is replayed, not refused.
        Some(child) if !child.servicing.load(Ordering::SeqCst) => {
            match indexed_reply(&child.replies) {
                Some(original) => {
                    client_reply.send(original);
                    ChildCommand::Delivered
                }
                None => ChildCommand::NotWaiting,
            }
        }
        Some(child) => match child.commands.send(command) {
            Ok(()) => ChildCommand::Delivered,
            // The child's queue closed; a request it settled just before exiting is in the index.
            // Re-read before refusing.
            Err(_) => match indexed_reply(&child.replies) {
                Some(original) => {
                    client_reply.send(original);
                    ChildCommand::Delivered
                }
                None => ChildCommand::NotWaiting,
            },
        },
        None if terminal.contains_key(&id) => ChildCommand::NotWaiting,
        None => ChildCommand::Unknown,
    }
}

/// What became of a command addressed to a child.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChildCommand {
    /// The child is running and now owns the request: it answers on its own effect.
    Delivered,
    /// The child's loop has ended: it cannot act on the command.
    NotWaiting,
    /// No running child has this id.
    Unknown,
}

/// Root identity is immutable even when these messages are consumed after navigation.
#[derive(Debug)]
pub(crate) enum ChildEvent {
    /// A child published a new version of its Session. The root swaps it into its live state.
    Session {
        delegating_session_id: Uuid,
        session: Session,
    },
    Finished {
        delegating_session_id: Uuid,
        child_session_id: Uuid,
        result: Result<Session, AgentError>,
    },
    /// A child asks the root to store the rules its user-approved call offered. The root is the
    /// only session that stores rules; the UI never sees this.
    RememberRules {
        delegating_session_id: Uuid,
        rules: Vec<crate::agent::shell_permissions::PermissionRule>,
    },
}

pub(crate) struct CoordinatorConfig {
    pub delegating_session_id: Uuid,
    /// The root's Client Environment, handed to every child loop.
    pub env: crate::project::ClientEnv,
    pub store: SessionStore,
    pub catalog: Arc<AgentCatalog>,
    pub limits: ToolLimits,
    pub admission: SharedAdmission,
    pub max_concurrent: usize,
    /// Read access to the root's shell Permission Rules, handed to every child loop. Children
    /// never receive the writer.
    pub shell_rules: ShellPermissions,
    /// The Model Catalog every child loop prices its usage with.
    pub models: crate::model_catalog::ModelCatalog,
    /// Read-only Auto Approval handle handed to every child loop; none when the root has no config.
    pub auto_approval: Option<ChildAutoApproval>,
}

/// The Coordinator fields `/reload` refreshes for future child launches.
#[derive(Clone)]
pub(crate) struct CoordinatorUpdate {
    pub catalog: Arc<AgentCatalog>,
    pub limits: ToolLimits,
    pub max_concurrent: usize,
    pub shell_rules: ShellPermissions,
}

type Reply<T> = oneshot::Sender<Result<T, AgentError>>;
enum Request {
    Spawn(SpawnRequest, Box<LaunchContext>, Reply<SpawnReceipt>),
    Stop(Uuid, Reply<StopStatus>),
    Command(Uuid, Box<Command>, Reply<ChildCommand>),
    Update(CoordinatorUpdate, Reply<()>),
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
    /// Test support: a barrier on each child's log writer, so a test can wait for a child's
    /// log lines to be written before reading them.
    #[cfg(test)]
    flushers: ChildFlushers,
}

/// The flush barriers of every child this coordinator launched.
#[cfg(test)]
pub(crate) type ChildFlushers = Arc<std::sync::Mutex<Vec<crate::agent::live_session::FlushHandle>>>;
impl SubagentCoordinator {
    /// `feeds` is the root's own `ChildFeeds`: each running child's feed is added to it.
    pub fn new(
        config: CoordinatorConfig,
        providers: ProviderPool,
        feeds: ChildFeeds,
    ) -> (Self, mpsc::UnboundedReceiver<ChildEvent>) {
        Self::spawn(
            config,
            move |provider| {
                let providers = providers.clone();
                async move { providers.get(&provider).await.map_err(AgentError::from) }
            },
            feeds,
        )
    }
    #[cfg(test)]
    pub(crate) fn start_with<P, F, Fut>(
        config: CoordinatorConfig,
        resolve: F,
        feeds: ChildFeeds,
    ) -> (Self, mpsc::UnboundedReceiver<ChildEvent>)
    where
        P: Provider + Send + Sync + 'static,
        F: Fn(String) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Arc<P>, AgentError>> + Send + 'static,
    {
        Self::spawn(config, resolve, feeds)
    }
    fn spawn<P, F, Fut>(
        config: CoordinatorConfig,
        resolve: F,
        feeds: ChildFeeds,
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
            feeds,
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
            handle.flush().await.unwrap();
        }
    }
    /// Hands a request addressed to child `id` to that child's loop, which opens the request
    /// scope and sends the one reply. Nothing is replied here: `NotWaiting` and `Unknown`
    /// leave `reply` unsent for the caller to answer.
    pub async fn command(
        &self,
        id: Uuid,
        request_id: RequestId,
        reply: ReplySender,
        action: Action,
    ) -> Result<ChildCommand, AgentError> {
        let command = Command::Request {
            request_id,
            session_id: id,
            reply,
            action,
        };
        let (tx, rx) = oneshot::channel();
        self.handle
            .tx
            .send(Request::Command(id, Box::new(command), tx))
            .map_err(|_| closed())?;
        rx.await.map_err(|_| closed())?
    }
    pub async fn update(&self, update: CoordinatorUpdate) -> Result<(), AgentError> {
        let (tx, rx) = oneshot::channel();
        self.handle
            .tx
            .send(Request::Update(update, tx))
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
    mut config: CoordinatorConfig,
    resolve: Arc<F>,
    mut requests: mpsc::UnboundedReceiver<Request>,
    events: mpsc::UnboundedSender<ChildEvent>,
    feeds: ChildFeeds,
    #[cfg(test)] flushers: ChildFlushers,
) where
    P: Provider + Send + Sync + 'static,
    F: Fn(String) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Arc<P>, AgentError>> + Send + 'static,
{
    let mut active = HashMap::<Uuid, ActiveChild>::new();
    let mut terminal = HashMap::<Uuid, TerminalChild>::new();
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
                let child = active.remove(&id);
                feeds.remove(id);
                if let Some(result) = result {
                    let outcome = match &result {
                        Ok(session) => session.delegation().and_then(|metadata| metadata.outcome().cloned()),
                        Err(error) => Some(RunOutcome::Failed { error: error.to_string(), incomplete_response: String::new() }),
                    };
                    if let Some(outcome) = outcome {
                        // The child's Live Session wrote every settled reply into this same index,
                        // so a retry after exit finds the original answer.
                        let replies = child.map(|child| child.replies).unwrap_or_default();
                        terminal.insert(id, TerminalChild { outcome, replies });
                    }
                    let _ = events.send(ChildEvent::Finished { delegating_session_id: config.delegating_session_id, child_session_id: id, result });
                }
            }
            Some(completion) = stop_lookups.join_next(), if !stop_lookups.is_empty() => {
                let (id, reply, outcome) = completion.expect("stop lookup task panicked");
                if let Ok(StopStatus::Terminal(ref result)) = outcome {
                    terminal.insert(id, TerminalChild { outcome: result.clone(), replies: SharedReplies::default() });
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
                        &context.settings, &context.mode,
                        &context.instructions, &context.tools,
                    );
                    if settings.call_settings.model.model().trim().is_empty() {
                        let _ = reply.send(Err(AgentError::Config("child model must not be empty".into())));
                        continue;
                    }
                    let (definition_name, label) = (request.definition.clone(), request.label.clone());
                    let session = Session::delegated(settings.call_settings.clone(), DelegationMetadata::new(config.delegating_session_id, request.spawn_tool_call_id, request.definition, definition.color, DelegatedAssignment {
                            provenance: AssignmentProvenance::DelegatingAssistant,
                            text: request.assignment,
                        }, request.label).with_call_settings(&settings.call_settings));
                    let id = session.id();
                    let receipt = SpawnReceipt { child_session_id: id, definition: definition_name, label };
                    let parent = config.delegating_session_id;
                    let (command_tx, command_rx) = mpsc::unbounded_channel();
                    let servicing = Arc::new(AtomicBool::new(true));
                    // The replies the child settles, shared with it for its whole life and kept
                    // after it finishes so a same-id retry still gets the original answer.
                    let replies: SharedReplies = Arc::default();
                    // Registration is the reservation: startup and cleanup both count.
                    active.insert(id, ActiveChild {
                        commands: command_tx,
                        servicing: servicing.clone(),
                        replies: replies.clone(),
                    });
                    let handoff = ChildHandoff {
                        servicing,
                        replies,
                    };
                    let resolve = resolve.clone();
                    let store = config.store.clone();
                    let limits = config.limits.clone();
                    let admission = config.admission.clone();
                    let shell_rules = config.shell_rules.clone();
                    let models = config.models.clone();
                    let child_auto_approval = config.auto_approval.clone();
                    let env = config.env.clone();
                    let events = events.clone();
                    let feeds = feeds.clone();
                    #[cfg(test)]
                    let flushers = flushers.clone();
                    tasks.spawn(async move {
                        use futures::FutureExt;
                        let result = std::panic::AssertUnwindSafe(launch(
                            session, receipt, parent, settings, store, resolve, command_rx, reply,
                            events, limits, admission, shell_rules, models, child_auto_approval, env, handoff,
                            feeds,
                            #[cfg(test)] flushers,
                        )).catch_unwind().await;
                        (id, result.unwrap_or_else(|_| Some(Err(AgentError::Other("child task panicked".into())))))
                    });
                }
                Some(Request::Stop(id, reply)) => {
                    if let Some(commands) = active.get(&id) {
                        let _ = commands.commands.send(cancel_child(id));
                        let _ = reply.send(Ok(StopStatus::Cancelling));
                    } else if let Some(terminal) = terminal.get(&id) {
                        let _ = reply.send(Ok(StopStatus::Terminal(terminal.outcome.clone())));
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
                    let client_reply = match &*command {
                        Command::Request { reply, .. } => reply.clone(),
                        Command::Shutdown | Command::Reload(_) => {
                            let _ = reply.send(Ok(ChildCommand::Unknown));
                            continue;
                        }
                    };
                    let outcome =
                        deliver_child_command(&active, &terminal, id, *command, &client_reply);
                    let _ = reply.send(Ok(outcome));
                }
                Some(Request::Update(update, reply)) => {
                    config.catalog = update.catalog;
                    config.limits = update.limits;
                    config.max_concurrent = update.max_concurrent;
                    config.shell_rules = update.shell_rules;
                    let _ = reply.send(Ok(()));
                }
                Some(Request::Drain { close, reply }) => {
                    lifecycle.request_drain(close);
                    if let Some(reply) = reply { waiters.push(reply); }
                    for (id, child) in &active { let _ = child.commands.send(cancel_child(*id)); }
                }
                None => { lifecycle.request_drain(true); for (id, child) in &active { let _ = child.commands.send(cancel_child(*id)); } }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn launch<P, F, Fut>(
    session: Session,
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
    models: crate::model_catalog::ModelCatalog,
    child_auto_approval: Option<ChildAutoApproval>,
    env: crate::project::ClientEnv,
    handoff: ChildHandoff,
    feeds: ChildFeeds,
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
        result = resolve(settings.call_settings.model.provider().to_string()) => match result { Ok(provider) => provider, Err(error) => { let _ = reply.send(Err(error)); return None; } }
    };
    // Session creation and the first persist are blocking std::fs calls; this task
    // already runs off the coordinator's own loop, but still shouldn't tie up a
    // tokio worker thread for disk I/O.
    let first_session = session.clone();
    let prepared =
        tokio::task::spawn_blocking(move || LiveSession::start_child(store, first_session)).await;
    let mut live = match prepared {
        Ok(Ok(started)) => started,
        Ok(Err(error)) => {
            let _ = reply.send(Err(AgentError::Other(error.to_string())));
            return None;
        }
        Err(join_error) => {
            let _ = reply.send(Err(AgentError::Other(join_error.to_string())));
            return None;
        }
    };
    let feed = live.feed_handle();
    feeds.insert(session.id(), feed.clone());
    #[cfg(test)]
    flushers.lock().unwrap().push(live.flush_handle());
    if reply.send(Ok(receipt)).is_err() {
        // Settle through the Live Session and drop it on the blocking pool: its Drop syncs the
        // log, so the outcome is on disk before the root imports it. A failed write is only
        // logged (ADR-0011), so the outcome stays Cancelled.
        let settled = live.change(|draft| {
            draft.apply_decider(|s| {
                s.settle_delegation(crate::agent::types::RunOutcome::Cancelled {
                    incomplete_response: String::new(),
                })
            })
        });
        if let Err(error) = settled {
            return Some(Err(AgentError::Other(error.to_string())));
        }
        let session = live.session().clone();
        return Some(
            tokio::task::spawn_blocking(move || {
                drop(live);
                session
            })
            .await
            .map_err(|join_error| AgentError::Other(join_error.to_string())),
        );
    }
    let (remember_tx, mut remember_rx) = mpsc::unbounded_channel();
    // The child writes each settled reply into the index its coordinator already holds, so a
    // retry through the root is answered for the child's whole life.
    live.share_replies(handoff.replies.clone());
    let auto_approval = child_auto_approval.map(|child| {
        let resolve = Arc::clone(&resolve);
        child.into_auto_approval(move |kind| {
            let resolve = Arc::clone(&resolve);
            Box::pin(async move { resolve(kind.as_str().to_owned()).await.map(Arc::new) })
        })
    });
    let task = crate::agent::agent_loop::child_task_with_handoff(
        commands,
        provider,
        live,
        settings,
        limits,
        admission,
        shell_rules,
        models,
        Some(remember_tx),
        Some(handoff),
        auto_approval,
        env,
    );
    // The root's copy of the child is folded from the child's Feed, as a Client's is. Following
    // starts before the task is first polled, so the copy begins at the child's first Session.
    let mut follower = ChildFollower::attach(feed).await;
    if let Some(follower) = &follower {
        let _ = events.send(ChildEvent::Session {
            delegating_session_id: parent,
            session: follower.replica.session().clone(),
        });
    }
    tokio::pin!(task);
    let result = loop {
        tokio::select! {
            result = &mut task => break result,
            moved = async { follower.as_mut().expect("guarded").next().await }, if follower.is_some() => {
                match moved {
                    Some(session) => {
                        let _ = events.send(ChildEvent::Session { delegating_session_id: parent, session });
                    }
                    // The Feed ended: the child's Live Session is gone, so its task is finishing.
                    None => follower = None,
                }
            }
            Some(rules) = remember_rx.recv() => {
                let _ = events.send(ChildEvent::RememberRules { delegating_session_id: parent, rules });
            }
        }
    };
    // The terminal Finished event carries the final Session, which supersedes any version still
    // unforwarded here.
    while let Ok(rules) = remember_rx.try_recv() {
        let _ = events.send(ChildEvent::RememberRules {
            delegating_session_id: parent,
            rules,
        });
    }
    Some(result)
}

/// A child's Feed followed as a Replica. A burst of updates between two looks folds into one
/// version, so every wake costs the root one `put_child`.
struct ChildFollower {
    feed: FeedHandle,
    updates: Attachment,
    replica: Replica,
}

impl ChildFollower {
    /// Starts from a Snapshot of the child; `None` when the Feed cannot be followed, in which case
    /// the root hears of the child only through `Finished`.
    async fn attach(feed: FeedHandle) -> Option<Self> {
        let (updates, replica) = Self::start(&feed).await?;
        Some(Self {
            feed,
            updates,
            replica,
        })
    }

    /// An attachment and the Replica of its Snapshot. A Feed attached with no seq always starts
    /// from a Snapshot, so a start from lines is not one this can follow.
    async fn start(feed: &FeedHandle) -> Option<(Attachment, Replica)> {
        let updates = match feed.attach(None).await {
            Ok(updates) => updates,
            Err(error) => {
                tracing::warn!(%error, "a child's feed could not be followed");
                return None;
            }
        };
        let Start::Snapshot { seq, session } = &updates.start else {
            tracing::error!("a child's feed started from lines, not a Snapshot");
            return None;
        };
        let replica = Replica::new(*seq, (**session).clone());
        Some((updates, replica))
    }

    /// Attaches again for a Snapshot; false when the Feed cannot be followed any more.
    async fn resync(&mut self) -> bool {
        match Self::start(&self.feed).await {
            Some((updates, replica)) => {
                self.updates = updates;
                self.replica = replica;
                true
            }
            None => false,
        }
    }

    /// Waits until the Feed changes the copy, folding whatever else is already waiting, and returns
    /// it. `None` once the Feed has ended (the child's Live Session is gone) or cannot be followed.
    async fn next(&mut self) -> Option<Session> {
        use futures::FutureExt;
        loop {
            let before = self.replica.session().clone();
            let mut step = self.updates.recv().await;
            loop {
                let folded = match step {
                    Ok(Some(update)) => self.replica.apply(&update).is_ok() || self.resync().await,
                    // A gap: only a Snapshot closes it.
                    Err(Lagged(_)) => self.resync().await,
                    Ok(None) => {
                        return Some(self.replica.session().clone()).filter(|s| !s.same(&before));
                    }
                };
                if !folded {
                    return None;
                }
                match tokio::task::coop::unconstrained(self.updates.recv()).now_or_never() {
                    Some(next) => step = next,
                    None => break,
                }
            }
            if !self.replica.session().same(&before) {
                return Some(self.replica.session().clone());
            }
        }
    }
}

#[cfg(test)]
mod tests;
