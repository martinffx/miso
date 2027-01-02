use super::delegated_messages::{Sending, UserInput, record_stop, stopped_child};
use super::history::History;
use super::provider_call::ProviderCall;
use super::work::log_stop;
use super::{LoopEnv, LoopRole, SessionRuleChange, apply_session_rule_change, send_error};
use crate::command::{Command, Followed, LinesReply, Read, ReadReply};
use crate::subagents::{
    ChildCommand, ChildEnd, ChildEvent, ChildHandoff, Confirmation, CoordinatorUpdate,
    LaunchContext, SubagentCoordinator,
};
use crate::tools::subagent::{SharedSpawnBinding, SpawnBinding};
use miso_core::config::ModelId;
use miso_core::prompt::PromptMode;
use miso_core::protocol::{Action, AgentError, Message, Reply};
use miso_core::shell_permissions::{LoopRules, RememberedRules};
use miso_core::types::event::Rejection;
use miso_core::types::{
    CallSettings, ItemId, LiveChange, RunOutcome, Session, SessionKind, Turn, TurnId,
};
use miso_session::{FlushHandle, LiveSession, read_log};
use miso_tools::ToolRegistry;
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use tokio::sync::mpsc;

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
pub(super) type LaunchGeneration = (ModelId, String, usize);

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
    binding: SharedSpawnBinding,
    signal: ChildSignal,
    /// The user's messages to Subagents that main has not yet answered. Boxed to keep `LoopRole`'s
    /// variants close in size.
    sending: Box<Sending>,
    /// Boxed for the same reason.
    history: Box<History>,
}
impl RootSubagents {
    pub(super) fn new(
        (owner, events): (SubagentCoordinator, mpsc::UnboundedReceiver<ChildEvent>),
    ) -> Self {
        Self {
            last_launch_generation: None,
            owner,
            events,
            binding: Arc::new(RwLock::new(None)),
            signal: ChildSignal::Idle,
            sending: Box::default(),
            history: Box::default(),
        }
    }

    /// Applies reloaded values to the Coordinator.
    pub(super) async fn reload(&mut self, update: CoordinatorUpdate) -> Result<(), AgentError> {
        self.invalidate_launch();
        self.owner.update(update).await
    }

    /// Whether a message of the user's to a Subagent is still unanswered.
    pub(super) fn is_sending(&self) -> bool {
        !self.sending.is_empty()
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
    /// Starts `child` again on its open Assignment; with no `context` it cannot be.
    pub(super) fn continue_assignment(&mut self, child: Session, context: Option<LaunchContext>) {
        self.owner.handle().continue_assignment(child, context);
    }
    /// Next child event. A closed channel (the coordinator task
    /// exited) never resolves, so it cannot win a `select!` arm forever. Loads of finished
    /// Subagents are taken in while it waits.
    pub(super) async fn recv_event(&mut self) -> ChildEvent {
        loop {
            tokio::select! {
                biased;
                Some(event) = self.events.recv() => return event,
                () = self.history.step() => {}
            }
        }
    }
    /// Answers with Subagent `id`: a running one's loop takes the request, and one with no loop
    /// is answered from its log.
    pub(super) async fn read(&mut self, live: &LiveSession, id: uuid::Uuid, reply: ReadReply) {
        let children = live.feed_handle().children();
        if let Some(feed) = children.get(id) {
            // A loop that no longer reads, or is not ready to, leaves it to its feed.
            if !self.owner.read(id, reply.clone()).await
                && let Some(attachment) = feed.follow()
            {
                let _ = reply.send(Ok(Read::Followed(Followed::new(attachment))));
            }
            return;
        }
        let (store, root) = (live.store().clone(), live.id());
        self.history.read(&children, id, reply, move || {
            let (seq, stored) = store.read_child_with_seq(root, id)?;
            Ok((seq, stored.session))
        });
    }
    /// Answers with the lines of finished Subagent `id`'s log, read off the runtime's threads.
    pub(super) fn lines(&self, live: &LiveSession, id: uuid::Uuid, reply: LinesReply) {
        let path = live.store().child_log_path(live.id(), id);
        tokio::task::spawn_blocking(move || {
            let _ = reply.send(read_log(&path).map_err(Into::into));
        });
    }
    /// A Subagent that started again is no longer what its log held.
    fn forget_restarted(&mut self, live: &LiveSession, event: &ChildEvent) {
        if let ChildEvent::Started { session, .. } = event {
            self.history
                .restarted(&live.feed_handle().children(), session.id());
        }
    }
    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn replace_events(&mut self, events: mpsc::UnboundedReceiver<ChildEvent>) {
        self.events = events;
    }
    /// Rebuilds the child launch context and rebinds the coordinator, but only when the Model,
    /// mode or the number of assembled tool calls changed since the last refresh.
    pub(super) fn refresh_if_stale(
        &mut self,
        (settings, prompt_mode): (&CallSettings, &PromptMode),
        call: &ProviderCall,
        env: &LoopEnv,
        registry: &ToolRegistry,
    ) {
        let generation = (
            // The provider-qualified ID, so a provider change invalidates the context too.
            settings.model.clone(),
            prompt_mode.id().to_string(),
            call.call_count(),
        );
        if !launch_context_stale(self.last_launch_generation.as_ref(), &generation) {
            return;
        }
        let context = launch_context(settings, prompt_mode, env, registry);
        self.refresh(context, call.tool_call_ids());
        self.last_launch_generation = Some(generation);
    }

    pub(super) fn refresh(
        &mut self,
        context: LaunchContext,
        tool_call_ids: HashMap<ItemId, String>,
    ) {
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
            handle.confirm(child, Confirmation::of(imported, &flushed));
        });
    }

    pub(super) async fn drain(&mut self, end: ChildEnd) -> Result<(), AgentError> {
        *self
            .binding
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = None;
        self.owner.drain(end, false).await?;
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

/// What a Subagent resolves its definition against: `settings` in `mode`.
pub(super) fn launch_context(
    settings: &CallSettings,
    mode: &PromptMode,
    env: &LoopEnv,
    registry: &ToolRegistry,
) -> LaunchContext {
    LaunchContext {
        settings: settings.clone(),
        tools: Arc::new(registry.for_child(mode.id(), None)),
        mode: mode.clone(),
        instructions: (*env.instruction_set).clone(),
    }
}

pub(super) async fn drain_children(
    subagents: Option<&mut RootSubagents>,
    live: &mut LiveSession,
    rules: &LoopRules,
    end: ChildEnd,
) -> Result<(), AgentError> {
    let Some(children) = subagents else {
        return Ok(());
    };
    // No message is handed to the coordinator from here: the drain asks it to stop, and it must not
    // start a Subagent after. What it already has is answered by the drain; what is still flushing
    // is refused when its task finds the gate shut. Nothing before the drain request waits.
    children.sending.shut();
    let drained = children.drain(end).await;
    children.clear_wake();
    // Every task is now over: the coordinator answered each message it had, so a message is settled
    // by an event that is already in the channel.
    children.sending.join().await;
    let mut finished = Vec::new();
    while let Ok(event) = children.events.try_recv() {
        let ended = finished_child(&event, live);
        children.sending.settled(&event, live);
        children.forget_restarted(live, &event);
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
            children
                .owner
                .handle()
                .confirm(child, Confirmation::of(importable, &flushed));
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
        } if *delegating_session_id == live.id() => Some((
            *child_session_id,
            result
                .as_ref()
                .is_ok_and(|child| child_outcome(child).is_some()),
        )),
        _ => None,
    }
}

/// Whether a Cancel naming `turn_id` stops `session`'s active work: the named turn is the latest,
/// or only work the Client had not seen followed it (User Turns, Delegated Messages and a running
/// Assistant Turn). A result that arrives during an ACP prompt also leaves that prompt
/// running. A nil id says the Client saw no turns. A coordinator-driven Cancel for a
/// child names no turn, so it stops the child regardless; a client-addressed one is checked
/// against the child's own Session.
pub(super) fn names_active_work(session: &Session, turn_id: TurnId) -> bool {
    // A coordinator-driven cancel (a drain or a stop) names no turn: it stops a child even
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
    let external_prompt = matches!(
        session.runtime(),
        miso_core::types::SessionRuntime::Acp { .. }
    ) && session.delegation().is_none()
        && !turn_id.is_nil()
        && turns
            .iter()
            .take(after)
            .rev()
            .find_map(|turn| turn.as_assistant())
            .is_some_and(|t| t.ended_at().is_none());
    turns.iter().skip(after).all(|turn| match &**turn {
        Turn::User(_) | Turn::DelegatedMessage(_) => true,
        Turn::Assistant(assistant) => assistant.ended_at().is_none(),
        Turn::DelegatedResult(_) => external_prompt,
        Turn::Summary(_) => false,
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
    mut subagents: Option<&mut RootSubagents>,
    skills: &miso_core::skills::SkillCatalog,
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
            end_children(subagents, live, ChildEnd::Close);
            return Some(Routed::Shutdown);
        }
        Command::Clear => {
            stop_children(subagents, live).await;
            return Some(Routed::Shutdown);
        }
        Command::Reload(_)
        | Command::BuildFresh { .. }
        | Command::StartPlan { .. }
        | Command::PlanReviews(_) => return None,
        Command::Read { session_id, reply } => {
            if session_id == live.id() {
                follow_own(live, reply);
            } else if let Some(children) = subagents {
                children.read(live, session_id, reply).await;
            }
            return None;
        }
        Command::Lines { session_id, reply } => {
            if let Some(children) = subagents {
                children.lines(live, session_id, reply);
            }
            return None;
        }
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
            stop_children(subagents.as_deref_mut(), live).await;
        }
        return Some(Routed::Action(action));
    }
    if let (Some(input), Some(children)) = (UserInput::of(&action), subagents.as_deref_mut()) {
        if live.begin_request(request_id, reply) {
            let handle = children.owner.handle();
            children
                .sending
                .deliver_user_input(handle, skills, live, request_id, session_id, input);
        }
        return None;
    }
    // A Cancel addressed to a child is routed like any other action: the child's own Session
    // checks the turn id and replies on its effect. The coordinator keeps `stop` for its own
    // drains only. One the child's feed says stops active work is recorded when the child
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
        live.feed_handle().children().fail(session_id, error);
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

/// Answers a read of the loop's own Session. With the history dropped, as a loop that ends asleep
/// has it, the request is dropped unanswered.
fn follow_own(live: &LiveSession, reply: ReadReply) {
    if let Some(attachment) = live.feed_handle().follow() {
        // Whoever asked may have gone.
        let _ = reply.send(Ok(Read::Followed(Followed::new(attachment))));
    }
}

/// Answers a command drained at the loop's end. A request a Subagent already settled gets the
/// Subagent's reply again: main's own index does not have it. Any other goes to `answer_drained`,
/// and so does user input to a Subagent, which main's own index answers.
pub(super) async fn answer_drained_command(
    command: Command,
    live: &LiveSession,
    subagents: Option<&mut RootSubagents>,
    handoff: Option<&ChildHandoff>,
) {
    if let Some(children) = subagents
        && let Command::Request {
            request_id,
            session_id,
            reply,
            action,
        } = &command
        && *session_id != live.id()
        && UserInput::of(action).is_none()
        && let Ok(Some(settled)) = children.owner.settled_reply(*session_id, *request_id).await
    {
        reply.clone().send(settled);
        return;
    }
    answer_drained(command, live, handoff);
}

/// Answers a command the loop received after it stopped polling its channel, so it is not dropped
/// without a reply. A request the child already settled (or the root's own index holds) is replayed;
/// an unsettled one gets the same refusal `route_command` gives a stopped child, and that refusal is
/// written to the shared index so a same-id retry replays it.
pub(super) fn answer_drained(command: Command, live: &LiveSession, handoff: Option<&ChildHandoff>) {
    let (request_id, reply, action) = match command {
        Command::Request {
            request_id,
            reply,
            action,
            ..
        } => (request_id, reply, action),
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
        Command::Shutdown
        | Command::Clear
        | Command::BuildFresh { .. }
        | Command::StartPlan { .. }
        | Command::PlanReviews(_)
        | Command::Lines { .. }
        | Command::Reload(_) => return,
        // One passed to a Subagent's loop as it ended: its Live Session still holds it.
        Command::Read { session_id, reply } => {
            if session_id == live.id() {
                follow_own(live, reply);
            }
            return;
        }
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
        .or_else(|| live.settled_reply(request_id));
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

/// `end_children` for the user's stop, which is saved first: the Subagents are cancelled before
/// the loop takes the command. A Subagent's own loop has none, and saves its stop as it takes it.
async fn stop_children(mut subagents: Option<&mut RootSubagents>, live: &mut LiveSession) {
    // A settled child can already have released its slot while its result
    // waits for the automatic prompt. Keep this stop across a daemon restart.
    if (subagents.is_some()
        && (live.session().has_work_to_stop() || live.feed_handle().children().any_open()))
        || live.session().wakes_for_external_result()
    {
        // Shut first: a message waiting on main's log must not be handed over during the save.
        if let Some(children) = subagents.as_deref_mut() {
            children.sending.shut();
        }
        log_stop(live).await;
    }
    end_children(subagents, live, ChildEnd::Stop);
}

/// Tells every running child to end; a failure is recorded as the Session's error.
fn end_children(subagents: Option<&mut RootSubagents>, live: &mut LiveSession, end: ChildEnd) {
    if let Some(children) = subagents {
        children.signal.raise_cancel();
        // Before the coordinator is asked to drain, so no message reaches it after.
        children.sending.shut();
        if let Err(error) = children.owner.request_end_all(end) {
            send_error(live, error);
        }
    }
}

/// How a finished child ended, if its delegation settled. A child closed on a turn waiting for
/// the user leaves it open: nothing is imported, and the next open of the root continues it.
fn child_outcome(child: &Session) -> Option<RunOutcome> {
    child
        .delegation()
        .and_then(|metadata| metadata.outcome().cloned())
}

/// Applies a child event to the root's Live Session; true when it brought in a result main should
/// wake for.
pub(super) fn forward_child_event(
    event: ChildEvent,
    live: &mut LiveSession,
    rules: &LoopRules,
) -> bool {
    match event {
        // Followers join on the announcement, which a Subagent recovery held before its Feed
        // existed gets too.
        ChildEvent::Started {
            delegating_session_id,
            session,
        } => {
            if delegating_session_id == live.id()
                && let Some(delegation) = session.delegation().cloned()
            {
                live.change(|draft| {
                    draft.emit(LiveChange::ChildStarted {
                        session_id: session.id(),
                        delegation,
                    });
                });
            }
            false
        }
        // Main settles the user's message in `Sending::settled`, before this.
        ChildEvent::MessageSettled { .. } => false,
        // Only wakes the loop, which then checks whether it may close.
        ChildEvent::Released => false,
        // A child asking the root to store the rules its user-approved call offered, shell or
        // MCP. The root is the only session that stores rules, and the UI never sees the request.
        // A refused add is reported as an error; the child's call stays approved.
        ChildEvent::RememberRules {
            delegating_session_id,
            rules: added,
        } => {
            // Rules from a child of a Session the root has left are not stored in the new one.
            if delegating_session_id == live.id() {
                match added {
                    RememberedRules::Shell(added) => {
                        apply_session_rule_change(rules, live, SessionRuleChange::Add(added));
                    }
                    RememberedRules::Mcp(added) => {
                        apply_session_rule_change(rules, live, SessionRuleChange::AddMcp(added));
                    }
                }
            }
            false
        }
        ChildEvent::Finished {
            delegating_session_id,
            child_session_id,
            result,
        } => {
            if delegating_session_id != live.id() {
                return false;
            }
            match result {
                Ok(child) => {
                    let ended = child_outcome(&child);
                    let imported = live.change(|draft| {
                        let imported =
                            draft.apply_certain_decider(|s| s.import_child_result(&child));
                        if let Some(outcome) = ended {
                            draft.emit(LiveChange::ChildEnded {
                                session_id: child_session_id,
                                outcome,
                                context_breakdown: child.assignment_breakdown(),
                            });
                        }
                        imported
                    });
                    // After the commit, so that an attach always finds it in one of the two.
                    if child_outcome(&child).is_some() {
                        live.feed_handle().children().retire(&child);
                    }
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
                    let children = live.feed_handle().children();
                    // A child the root never had has no delegation to announce, and one that
                    // already failed keeps that outcome: followers see no end for either.
                    let ends = children.session(child_session_id).is_some_and(|listed| {
                        listed.followed
                            || listed
                                .session
                                .delegation()
                                .is_some_and(|run| !run.is_settled())
                    });
                    let failed = children.fail(child_session_id, error.clone());
                    live.change(|draft| {
                        if ends {
                            let context_breakdown =
                                failed.as_ref().and_then(Session::assignment_breakdown);
                            draft.emit(LiveChange::ChildEnded {
                                session_id: child_session_id,
                                outcome,
                                context_breakdown,
                            });
                        }
                    });
                    false
                }
            }
        }
    }
}

/// Applies a child event to the root's Live Session and, if it brought in any result but a
/// cancelled one and main is not held, raises the coordinator's Wake signal (a pending Cancel
/// still wins). Called from the `select!` arm that awaits `next_child_event()`.
pub(super) fn forward_and_wake(
    role: &mut LoopRole,
    event: ChildEvent,
    live: &mut LiveSession,
    rules: &LoopRules,
) {
    let finished = finished_child(&event, live);
    if let Some(children) = role.root_subagents_mut() {
        children.sending.settled(&event, live);
        children.forget_restarted(live, &event);
    }
    let wake = forward_child_event(event, live, rules);
    let Some(children) = role.root_subagents_mut() else {
        return;
    };
    if let Some((child, imported)) = finished {
        children.confirm_after_flush(child, imported, live.flush_handle());
    }
    // A held root keeps the result for the user's message.
    if wake && !live.session().continuation().holds() {
        children.raise_wake();
    }
}

#[cfg(test)]
mod delivery_tests;
#[cfg(test)]
mod tests;
