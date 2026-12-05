use super::provider_call::ProviderCall;
use super::{LoopEnv, SessionRuleChange, apply_session_rule_change, send_error};
use crate::agent::live_session::LiveSession;
use crate::agent::protocol::{Action, AgentError, Command, Reply};
use crate::agent::shell_permissions::LoopRules;
use crate::agent::subagents::{
    ChildCommand, ChildEvent, ChildHandoff, LaunchContext, SubagentCoordinator,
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
}
impl RootSubagents {
    pub(super) fn new(id: uuid::Uuid, factory: CoordinatorFactory) -> Self {
        let (owner, events) = factory(id);
        Self {
            last_launch_generation: None,
            owner,
            events,
            factory,
            binding: Arc::new(RwLock::new(None)),
            signal: ChildSignal::Idle,
        }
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
        env: LoopEnv<'_>,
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
                instructions: env.instruction_set.clone(),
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
    if let Some(children) = subagents {
        children.drain().await?;
        children.clear_wake();
        while let Ok(event) = children.events.try_recv() {
            // The Wake signal `forward_child_event` reports here is intentionally
            // discarded: the signal was just reset above as part of quiescing
            // after a cancellation, and re-raising Wake for an event flushed
            // during that drain would immediately resurrect a startup call right
            // after the caller asked to tear things down. Not a type migration
            // concern — this mirrors the original bool code, which also never
            // re-set `wake_pending` from events drained here.
            forward_child_event(event, live, rules)?;
        }
    }
    Ok(())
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
/// or only work the Client had not seen followed it (User Turns and a running Assistant Turn). A
/// nil id says the Client saw no turns. A coordinator-driven Cancel for a child names no turn, so
/// it stops the child regardless; a client-addressed one is checked against the child's own
/// Session.
fn names_active_work(session: &Session, turn_id: TurnId) -> bool {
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
        Turn::User(_) => true,
        Turn::Assistant(assistant) => assistant.ended_at().is_none(),
        Turn::DelegatedResult(_) | Turn::Summary(_) => false,
    })
}

/// What the root loop handles after routing.
pub(super) enum Routed {
    Action(Action),
    Shutdown,
}

/// Opens the request scope, then hands the root's own action to the loop. An action addressed to
/// a child goes to that child's loop with its request id and reply, so the child answers on its
/// effect; a retried request is answered from the index of whichever Session owns it.
pub(super) async fn route_command(
    subagents: Option<&mut RootSubagents>,
    root: uuid::Uuid,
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
    };
    if session_id == root {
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
    // A Cancel addressed to a child is routed like any other action: the child's own Session
    // checks the turn id and replies on its effect. The coordinator keeps `stop` for its own
    // drain/cancel-all only.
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
        Ok(ChildCommand::Delivered) => return None,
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
    let Command::Request {
        request_id,
        session_id,
        reply,
        action,
    } = command
    else {
        return;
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
        if let Err(error) = children.owner.request_cancel_all() {
            send_error(live, error);
        }
    }
}

/// Tells followers of a child the root has not listed yet: its own feed follows.
fn announce_child(draft: &mut SessionDraft, child: &Session) {
    let listed = draft
        .session()
        .live()
        .children()
        .iter()
        .any(|(id, _)| *id == child.id());
    if let (false, Some(delegation)) = (listed, child.delegation()) {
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

pub(super) fn forward_child_event(
    event: ChildEvent,
    live: &mut LiveSession,
    rules: &LoopRules,
) -> Result<bool, AgentError> {
    match event {
        // A child's latest Session replaces its entry in the root's live state, which is where
        // the UI reads it. A child of a Session the root has left is dropped.
        ChildEvent::Session {
            delegating_session_id,
            session,
        } => {
            if delegating_session_id == live.session().id() {
                live.change(|draft| {
                    announce_child(draft, &session);
                    draft.live_mut().put_child(session);
                });
            }
            Ok(false)
        }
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
            Ok(false)
        }
        ChildEvent::Finished {
            delegating_session_id,
            child_session_id,
            result,
        } => {
            if delegating_session_id != live.session().id() {
                return Ok(false);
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
                    Ok(imported
                        && child.delegation().is_some_and(|metadata| {
                            matches!(
                                metadata.outcome().cloned(),
                                Some(
                                    crate::agent::types::RunOutcome::Completed { .. }
                                        | crate::agent::types::RunOutcome::Failed { .. }
                                )
                            )
                        }))
                }
                Err(error) => {
                    let outcome = RunOutcome::Failed {
                        error: error.to_string(),
                        incomplete_response: String::new(),
                    };
                    live.change(|draft| {
                        // A child the root never listed has no delegation to announce, so
                        // followers see no end for it either.
                        let listed = draft
                            .session()
                            .live()
                            .children()
                            .iter()
                            .any(|(id, _)| *id == child_session_id);
                        draft.live_mut().fail_child(child_session_id, error);
                        if listed {
                            draft.emit(LiveChange::ChildEnded {
                                session_id: child_session_id,
                                outcome,
                            });
                        }
                    });
                    Ok(false)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::live_session::{LiveSession, SharedReplies, StartupSessionMode};
    use crate::agent::protocol::{Action, Command, Reply, ReplySender};
    use crate::agent::subagents::ChildHandoff;
    use crate::agent::types::event::Rejection;
    use crate::project::Project;
    use crate::session_store::SessionStore;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use tokio::sync::oneshot;

    fn live() -> (tempfile::TempDir, LiveSession) {
        let dir = tempfile::tempdir().unwrap();
        let store =
            SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
        let (live, _view) = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
        (dir, live)
    }

    fn handoff(replies: SharedReplies) -> ChildHandoff {
        ChildHandoff {
            servicing: Arc::new(AtomicBool::new(false)),
            replies,
        }
    }

    fn request(
        session_id: uuid::Uuid,
        request_id: uuid::Uuid,
        action: Action,
    ) -> (Command, oneshot::Receiver<Reply>) {
        let (reply, receiver) = ReplySender::channel();
        (
            Command::Request {
                request_id,
                session_id,
                reply,
                action,
            },
            receiver,
        )
    }

    #[test]
    fn a_drained_settled_reply_is_replayed_from_the_shared_index() {
        let (_dir, live) = live();
        let id = uuid::Uuid::new_v4();
        let original = Reply::Rejected {
            reason: Rejection::TurnMoved,
        };
        let replies: SharedReplies = Arc::default();
        replies.lock().unwrap().insert(id, original.clone());
        let handoff = handoff(replies);

        let (command, mut receiver) =
            request(uuid::Uuid::new_v4(), id, Action::SetMode("plan".into()));
        answer_drained(command, &live, Some(&handoff));

        assert_eq!(receiver.try_recv().unwrap(), original);
    }

    #[test]
    fn a_drained_request_replays_the_roots_own_settled_reply() {
        let (_dir, mut live) = live();
        let id = uuid::Uuid::new_v4();
        let (reply, _receiver) = ReplySender::channel();
        assert!(live.begin_request(id, reply));
        live.finish_request();
        let original = live.settled_reply(id).expect("the request is settled");

        let (command, mut receiver) =
            request(live.session().id(), id, Action::SetMode("plan".into()));
        answer_drained(command, &live, None);

        assert_eq!(receiver.try_recv().unwrap(), original);
    }

    #[test]
    fn a_drained_approval_is_refused_as_not_waiting() {
        let (_dir, live) = live();
        let (command, mut receiver) =
            request(uuid::Uuid::new_v4(), uuid::Uuid::new_v4(), approval());
        answer_drained(command, &live, Some(&handoff(Arc::default())));

        assert_eq!(
            receiver.try_recv().unwrap(),
            Reply::Rejected {
                reason: Rejection::NotWaiting
            }
        );
    }

    #[test]
    fn a_drained_cancel_is_refused_as_moved_and_recorded_for_a_retry() {
        let (_dir, live) = live();
        let id = uuid::Uuid::new_v4();
        let replies: SharedReplies = Arc::default();
        let handoff = handoff(replies.clone());
        let session_id = uuid::Uuid::new_v4();
        let cancel = || Action::Cancel {
            turn_id: uuid::Uuid::new_v4(),
        };

        let (command, mut receiver) = request(session_id, id, cancel());
        answer_drained(command, &live, Some(&handoff));

        let refusal = Reply::Rejected {
            reason: Rejection::TurnMoved,
        };
        assert_eq!(receiver.try_recv().unwrap(), refusal);
        // The refusal is indexed, so a same-id retry replays it rather than recomputing.
        assert_eq!(replies.lock().unwrap().get(&id), Some(&refusal));

        let (retry, mut retried) = request(session_id, id, cancel());
        answer_drained(retry, &live, Some(&handoff));
        assert_eq!(retried.try_recv().unwrap(), refusal);
    }

    #[test]
    fn a_drained_other_action_is_refused_as_child_not_waiting() {
        let (_dir, live) = live();
        let (command, mut receiver) = request(
            uuid::Uuid::new_v4(),
            uuid::Uuid::new_v4(),
            Action::SetMode("plan".into()),
        );
        answer_drained(command, &live, Some(&handoff(Arc::default())));

        assert_eq!(
            receiver.try_recv().unwrap(),
            Reply::Rejected {
                reason: Rejection::ChildNotWaiting
            }
        );
    }

    fn approval() -> Action {
        Action::ToolApproval {
            tool_item_id: uuid::Uuid::new_v4(),
            decision: crate::agent::protocol::Decision::Approve { note: None },
        }
    }

    fn child_of(parent: uuid::Uuid) -> Session {
        use crate::agent::types::{AssignmentProvenance, DelegatedAssignment, DelegationMetadata};
        Session::delegated(
            Default::default(),
            DelegationMetadata::new(
                parent,
                "spawn-1".into(),
                "general".into(),
                None,
                DelegatedAssignment {
                    provenance: AssignmentProvenance::DelegatingAssistant,
                    text: "look".into(),
                },
                "label".into(),
            ),
        )
    }

    fn finished(
        root: uuid::Uuid,
        child: &Session,
        result: Result<Session, AgentError>,
    ) -> ChildEvent {
        ChildEvent::Finished {
            delegating_session_id: root,
            child_session_id: child.id(),
            result,
        }
    }

    /// The live changes waiting for a follower, with the feed's end seen as `None`.
    #[cfg(feature = "daemon")]
    async fn live_changes(
        attached: &mut crate::agent::live_session::attach::Attachment,
    ) -> Vec<Option<crate::agent::types::LiveChange>> {
        use crate::agent::live_session::attach::SessionUpdate;
        let mut got = Vec::new();
        while let Ok(update) =
            tokio::time::timeout(std::time::Duration::from_millis(50), attached.recv()).await
        {
            match update.unwrap() {
                Some(SessionUpdate::Live { change, .. }) => got.push(Some(change)),
                Some(_) => {}
                None => got.push(None),
            }
        }
        got
    }

    #[cfg(feature = "daemon")]
    #[tokio::test]
    async fn a_new_child_emits_started_once_and_a_finishing_child_emits_ended_not_closed() {
        use crate::agent::types::LiveChange;
        let (_dir, mut live) = live();
        let root = live.session().id();
        let mut attached = live.attach(None).await.unwrap();
        let mut child = child_of(root);
        let rules = LoopRules::None;

        forward_child_event(
            ChildEvent::Session {
                delegating_session_id: root,
                session: child.clone(),
            },
            &mut live,
            &rules,
        )
        .unwrap();
        forward_child_event(
            ChildEvent::Session {
                delegating_session_id: root,
                session: child.clone(),
            },
            &mut live,
            &rules,
        )
        .unwrap();
        crate::agent::types::apply_decider(&mut child, |s| {
            s.settle_delegation(crate::agent::types::RunOutcome::Completed {
                response: "done".into(),
            })
        })
        .unwrap();
        forward_child_event(finished(root, &child, Ok(child.clone())), &mut live, &rules).unwrap();

        let changes = live_changes(&mut attached).await;
        assert_eq!(changes.len(), 2, "started once, then ended: {changes:?}");
        assert!(matches!(
            &changes[0],
            Some(LiveChange::ChildStarted { session_id, delegation })
                if *session_id == child.id() && delegation.label == "label"
        ));
        assert!(matches!(
            &changes[1],
            Some(LiveChange::ChildEnded { session_id, outcome: crate::agent::types::RunOutcome::Completed { response } })
                if *session_id == child.id() && response == "done"
        ));
        assert!(
            changes.iter().all(Option::is_some),
            "the root's feed did not close with its child"
        );
        assert_eq!(
            live.session().live().children().len(),
            1,
            "the child stays listed"
        );
    }

    #[tokio::test]
    async fn a_child_returned_without_an_outcome_is_tolerated_and_imports_nothing() {
        let (_dir, mut live) = live();
        let root = live.session().id();
        let child = child_of(root);
        let before = live.session().clone();

        let wake = forward_child_event(
            finished(root, &child, Ok(child.clone())),
            &mut live,
            &LoopRules::None,
        )
        .unwrap();

        assert!(!wake, "no wake");
        assert_eq!(
            live.session().turns().len(),
            before.turns().len(),
            "no result is imported"
        );
    }

    #[cfg(feature = "daemon")]
    #[tokio::test]
    async fn a_child_returned_without_an_outcome_emits_no_end() {
        use crate::agent::types::LiveChange;
        let (_dir, mut live) = live();
        let root = live.session().id();
        let child = child_of(root);
        let mut attached = live.attach(None).await.unwrap();

        forward_child_event(
            finished(root, &child, Ok(child.clone())),
            &mut live,
            &LoopRules::None,
        )
        .unwrap();

        let changes = live_changes(&mut attached).await;
        assert!(
            changes
                .iter()
                .all(|change| !matches!(change, Some(LiveChange::ChildEnded { .. }))),
            "{changes:?}"
        );
    }

    #[cfg(feature = "daemon")]
    #[tokio::test]
    async fn a_child_loop_that_ends_with_an_error_ends_as_failed_with_that_error() {
        use crate::agent::types::{LiveChange, RunOutcome};
        let (_dir, mut live) = live();
        let root = live.session().id();
        let child = child_of(root);
        let mut attached = live.attach(None).await.unwrap();
        forward_child_event(
            ChildEvent::Session {
                delegating_session_id: root,
                session: child.clone(),
            },
            &mut live,
            &LoopRules::None,
        )
        .unwrap();

        forward_child_event(
            finished(root, &child, Err(AgentError::Other("loop broke".into()))),
            &mut live,
            &LoopRules::None,
        )
        .unwrap();

        let changes = live_changes(&mut attached).await;
        let [
            Some(LiveChange::ChildStarted { .. }),
            Some(LiveChange::ChildEnded {
                session_id,
                outcome: RunOutcome::Failed { error, .. },
            }),
        ] = &changes[..]
        else {
            panic!("expected one failed end, got {changes:?}");
        };
        assert_eq!(*session_id, child.id());
        assert!(error.contains("loop broke"));
    }

    #[cfg(feature = "daemon")]
    #[tokio::test]
    async fn a_child_loop_error_for_a_child_never_listed_ends_nothing() {
        let (_dir, mut live) = live();
        let root = live.session().id();
        let child = child_of(root);
        let mut attached = live.attach(None).await.unwrap();

        forward_child_event(
            finished(root, &child, Err(AgentError::Other("loop broke".into()))),
            &mut live,
            &LoopRules::None,
        )
        .unwrap();

        assert!(live_changes(&mut attached).await.is_empty());
    }

    #[cfg(feature = "daemon")]
    #[tokio::test]
    async fn a_finished_child_of_another_session_ends_nothing() {
        let (_dir, mut live) = live();
        let child = child_of(uuid::Uuid::new_v4());
        let mut attached = live.attach(None).await.unwrap();

        forward_child_event(
            finished(
                child.delegation().unwrap().delegating_session_id,
                &child,
                Ok(child.clone()),
            ),
            &mut live,
            &LoopRules::None,
        )
        .unwrap();

        assert!(live_changes(&mut attached).await.is_empty());
    }

    #[test]
    fn cancel_absorbs_a_later_wake() {
        let mut signal = ChildSignal::Idle;
        signal.raise_cancel();
        signal.raise_wake();
        assert_eq!(signal, ChildSignal::Cancel);
    }

    #[test]
    fn wake_then_cancel_becomes_cancel() {
        let mut signal = ChildSignal::Idle;
        signal.raise_wake();
        assert_eq!(signal, ChildSignal::Wake);
        signal.raise_cancel();
        assert_eq!(signal, ChildSignal::Cancel);
    }

    #[test]
    fn clear_wake_resets_to_idle_but_leaves_cancel_alone() {
        let mut signal = ChildSignal::Idle;
        signal.raise_wake();
        signal.clear_wake();
        assert_eq!(signal, ChildSignal::Idle);

        let mut signal = ChildSignal::Idle;
        signal.raise_cancel();
        signal.clear_wake();
        assert_eq!(signal, ChildSignal::Cancel);
    }

    #[test]
    fn clear_cancel_resets_to_idle_but_leaves_wake_alone() {
        let mut signal = ChildSignal::Idle;
        signal.raise_cancel();
        signal.clear_cancel();
        assert_eq!(signal, ChildSignal::Idle);

        let mut signal = ChildSignal::Idle;
        signal.raise_wake();
        signal.clear_cancel();
        assert_eq!(signal, ChildSignal::Wake);
    }
}
