use super::delegated_messages::{Sending, record_stop, stopped_child};
use super::provider_call::ProviderCall;
use super::{LoopEnv, LoopRole, SessionRuleChange, apply_session_rule_change, send_error};
use crate::agent::live_session::{FlushHandle, LiveSession};
use crate::agent::protocol::{Action, AgentError, Command, Message, Reply};
use crate::agent::shell_permissions::LoopRules;
use crate::agent::subagents::{
    ChildCommand, ChildEvent, ChildHandoff, Confirmation, CoordinatorUpdate, LaunchContext,
    SubagentCoordinator,
};
use crate::agent::tools::subagent::{SharedSpawnBinding, SpawnBinding};
use crate::agent::types::event::{Rejection, SessionDraft};
use crate::agent::types::{
    CallSettings, ItemId, LiveChange, RunOutcome, Session, SessionKind, Turn, TurnId,
};
use crate::config::ModelId;
use crate::prompt::PromptMode;
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use tokio::sync::mpsc;

pub(super) type CoordinatorFactory = Box<
    dyn Fn(uuid::Uuid) -> (SubagentCoordinator, mpsc::UnboundedReceiver<ChildEvent>) + Send + Sync,
>;

/// A pending signal for the root loop to act on once it next has a chance.
///
/// `Cancel` always wins over `Wake`: once a cancellation has been requested,
/// a later child completion/failure must not resurrect a fresh provider call
/// before the cancellation drain has run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum ChildSignal {
    #[default]
    Idle,
    Wake,
    Cancel,
}

impl ChildSignal {
    /// Requests a wake-up (a child produced a result worth resuming for).
    /// A pending `Cancel` is not downgraded.
    pub(super) fn raise_wake(&mut self) {
        if *self != ChildSignal::Cancel {
            *self = ChildSignal::Wake;
        }
    }

    /// Requests a cancellation. Always wins over a pending `Wake`.
    pub(super) fn raise_cancel(&mut self) {
        *self = ChildSignal::Cancel;
    }

    /// Clears a pending `Wake`, leaving `Cancel` (or `Idle`) untouched.
    pub(super) fn clear_wake(&mut self) {
        if *self == ChildSignal::Wake {
            *self = ChildSignal::Idle;
        }
    }

    /// Clears a pending `Cancel`, leaving `Wake` (or `Idle`) untouched.
    pub(super) fn clear_cancel(&mut self) {
        if *self == ChildSignal::Cancel {
            *self = ChildSignal::Idle;
        }
    }
}

/// (session id, Model ID, mode id, tool-call count): the only inputs that actually change
/// `LaunchContext` or the child binding's `tool_call_ids` during the loop. Rebuilding and
/// refreshing on every stream or child event cloned the tool registry, prompt mode and
/// instruction set on every token for no reason.
pub(super) type LaunchGeneration = (uuid::Uuid, ModelId, String, usize);

/// Whether the child launch context needs rebuilding and refreshing: true the first time
/// (`previous` is `None`) and whenever any generation input changed since the last refresh.
pub(super) fn launch_context_stale(
    previous: Option<&LaunchGeneration>,
    current: &LaunchGeneration,
) -> bool {
    previous != Some(current)
}

pub(super) struct RootSubagents {
    last_launch_generation: Option<LaunchGeneration>,
    owner: SubagentCoordinator,
    events: mpsc::UnboundedReceiver<ChildEvent>,
    factory: CoordinatorFactory,
    binding: SharedSpawnBinding,
    signal: ChildSignal,
    /// The current Coordinator values, shared with the factory so a fresh Coordinator after
    /// `/clear` starts from the reloaded ones too; `None` for test roots.
    shared: Option<Arc<RwLock<CoordinatorUpdate>>>,
    /// The user's messages to Subagents that main has not yet answered.
    sending: Box<Sending>,
}
impl RootSubagents {
    #[cfg(test)]
    pub(super) fn new(id: uuid::Uuid, factory: CoordinatorFactory) -> Self {
        let (owner, events) = factory(id);
        Self {
            last_launch_generation: None,
            owner,
            events,
            factory,
            binding: Arc::new(RwLock::new(None)),
            signal: ChildSignal::Idle,
            shared: None,
            sending: Box::default(),
        }
    }

    pub(super) fn new_reloadable(
        id: uuid::Uuid,
        factory: CoordinatorFactory,
        shared: Arc<RwLock<CoordinatorUpdate>>,
    ) -> Self {
        let (owner, events) = factory(id);
        Self {
            last_launch_generation: None,
            owner,
            events,
            factory,
            binding: Arc::new(RwLock::new(None)),
            signal: ChildSignal::Idle,
            shared: Some(shared),
            sending: Box::default(),
        }
    }

    /// Applies reloaded values to the current Coordinator and the template future ones copy.
    pub(super) async fn reload(&mut self, update: CoordinatorUpdate) -> Result<(), AgentError> {
        if let Some(shared) = &self.shared {
            *shared.write().unwrap_or_else(|poison| poison.into_inner()) = update.clone();
        }
        self.invalidate_launch();
        self.owner.update(update).await
    }

    /// Makes the next refresh rebuild the child Launch Context even if no generation input moved.
    pub(super) fn invalidate_launch(&mut self) {
        self.last_launch_generation = None;
    }
    pub(super) fn binding(&self) -> SharedSpawnBinding {
        self.binding.clone()
    }
    pub(super) fn signal(&self) -> ChildSignal {
        self.signal
    }
    pub(super) fn raise_wake(&mut self) {
        self.signal.raise_wake();
    }
    pub(super) fn clear_wake(&mut self) {
        self.signal.clear_wake();
    }
    /// Next child event; re-reads the receiver on every call so it stays correct
    /// across `refresh` swapping in a new one.
    pub(super) async fn recv_event(&mut self) -> Option<ChildEvent> {
        self.events.recv().await
    }
    #[cfg(test)]
    pub(super) fn replace_events(&mut self, events: mpsc::UnboundedReceiver<ChildEvent>) {
        self.events = events;
    }
    #[cfg(test)]
    pub(super) fn delegating_session_id(&self) -> uuid::Uuid {
        self.owner.delegating_session_id
    }
    /// Rebuilds the child launch context and rebinds the coordinator, but only when the session,
    /// Model, mode or the number of assembled tool calls changed since the last refresh. The
    /// returned future owns what it needs: `call` is not held across its await.
    pub(super) fn refresh_if_stale<'a>(
        &'a mut self,
        session: &'a Session,
        (settings, prompt_mode): (&CallSettings, &PromptMode),
        call: &ProviderCall,
        env: &LoopEnv,
    ) -> impl std::future::Future<Output = Result<(), AgentError>> + Send + use<'a> {
        let generation = (
            session.id(),
            // The provider-qualified ID, so a provider change invalidates the context too.
            settings.model.clone(),
            prompt_mode.id().to_string(),
            call.call_count(),
        );
        let stale = launch_context_stale(self.last_launch_generation.as_ref(), &generation);
        let pending = stale.then(|| {
            let prompt_mode = prompt_mode.clone();
            let context = LaunchContext {
                settings: settings.clone(),
                tools: Arc::new(env.registry.for_child(prompt_mode.id(), None)),
                mode: prompt_mode,
                instructions: (*env.instruction_set).clone(),
            };
            (context, call.tool_call_ids())
        });
        async move {
            if let Some((context, tool_call_ids)) = pending {
                self.refresh(session, context, tool_call_ids).await?;
                self.last_launch_generation = Some(generation);
            }
            Ok(())
        }
    }

    pub(super) async fn refresh(
        &mut self,
        session: &Session,
        context: LaunchContext,
        tool_call_ids: HashMap<ItemId, String>,
    ) -> Result<(), AgentError> {
        if self.owner.delegating_session_id != session.id() {
            // Only `/clear` gets here, after a drain that answered every message in flight: the
            // old receiver is dropped with nothing unread in it that a Client waits for.
            debug_assert!(
                self.sending.is_empty(),
                "a message in flight was left unanswered"
            );
            *self
                .binding
                .write()
                .unwrap_or_else(|poison| poison.into_inner()) = None;
            let (owner, events) = (self.factory)(session.id());
            // Swap in the replacement before awaiting the old owner's shutdown, so a
            // shutdown error never leaves `owner` in an unusable half-torn-down state.
            let previous = std::mem::replace(&mut self.owner, owner);
            self.events = events;
            previous.shutdown().await?;
        }
        // The coordinator keeps the latest context itself, so a message to an idle Subagent can
        // start it after a drain has cleared the binding.
        self.owner.handle().set_context(context.clone());
        *self
            .binding
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(SpawnBinding {
            handle: self.owner.handle(),
            context,
            tool_call_ids,
        });
        Ok(())
    }
    /// Tells the coordinator that Subagent `child`'s result is imported, once main's own log has
    /// it on disk, or that it could not be. The loop never waits: the flush and the send happen
    /// on a task.
    fn confirm_after_flush(&self, child: uuid::Uuid, imported: bool, flush: FlushHandle) {
        let handle = self.owner.handle();
        tokio::spawn(async move {
            let flushed = flush.flush().await;
            if let Err(error) = &flushed {
                tracing::warn!(%error, "main's log did not flush after a Subagent's result");
            }
            handle.confirm(
                child,
                if imported && flushed.is_ok() {
                    Confirmation::Imported
                } else {
                    Confirmation::Failed
                },
            );
        });
    }

    /// Settles what a `MessageSettled` event says: the user's message it answers, if main put one
    /// aside, and the tool call waiting for it, if one waits.
    fn settle_message(&mut self, event: &ChildEvent, live: &mut LiveSession) {
        self.hand_settlement(event, live.session().id());
        self.sending.settled(event, live);
    }

    /// Hands the settlement of a held message to the tool call waiting for it, if one waits. A
    /// message of a Session the root has left has no call waiting in this one.
    fn hand_settlement(&self, event: &ChildEvent, root: uuid::Uuid) {
        if let ChildEvent::MessageSettled {
            delegating_session_id,
            child_session_id,
            message_id,
            outcome,
        } = event
            && *delegating_session_id == root
        {
            self.owner
                .handle()
                .message_settled(*child_session_id, *message_id, outcome.clone());
        }
    }

    pub(super) async fn drain(&mut self) -> Result<(), AgentError> {
        *self
            .binding
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = None;
        self.owner.cancel_all().await?;
        self.signal.clear_cancel();
        Ok(())
    }
    pub(super) async fn shutdown(self) -> Result<(), AgentError> {
        *self
            .binding
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = None;
        self.owner.shutdown().await
    }
}

pub(super) async fn drain_children(
    subagents: Option<&mut RootSubagents>,
    live: &mut LiveSession,
    rules: &LoopRules,
) -> Result<(), AgentError> {
    let Some(children) = subagents else {
        return Ok(());
    };
    // No message is handed to the coordinator from here: the drain asks it to stop, and it must not
    // start a Subagent after. What it already has is answered by the drain; what is still flushing
    // is refused when its task finds the gate shut. Nothing before the drain request waits.
    children.sending.shut();
    let drained = children.drain().await;
    children.clear_wake();
    // Every task is now over: the coordinator answered each message it had, so a message is settled
    // by an event that is already in the channel.
    children.sending.join().await;
    let mut finished = Vec::new();
    while let Ok(event) = children.events.try_recv() {
        let ended = finished_child(&event, live);
        children.settle_message(&event, live);
        // The Wake signal `forward_child_event` reports here is intentionally
        // discarded: the signal was just reset above as part of quiescing
        // after a cancellation, and re-raising Wake for an event flushed
        // during that drain would immediately resurrect a startup call right
        // after the caller asked to tear things down. Not a type migration
        // concern — this mirrors the original bool code, which also never
        // re-set `wake_pending` from events drained here.
        forward_child_event(event, live, rules);
        finished.extend(ended);
    }
    // Whatever is left cannot have an answer coming (a coordinator that failed to drain).
    children.sending.settle_rest(live);
    children.sending.reopen();
    // Only a confirmation turns an ending Subagent idle: send one for each result taken in,
    // once main's log holds them.
    if !finished.is_empty() {
        let flushed = live.flush().await;
        if let Err(error) = &flushed {
            live.report_write_failure(error);
        }
        for (child, importable) in finished {
            children.owner.handle().confirm(
                child,
                if importable && flushed.is_ok() {
                    Confirmation::Imported
                } else {
                    Confirmation::Failed
                },
            );
        }
    }
    drained
}

/// The Subagent a `Finished` event of this Session ends, and whether its result can be imported.
fn finished_child(event: &ChildEvent, live: &LiveSession) -> Option<(uuid::Uuid, bool)> {
    match event {
        ChildEvent::Finished {
            delegating_session_id,
            child_session_id,
            result,
        } if *delegating_session_id == live.session().id() => Some((
            *child_session_id,
            result
                .as_ref()
                .is_ok_and(|child| child_outcome(child).is_some()),
        )),
        _ => None,
    }
}

/// Whether `cmd` is a Cancel for this Session that must drop the stream before it is handled. A
/// retried request is answered from the index and changes nothing, so it leaves the stream alone.
pub(super) fn cancels_stream(cmd: &Command, live: &LiveSession) -> bool {
    match cmd {
        Command::Request {
            request_id,
            session_id,
            action: Action::Cancel { turn_id },
            ..
        } => {
            !live.knows_request(*request_id)
                && *session_id == live.session().id()
                && names_active_work(live.session(), *turn_id)
        }
        _ => false,
    }
}

/// Whether a Cancel naming `turn_id` stops `session`'s active work: the named turn is the latest,
/// or only work the Client had not seen followed it (User Turns, Delegated Messages and a running
/// Assistant Turn). A nil id says the Client saw no turns. A coordinator-driven Cancel for a
/// child names no turn, so it stops the child regardless; a client-addressed one is checked
/// against the child's own Session.
pub(super) fn names_active_work(session: &Session, turn_id: TurnId) -> bool {
    // A coordinator-driven cancel (a drain or cancel-all) names no turn: it stops a child even
    // when its Session has settled turns. A client-addressed Cancel names a turn and is checked.
    if turn_id.is_nil() && matches!(session.kind(), SessionKind::Delegated(_)) {
        return true;
    }
    let turns = session.turns();
    let after = if turn_id.is_nil() {
        0
    } else {
        match turns.iter().position(|turn| turn.id() == turn_id) {
            Some(at) => at + 1,
            None => return false,
        }
    };
    turns.iter().skip(after).all(|turn| match &**turn {
        Turn::User(_) | Turn::DelegatedMessage(_) => true,
        Turn::Assistant(assistant) => assistant.ended_at().is_none(),
        Turn::DelegatedResult(_) | Turn::Summary(_) => false,
    })
}

/// What the root loop handles after routing.
pub(super) enum Routed {
    Action(Action),
    /// A message delivered to a Subagent by its coordinator; its text is never parsed as a command.
    Message(Message),
    Shutdown,
}

/// Opens the request scope, then hands the root's own action to the loop. An action addressed to
/// a child goes to that child's loop with its request id and reply, so the child answers on its
/// effect; a retried request is answered from the index of whichever Session owns it. A user's
/// text addressed to a child is read here, once, and delivered by `delegated_messages`.
pub(super) async fn route_command(
    subagents: Option<&mut RootSubagents>,
    skills: &crate::skills::SkillCatalog,
    command: Command,
    live: &mut LiveSession,
) -> Option<Routed> {
    let (request_id, session_id, reply, action) = match command {
        Command::Request {
            request_id,
            session_id,
            reply,
            action,
        } => (request_id, session_id, reply, action),
        Command::Shutdown => {
            cancel_children(subagents, live);
            return Some(Routed::Shutdown);
        }
        Command::Reload(_) => return None,
        Command::Deliver(message) => return Some(Routed::Message(message)),
    };
    if session_id == live.session().id() {
        if !live.begin_request(request_id, reply) {
            return None;
        }
        if let Action::Cancel { turn_id } = &action {
            if !names_active_work(live.session(), *turn_id) {
                live.record_rejection(Rejection::TurnMoved);
                return None;
            }
            cancel_children(subagents, live);
        }
        return Some(Routed::Action(action));
    }
    let mut subagents = subagents;
    if let (Action::SubmitComposer { text, .. }, Some(children)) =
        (&action, subagents.as_deref_mut())
    {
        if live.begin_request(request_id, reply) {
            let handle = children.owner.handle();
            children
                .sending
                .text_to_subagent(handle, skills, live, request_id, session_id, text);
        }
        return None;
    }
    // A Cancel addressed to a child is routed like any other action: the child's own Session
    // checks the turn id and replies on its effect. The coordinator keeps `stop` for its own
    // drain/cancel-all only. One the root's copy says stops active work is recorded when the child
    // takes it.
    let stopped = match &action {
        Action::Cancel { turn_id } => stopped_child(live, session_id, *turn_id),
        _ => None,
    };
    let is_decision = matches!(action, Action::ToolApproval { .. });
    let is_cancel = matches!(action, Action::Cancel { .. });
    let delivery = match subagents.as_deref() {
        Some(children) => {
            children
                .owner
                .command(session_id, request_id, reply.clone(), action)
                .await
        }
        None => Ok(ChildCommand::Unknown),
    };
    let (rejection, error) = match delivery {
        // The child's loop owns the request now and answers it.
        Ok(ChildCommand::Delivered) => {
            if let Some(child) = stopped {
                record_stop(live, request_id, &child);
            }
            return None;
        }
        Ok(ChildCommand::Unknown) => (Rejection::UnknownSession, None),
        Ok(ChildCommand::NotWaiting) => (not_waiting(is_decision, is_cancel), None),
        Err(error) => (not_waiting(is_decision, is_cancel), Some(error)),
    };
    // The child cannot answer, so the root does, and indexes the reply for a retry.
    if !live.begin_request(request_id, reply) {
        return None;
    }
    // Only a real failure to reach the child is the child's LiveState error. A Cancel or other
    // request refused because the child finished is a typed `Rejected` reply, not an error: the
    // child's turn has simply moved on.
    if let Some(error) = error {
        live.change(|draft| draft.live_mut().fail_child(session_id, error));
    }
    // A refused decision's reply makes the UI offer its call again.
    live.record_rejection(rejection);
    None
}

/// Why a child that is no longer running refused `action`. A Cancel naming a turn of a child that
/// has finished (or stopped servicing) has no turn left to stop: the turn has moved on.
fn not_waiting(is_decision: bool, is_cancel: bool) -> Rejection {
    if is_decision {
        Rejection::NotWaiting
    } else if is_cancel {
        Rejection::TurnMoved
    } else {
        Rejection::ChildNotWaiting
    }
}

/// Answers a command the loop received after it stopped polling its channel, so it is not dropped
/// without a reply. A request the child already settled (or the root's own index holds) is replayed;
/// an unsettled one gets the same refusal `route_command` gives a stopped child, and that refusal is
/// written to the shared index so a same-id retry replays it.
pub(super) fn answer_drained(command: Command, live: &LiveSession, handoff: Option<&ChildHandoff>) {
    let (request_id, session_id, reply, action) = match command {
        Command::Request {
            request_id,
            session_id,
            reply,
            action,
        } => (request_id, session_id, reply, action),
        // Not accepted, so not refused either: the coordinator holds it for the next Assignment.
        Command::Deliver(message) => {
            if let Some(handoff) = handoff {
                handoff
                    .handed_back
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(message);
            }
            return;
        }
        Command::Shutdown | Command::Reload(_) => return,
    };
    let settled = handoff
        .and_then(|handoff| {
            handoff
                .replies
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&request_id)
                .cloned()
        })
        .or_else(|| {
            (session_id == live.session().id())
                .then(|| live.settled_reply(request_id))
                .flatten()
        });
    if let Some(settled) = settled {
        reply.send(settled);
        return;
    }
    // A same-id retry not yet indexed gets the refusal the stopped loop gives.
    let refusal = Reply::Rejected {
        reason: not_waiting(
            matches!(action, Action::ToolApproval { .. }),
            matches!(action, Action::Cancel { .. }),
        ),
    };
    if let Some(handoff) = handoff {
        handoff
            .replies
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(request_id, refusal.clone());
    }
    reply.send(refusal);
}

/// Asks every running child to stop; a failure is recorded as the Session's error.
pub(super) fn cancel_children(subagents: Option<&mut RootSubagents>, live: &mut LiveSession) {
    if let Some(children) = subagents {
        children.signal.raise_cancel();
        // Before the coordinator is asked to drain, so no message reaches it after.
        children.sending.shut();
        if let Err(error) = children.owner.request_cancel_all() {
            send_error(live, error);
        }
    }
}

// review-decision: announce_child and the failure path look the child up before put_child or
// fail_child changes the list — a second scan of a short list; having those report it would change
// the UI test fixtures that call put_child as a statement, for no change in behaviour. Reconsider
// if the children list can grow large or another caller needs to know.
/// Tells followers of a child the root has not listed yet, or of a Subagent that began a later
/// Assignment than the listed copy holds: its own feed follows.
fn announce_child(draft: &mut SessionDraft, child: &Session) {
    let Some(delegation) = child.delegation() else {
        return;
    };
    let listed = draft
        .session()
        .live()
        .children()
        .iter()
        .find(|(id, _)| *id == child.id())
        .map(|(_, held)| held.delegation().map_or(0, |held| held.assignment_number()));
    if listed.is_none_or(|held| held < delegation.assignment_number()) {
        draft.emit(LiveChange::ChildStarted {
            session_id: child.id(),
            delegation: delegation.clone(),
        });
    }
}

/// How a finished child ended, if its delegation settled. A child loop settles it before it
/// returns a Session, so a missing outcome is a bug the root tolerates: it imports nothing.
fn child_outcome(child: &Session) -> Option<RunOutcome> {
    child
        .delegation()
        .and_then(|metadata| metadata.outcome().cloned())
}

/// Whether `child` is settled while the root lists the same child as still running.
fn would_settle_listed(live: &LiveSession, child: &Session) -> bool {
    let settled = |session: &Session| session.delegation().is_some_and(|run| run.is_settled());
    settled(child)
        && live
            .session()
            .live()
            .children()
            .iter()
            .any(|(id, listed)| *id == child.id() && !settled(listed))
}

/// Applies a child event to the root's Live Session; true when it brought in a result main should
/// wake for.
pub(super) fn forward_child_event(
    event: ChildEvent,
    live: &mut LiveSession,
    rules: &LoopRules,
) -> bool {
    match event {
        // A child's latest Session replaces its entry in the root's live state, which is where
        // the UI reads it. A child of a Session the root has left is dropped. A listed child
        // stays unsettled until `Finished`, which puts the final child and imports its result in
        // one change: settling the copy sooner would hide the unimported result from the loop's
        // own idle check.
        ChildEvent::Session {
            delegating_session_id,
            session,
        } => {
            if delegating_session_id == live.session().id() && !would_settle_listed(live, &session)
            {
                live.change(|draft| {
                    announce_child(draft, &session);
                    draft.live_mut().put_child(session);
                });
            }
            false
        }
        // A call waiting for the message was handed the outcome before this, by `hand_settlement`.
        ChildEvent::MessageSettled { .. } => false,
        // A child asking the root to store the rules its user-approved call offered. The root is
        // the only session that stores rules, and the UI never sees the request. A refused add
        // is reported as an error; the child's call stays approved.
        ChildEvent::RememberRules {
            delegating_session_id,
            rules: added,
        } => {
            // Rules from a child of a Session the root has left are not stored in the new one.
            if delegating_session_id == live.session().id() {
                apply_session_rule_change(rules, live, SessionRuleChange::Add(added));
            }
            false
        }
        ChildEvent::Finished {
            delegating_session_id,
            child_session_id,
            result,
        } => {
            if delegating_session_id != live.session().id() {
                return false;
            }
            match result {
                Ok(child) => {
                    let ended = child_outcome(&child);
                    if ended.is_none() {
                        tracing::warn!(child = %child.id(), "child finished without an outcome");
                    }
                    let imported = live.change(|draft| {
                        announce_child(draft, &child);
                        draft.live_mut().put_child(child.clone());
                        let imported =
                            draft.apply_certain_decider(|s| s.import_child_result(&child));
                        if let Some(outcome) = ended {
                            draft.emit(LiveChange::ChildEnded {
                                session_id: child_session_id,
                                outcome,
                            });
                        }
                        imported
                    });
                    imported
                        && child
                            .delegation()
                            .and_then(|metadata| metadata.outcome())
                            .is_some_and(RunOutcome::delivers_without_prompt)
                }
                Err(error) => {
                    let outcome = RunOutcome::Failed {
                        error: error.to_string(),
                        incomplete_response: String::new(),
                    };
                    live.change(|draft| {
                        // A child the root never listed has no delegation to announce, and one
                        // whose listed copy already settled keeps that outcome: followers see no
                        // end for either.
                        let ends = draft
                            .session()
                            .live()
                            .children()
                            .iter()
                            .any(|(id, listed)| {
                                *id == child_session_id
                                    && listed.delegation().is_none_or(|run| !run.is_settled())
                            });
                        draft.live_mut().fail_child(child_session_id, error);
                        if ends {
                            draft.emit(LiveChange::ChildEnded {
                                session_id: child_session_id,
                                outcome,
                            });
                        }
                    });
                    false
                }
            }
        }
    }
}

/// Applies a child event to the root's Live Session and, if the child
/// completed or failed, raises the coordinator's Wake signal (a pending Cancel
/// still wins). Called from the `select!` arm that awaits `next_child_event()`.
pub(super) fn forward_and_wake(
    role: &mut LoopRole,
    event: ChildEvent,
    live: &mut LiveSession,
    rules: &LoopRules,
) {
    let finished = finished_child(&event, live);
    if let Some(children) = role.root_subagents_mut() {
        children.settle_message(&event, live);
    }
    let wake = forward_child_event(event, live, rules);
    let Some(children) = role.root_subagents_mut() else {
        return;
    };
    if let Some((child, imported)) = finished {
        children.confirm_after_flush(child, imported, live.flush_handle());
    }
    if wake {
        children.raise_wake();
    }
}

#[cfg(test)]
mod delivery_tests;
#[cfg(test)]
mod tests;
