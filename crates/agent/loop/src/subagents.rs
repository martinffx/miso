pub(crate) mod delivery;
mod launch;
mod state;

use crate::agent_loop::ChildAutoApproval;
use crate::child_settings::resolve_definition;
use crate::command::{Command, ReadReply};
use delivery::{Answer, Deliveries, End, Lookup, Restart, TaskEnd, follow, read_settled};
pub(crate) use delivery::{Confirmation, Received, Settlement};
use launch::{LaunchWiring, launch};
#[cfg(any(test, feature = "test-support"))]
use miso_core::config::ProviderId;
use miso_core::config::ToolLimits;
use miso_core::definitions::AgentCatalog;
use miso_core::instructions::InstructionSet;
use miso_core::prompt::PromptMode;
use miso_core::protocol::{Action, AgentError, Message, ReplySender, RequestId};
use miso_core::provider::trait_def::Provider;
use miso_core::providers::SharedProviders;
use miso_core::shell_permissions::ShellPermissions;
use miso_core::types::event::Rejection;
use miso_core::types::{
    AssignmentProvenance, CallSettings, DelegatedAssignment, DelegationMetadata, RunOutcome,
    Session,
};
use miso_session::ChildFeeds;
use miso_session::SessionStore;
use miso_session::SharedReplies;
use miso_tools::{SharedAdmission, ToolRegistry};
pub(crate) use state::ChildHandoff;
use state::{
    ActiveChild, Settled, SubagentState, deliver_child_command, deliver_read, settled_reply,
};
use std::collections::HashMap;
#[cfg(any(test, feature = "test-support"))]
use std::future::Future;
use std::sync::Arc;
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
    /// No loop is running: its last outcome.
    Idle(RunOutcome),
}

/// How the coordinator ends a child's loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChildEnd {
    /// The work is stopped, by a Cancel, `/clear` or the model: the child saves the stop, so that
    /// nothing continues it.
    Stop,
    /// The root's loop is ending: the child logs no stop, and leaves a turn parked on the user
    /// open for the next open of the root.
    Close,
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

/// Asks Subagent `id` to stop if a loop runs, and answers with the state it found.
fn stop_child(id: Uuid, state: &SubagentState) -> StopStatus {
    match state {
        SubagentState::Running(child) => {
            let _ = child.commands.send(cancel_child(id));
            StopStatus::Cancelling
        }
        SubagentState::Ending(settled) | SubagentState::Idle(settled) => {
            StopStatus::Idle(settled.outcome.clone())
        }
    }
}

/// Tells every running child to end. A child reads its commands in order, so a stop sent before
/// a close stays a stop.
fn end_running(states: &HashMap<Uuid, SubagentState>, end: ChildEnd) {
    for (id, state) in states {
        if let SubagentState::Running(child) = state {
            let _ = child.commands.send(match end {
                ChildEnd::Stop => cancel_child(*id),
                ChildEnd::Close => Command::Shutdown,
            });
        }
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
    /// A child's Feed is registered, so a follower can join it. The root announces it.
    Started {
        delegating_session_id: Uuid,
        session: Session,
    },
    Finished {
        delegating_session_id: Uuid,
        child_session_id: Uuid,
        result: Result<Session, AgentError>,
    },
    /// A child stopped keeping its root open, so the root asks again whether it may close.
    Released,
    /// A child asks the root to store the rules its user-approved call offered. The root is the
    /// only session that stores rules; the UI never sees this.
    RememberRules {
        delegating_session_id: Uuid,
        rules: miso_core::shell_permissions::RememberedRules,
    },
    /// What became of a message nobody waits for in the coordinator: `Ok` once a new Assignment
    /// opened on it, `Err` with why it never will. Main's loop settles the user's message with it.
    MessageSettled {
        delegating_session_id: Uuid,
        message_id: RequestId,
        outcome: Settlement,
    },
}

impl ChildEvent {
    /// Whether the Delegating Session records something of it, and so needs its history.
    pub(crate) fn writes_to_delegator(&self) -> bool {
        match self {
            Self::Finished { .. } | Self::RememberRules { .. } => true,
            // A message is held only while its request is open, which keeps the history.
            Self::Started { .. } | Self::Released | Self::MessageSettled { .. } => false,
        }
    }
}

#[derive(Clone)]
pub(crate) struct CoordinatorConfig {
    pub delegating_session_id: Uuid,
    /// The root's Client Environment, handed to every child loop.
    pub env: miso_core::project::ClientEnv,
    pub store: SessionStore,
    pub catalog: Arc<AgentCatalog>,
    pub limits: ToolLimits,
    pub admission: SharedAdmission,
    pub max_concurrent: usize,
    /// Read access to the root's shell Permission Rules, handed to every child loop. Children
    /// never receive the writer.
    pub shell_rules: ShellPermissions,
    /// The Model Catalog every child loop prices its usage with.
    pub models: miso_core::model_catalog::ModelCatalog,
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
    SettledReply(Uuid, RequestId, Reply<Option<miso_core::protocol::Reply>>),
    Update(CoordinatorUpdate, Reply<()>),
    Drain {
        end: ChildEnd,
        /// Whether the coordinator ends once the children have.
        close: bool,
        reply: Option<Reply<()>>,
    },
    Deliver(Uuid, Message, Answer),
    /// Main has imported and flushed the Subagent's last result, or could not.
    Confirm(Uuid, Confirmation),
    /// The launch context a restart resolves its Agent Definition against.
    Context(Box<LaunchContext>),
    /// A Subagent whose Assignment a stop of Miso left open, and the context it resolves
    /// against; none when its Mode is gone.
    ContinueAssignment(Box<Session>, Option<Box<LaunchContext>>),
}

#[derive(Clone)]
pub(crate) struct SubagentHandle {
    tx: mpsc::UnboundedSender<Request>,
    /// The root this coordinator's Child Events are for, and where `report` sends them. Weak, so
    /// a handle never keeps the receiver open.
    events: (Uuid, mpsc::WeakUnboundedSender<ChildEvent>),
}
impl SubagentHandle {
    pub(crate) async fn spawn(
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
    /// Tells the coordinator that main's log now holds Subagent `id`'s last result, or that it
    /// could not. Never waits: main's loop sends this itself.
    pub(crate) fn confirm(&self, id: Uuid, confirmation: Confirmation) {
        let _ = self.tx.send(Request::Confirm(id, confirmation));
    }
    /// Gives the coordinator the launch context a restart resolves against.
    pub(crate) fn set_context(&self, context: LaunchContext) {
        let _ = self.tx.send(Request::Context(Box::new(context)));
    }
    /// Starts `child` again on its open Assignment.
    pub(crate) fn continue_assignment(&self, child: Session, context: Option<LaunchContext>) {
        let _ = self.tx.send(Request::ContinueAssignment(
            Box::new(child),
            context.map(Box::new),
        ));
    }
    /// Requests cancellation immediately; capacity remains reserved until cleanup finishes.
    pub(crate) async fn stop(&self, id: Uuid) -> Result<StopStatus, AgentError> {
        let (tx, rx) = oneshot::channel();
        self.tx.send(Request::Stop(id, tx)).map_err(|_| closed())?;
        rx.await.map_err(|_| closed())?
    }
}

/// Only the root owner can drain children or route approval decisions.
pub(crate) struct SubagentCoordinator {
    /// Test support: the root whose Subagents these are.
    #[cfg(test)]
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
pub(crate) type ChildFlushers = Arc<std::sync::Mutex<Vec<miso_session::FlushHandle>>>;
impl SubagentCoordinator {
    /// `feeds` is the root's own `ChildFeeds`: each running child's feed is added to it.
    pub(crate) fn new<P: Provider + Send + Sync + 'static>(
        config: CoordinatorConfig,
        providers: SharedProviders<P>,
        feeds: ChildFeeds,
    ) -> (Self, mpsc::UnboundedReceiver<ChildEvent>) {
        Self::spawn(config, providers, feeds)
    }
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn start_with<P, F, Fut>(
        config: CoordinatorConfig,
        resolve: F,
        feeds: ChildFeeds,
    ) -> (Self, mpsc::UnboundedReceiver<ChildEvent>)
    where
        P: Provider + Send + Sync + 'static,
        F: Fn(ProviderId) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Arc<P>, AgentError>> + Send + 'static,
    {
        let providers = crate::fake_providers::FakeProviders::resolving(resolve);
        Self::spawn(config, providers, feeds)
    }
    fn spawn<P: Provider + Send + Sync + 'static>(
        config: CoordinatorConfig,
        providers: SharedProviders<P>,
        feeds: ChildFeeds,
    ) -> (Self, mpsc::UnboundedReceiver<ChildEvent>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let (events, event_rx) = mpsc::unbounded_channel();
        let delegating_session_id = config.delegating_session_id;
        #[cfg(test)]
        let flushers = ChildFlushers::default();
        let task = tokio::spawn(coordinate(
            Arc::new(config),
            providers,
            rx,
            events.clone(),
            feeds,
            #[cfg(test)]
            flushers.clone(),
        ));
        (
            Self {
                #[cfg(test)]
                delegating_session_id,
                handle: SubagentHandle {
                    tx,
                    events: (delegating_session_id, events.downgrade()),
                },
                task: Some(task),
                #[cfg(test)]
                flushers,
            },
            event_rx,
        )
    }
    pub(crate) fn handle(&self) -> SubagentHandle {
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
    pub(crate) async fn command(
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
    /// Hands a request to read child `id` to its loop. Whether that loop took it: if not, it
    /// is left for the caller to answer.
    pub(crate) async fn read(&self, id: Uuid, reply: ReadReply) -> bool {
        let read = Command::Read {
            session_id: id,
            reply,
        };
        let (tx, rx) = oneshot::channel();
        let sent = self
            .handle
            .tx
            .send(Request::Command(id, Box::new(read), tx));
        sent.is_ok() && matches!(rx.await, Ok(Ok(ChildCommand::Delivered)))
    }
    /// The reply child `id` already gave `request_id`, if any. Unlike `command`, never hands the
    /// child anything to act on.
    pub(crate) async fn settled_reply(
        &self,
        id: Uuid,
        request_id: RequestId,
    ) -> Result<Option<miso_core::protocol::Reply>, AgentError> {
        let (tx, rx) = oneshot::channel();
        self.handle
            .tx
            .send(Request::SettledReply(id, request_id, tx))
            .map_err(|_| closed())?;
        rx.await.map_err(|_| closed())?
    }
    pub(crate) async fn update(&self, update: CoordinatorUpdate) -> Result<(), AgentError> {
        let (tx, rx) = oneshot::channel();
        self.handle
            .tx
            .send(Request::Update(update, tx))
            .map_err(|_| closed())?;
        rx.await.map_err(|_| closed())?
    }
    /// Signal the children to end before the root begins its own cleanup.
    pub(crate) fn request_end_all(&self, end: ChildEnd) -> Result<(), AgentError> {
        self.handle
            .tx
            .send(Request::Drain {
                end,
                close: false,
                reply: None,
            })
            .map_err(|_| closed())
    }
    /// Ends every running child and waits for it; with `close`, the coordinator ends too.
    pub(crate) async fn drain(&self, end: ChildEnd, close: bool) -> Result<(), AgentError> {
        let (tx, rx) = oneshot::channel();
        self.handle
            .tx
            .send(Request::Drain {
                end,
                close,
                reply: Some(tx),
            })
            .map_err(|_| closed())?;
        rx.await.map_err(|_| closed())?
    }
    pub(crate) async fn shutdown(mut self) -> Result<(), AgentError> {
        self.drain(ChildEnd::Close, true).await?;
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
            end: ChildEnd::Close,
            close: true,
            reply: None,
        });
    }
}
fn closed() -> AgentError {
    AgentError::Other("subagent coordinator is closed".into())
}
/// Keeps the Subagent a lookup found, unless the coordinator learnt of it while the store was
/// read. Returns why the store could not say.
fn remember(
    states: &mut HashMap<Uuid, SubagentState>,
    id: Uuid,
    found: Result<Option<Settled>, String>,
) -> Option<String> {
    match found {
        Ok(Some(settled)) => {
            states.entry(id).or_insert(SubagentState::Idle(settled));
            None
        }
        Ok(None) => None,
        Err(error) => Some(error),
    }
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

async fn coordinate<P: Provider + Send + Sync + 'static>(
    config: Arc<CoordinatorConfig>,
    providers: SharedProviders<P>,
    mut requests: mpsc::UnboundedReceiver<Request>,
    events: mpsc::UnboundedSender<ChildEvent>,
    feeds: ChildFeeds,
    #[cfg(test)] flushers: ChildFlushers,
) {
    let mut states = HashMap::<Uuid, SubagentState>::new();
    let mut tasks = JoinSet::<TaskEnd>::new();
    // Stop and deliver, for an id with no state, read the store to check whether it's a
    // persisted-but-forgotten child. That's blocking disk I/O; running it here directly would
    // stall Spawn/Stop/Command/Drain for every other child while it's in flight, so it goes
    // through spawn_blocking and rejoins via this JoinSet.
    let mut lookups = JoinSet::<Lookup>::new();
    let mut lifecycle = CoordinatorLifecycle::Active;
    let mut waiters = Vec::<Reply<()>>::new();
    let mut deliveries = Deliveries::new(config.delegating_session_id, events.clone());
    let mut wiring = Arc::new(LaunchWiring {
        config,
        providers,
        events: events.clone(),
        feeds: feeds.clone(),
        #[cfg(test)]
        flushers,
    });
    loop {
        // A store read for a message in flight finishes first, so the message is refused rather
        // than started once the drain ends.
        if lifecycle.is_draining()
            && lookups.is_empty()
            && !states.values().any(SubagentState::is_running)
        {
            // What ended stays ending until main confirms it, drain or not.
            deliveries.drained();
            for reply in waiters.drain(..) {
                let _ = reply.send(Ok(()));
            }
            if lifecycle.is_closing() {
                break;
            }
            lifecycle.clear_drain();
        }
        let mut restarts = Vec::<Restart>::new();
        tokio::select! {
            biased;
            Some(completion) = tasks.join_next(), if !tasks.is_empty() => {
                let TaskEnd { id, end, handed_back } = completion.expect("child wrapper catches panics");
                let ended = states.remove(&id);
                // An ended one stays until the root has imported its result.
                if !matches!(end, End::Ended(_)) {
                    feeds.remove(id);
                }
                deliveries.hand_back(id, handed_back);
                match end {
                    End::Unchanged(settled) => { states.insert(id, SubagentState::Idle(settled)); }
                    End::Gone => {}
                    End::Ended(result) => {
                    let result = *result;
                    let outcome = match &result {
                        Ok(session) => session.delegation().and_then(|metadata| metadata.outcome().cloned()),
                        Err(error) => Some(RunOutcome::Failed { error: error.to_string(), incomplete_response: String::new() }),
                    };
                    if let Some(outcome) = outcome {
                        // The child's Live Session wrote every settled reply into this same index,
                        // so a retry after exit finds the original answer.
                        let (replies, definition) = ended.map(SubagentState::into_parts).unwrap_or_default();
                        let breakdown = result.as_ref().ok().and_then(|s| s.live().context_breakdown().cloned());
                        states.insert(id, SubagentState::Ending(Settled { outcome, breakdown, replies, definition }));
                    }
                    let _ = events.send(ChildEvent::Finished { delegating_session_id: wiring.config.delegating_session_id, child_session_id: id, result });
                    }
                }
                // A Subagent that is not coming back takes no more messages.
                if !matches!(states.get(&id), Some(SubagentState::Ending(_))) {
                    deliveries.refuse_held(id, Rejection::ChildNotWaiting);
                }
            }
            Some(completion) = lookups.join_next(), if !lookups.is_empty() => {
                // A lookup that panicked drops its caller's reply, which tells the caller.
                let lookup = match completion {
                    Ok(lookup) => lookup,
                    Err(error) => {
                        tracing::error!(%error, "a Subagent lookup failed");
                        continue;
                    }
                };
                match lookup {
                    Lookup::Stop(id, reply, found) => {
                        let error = remember(&mut states, id, found).map_or_else(unknown, AgentError::Other);
                        let _ = reply.send(states.get(&id).map(|state| stop_child(id, state)).ok_or(error));
                    }
                    Lookup::Deliver(_, _, answer, _) if lifecycle.is_draining() => {
                        answer.refuse(Rejection::ChildNotWaiting);
                    }
                    Lookup::Deliver(id, message, answer, found) => {
                        let error = remember(&mut states, id, found);
                        if !states.contains_key(&id) {
                            answer.refuse(error.map_or(Rejection::UnknownSession, Rejection::DeliveryFailed));
                            continue;
                        }
                        let step = deliveries.deliver(&mut states, &wiring.config, id, message, answer);
                        follow(step, id, &wiring.config, &mut lookups, &mut restarts);
                    }
                }
            }
            request = requests.recv(), if !lifecycle.is_closing() => match request {
                Some(Request::Spawn(request, context, reply)) => {
                    if lifecycle.is_draining() {
                        let _ = reply.send(Err(closed()));
                        continue;
                    }
                    if states.values().filter(|state| state.holds_slot()).count() >= wiring.config.max_concurrent {
                        let _ = reply.send(Err(AgentError::Other(Rejection::SubagentLimit(wiring.config.max_concurrent).to_string())));
                        continue;
                    }
                    let Some(definition) = wiring.config.catalog.get(&request.definition) else {
                        let _ = reply.send(Err(AgentError::Config(format!("unknown agent definition '{}'", request.definition))));
                        continue;
                    };
                    if request.assignment.trim().is_empty() {
                        let _ = reply.send(Err(AgentError::Config("assignment must not be empty".into())));
                        continue;
                    }
                    let settings = resolve_definition(
                        definition,
                        &context.settings, &context.mode,
                        &context.instructions, &context.tools,
                    );
                    if settings.call_settings.model.model().trim().is_empty() {
                        let _ = reply.send(Err(AgentError::Config("child model must not be empty".into())));
                        continue;
                    }
                    deliveries.set_context(*context);
                    let (definition_name, label) = (request.definition.clone(), request.label.clone());
                    let session = Session::delegated(settings.call_settings.clone(), DelegationMetadata::new(wiring.config.delegating_session_id, request.spawn_tool_call_id, request.definition, definition.color, DelegatedAssignment {
                            provenance: AssignmentProvenance::DelegatingAssistant,
                            text: request.assignment,
                        }, request.label).with_call_settings(&settings.call_settings));
                    let id = session.id();
                    let receipt = SpawnReceipt { child_session_id: id, definition: definition_name.clone(), label };
                    // The replies the child settles, shared with it for its whole life and kept
                    // after it finishes so a same-id retry still gets the original answer.
                    let (state, command_rx, handoff) = ActiveChild::register(definition_name, SharedReplies::default(), true);
                    states.insert(id, state);
                    let handed_back = handoff.handed_back.clone();
                    let wiring = wiring.clone();
                    tasks.spawn(async move {
                        use futures::FutureExt;
                        let result = std::panic::AssertUnwindSafe(launch(
                            session, receipt, settings, command_rx, reply, handoff, wiring,
                        )).catch_unwind().await;
                        TaskEnd::ended(id, result, &handed_back)
                    });
                }
                Some(Request::Stop(id, reply)) => {
                    match states.get(&id) {
                        Some(state) => { let _ = reply.send(Ok(stop_child(id, state))); }
                        None => {
                            let store = wiring.config.store.clone();
                            let parent = wiring.config.delegating_session_id;
                            lookups.spawn(async move {
                                Lookup::Stop(id, reply, read_settled(store, parent, id).await)
                            });
                        }
                    }
                }
                Some(Request::Command(id, command, reply)) => {
                    let client_reply = match &*command {
                        Command::Request { reply, .. } => reply.clone(),
                        Command::Read { .. } => {
                            let outcome = if deliver_read(&states, id, *command) {
                                ChildCommand::Delivered
                            } else {
                                ChildCommand::Unknown
                            };
                            let _ = reply.send(Ok(outcome));
                            continue;
                        }
                        Command::Shutdown | Command::Clear | Command::BuildFresh { .. } | Command::StartPlan { .. } | Command::PlanReviews(_) | Command::Lines { .. } | Command::Reload(_) | Command::Deliver(_) => {
                            let _ = reply.send(Ok(ChildCommand::Unknown));
                            continue;
                        }
                    };
                    let outcome = deliver_child_command(&states, id, *command, &client_reply);
                    let _ = reply.send(Ok(outcome));
                }
                Some(Request::SettledReply(id, request_id, reply)) => {
                    let _ = reply.send(Ok(settled_reply(&states, id, request_id)));
                }
                Some(Request::Update(update, reply)) => {
                    let mut next = (*wiring.config).clone();
                    next.catalog = update.catalog;
                    next.limits = update.limits;
                    next.max_concurrent = update.max_concurrent;
                    next.shell_rules = update.shell_rules;
                    wiring = Arc::new(LaunchWiring {
                        config: Arc::new(next),
                        providers: Arc::clone(&wiring.providers),
                        events: wiring.events.clone(),
                        feeds: wiring.feeds.clone(),
                        #[cfg(test)]
                        flushers: wiring.flushers.clone(),
                    });
                    let _ = reply.send(Ok(()));
                }
                Some(Request::Deliver(id, message, answer)) => {
                    if lifecycle.is_draining() {
                        answer.refuse(Rejection::ChildNotWaiting);
                        continue;
                    }
                    let step = deliveries.deliver(&mut states, &wiring.config, id, message, answer);
                    follow(step, id, &wiring.config, &mut lookups, &mut restarts);
                }
                Some(Request::Confirm(id, confirmation)) => {
                    // A drain ends every Assignment, so nothing held may open one now.
                    if lifecycle.is_draining() {
                        deliveries.refuse_held(id, Rejection::ChildNotWaiting);
                    }
                    restarts.extend(deliveries.confirm(&mut states, &wiring.config, id, confirmation).map(|restart| *restart));
                }
                Some(Request::Context(context)) => deliveries.set_context(*context),
                // Whatever the limit: these were running already.
                Some(Request::ContinueAssignment(child, context)) => {
                    let Some(name) = child.delegation().map(|run| run.definition.clone()) else {
                        continue;
                    };
                    let id = child.id();
                    let settings = context.and_then(|context| {
                        let definition = wiring.config.catalog.get(&name)?;
                        Some(resolve_definition(definition, &context.settings, &context.mode, &context.instructions, &context.tools))
                    });
                    let (state, commands, handoff) = ActiveChild::register(name, SharedReplies::default(), false);
                    states.insert(id, state);
                    let handed_back = handoff.handed_back.clone();
                    let wiring = wiring.clone();
                    tasks.spawn(async move {
                        use futures::FutureExt;
                        let ended = std::panic::AssertUnwindSafe(launch::continue_assignment(*child, settings, commands, handoff, wiring))
                            .catch_unwind().await;
                        TaskEnd::ended(id, ended, &handed_back)
                    });
                }
                Some(Request::Drain { end, close, reply }) => {
                    lifecycle.request_drain(close);
                    if let Some(reply) = reply { waiters.push(reply); }
                    end_running(&states, end);
                }
                None => { lifecycle.request_drain(true); end_running(&states, ChildEnd::Close); }
            }
        }
        for restart in restarts {
            let (id, handed_back, wiring) = (
                restart.id,
                restart.handoff.handed_back.clone(),
                wiring.clone(),
            );
            tasks.spawn(async move {
                use futures::FutureExt;
                let ended = std::panic::AssertUnwindSafe(launch::restart(restart, wiring))
                    .catch_unwind()
                    .await;
                TaskEnd::ended(id, ended, &handed_back)
            });
        }
    }
}

/// Waits until Subagent `id`'s own feed shows a Session that satisfies `pred`.
#[cfg(test)]
pub(crate) async fn child_shows(
    feeds: &miso_session::ChildFeeds,
    id: Uuid,
    pred: impl Fn(&Session) -> bool,
) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !feeds.session(id).is_some_and(|child| pred(&child.session)) {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the Subagent's feed shows it");
}

#[cfg(test)]
mod delivery_tests;
#[cfg(test)]
mod tests;
