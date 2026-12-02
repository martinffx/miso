use super::provider_call::ProviderCall;
use super::{LoopEnv, SessionRuleChange, apply_session_rule_change, send_error};
use crate::agent::live_session::LiveSession;
use crate::agent::protocol::{Action, AgentError, Command, DecisionRejection};
use crate::agent::shell_permissions::LoopRules;
use crate::agent::subagents::{
    ChildCommand, ChildEvent, LaunchContext, StopStatus, SubagentCoordinator,
};
use crate::agent::tools::subagent::{SharedSpawnBinding, SpawnBinding};
use crate::agent::types::event::Rejection;
use crate::agent::types::{CallSettings, ItemId, Session, SessionKind, TurnId};
use crate::agent::types::{PromptFailure, PromptKey};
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
                && names_current_turn(live.session(), *turn_id)
        }
        _ => false,
    }
}

/// Whether a Cancel naming `turn_id` stops `session`'s current turn. A child's loop is told by its
/// root, which has already checked, so it takes any Cancel.
fn names_current_turn(session: &Session, turn_id: TurnId) -> bool {
    matches!(session.kind(), SessionKind::Delegated(_)) || session.current_turn_id() == turn_id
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
            if !names_current_turn(live.session(), *turn_id) {
                live.record_rejection(Rejection::TurnMoved);
                return None;
            }
            cancel_children(subagents, live);
        }
        return Some(Routed::Action(action));
    }
    if let Action::Cancel { turn_id } = &action {
        if !live.begin_request(request_id, reply) {
            return None;
        }
        let moved = live.session().live().children().iter().any(|(id, child)| {
            *id == session_id
                && (child.current_turn_id() != *turn_id
                    || child.delegation().is_some_and(|run| run.is_settled()))
        });
        if moved {
            live.record_rejection(Rejection::TurnMoved);
            return None;
        }
        let stopped = match subagents.as_deref() {
            Some(children) => children.owner.handle().stop(session_id).await,
            None => Err(AgentError::Other("unknown child Session".into())),
        };
        match stopped {
            Ok(StopStatus::Cancelling) => {}
            // The child already finished: no turn of it is left to stop.
            Ok(StopStatus::Terminal(_)) => live.record_rejection(Rejection::TurnMoved),
            Err(error) => {
                live.change(|draft| draft.live_mut().fail_child(session_id, error));
                live.record_rejection(Rejection::UnknownSession);
            }
        }
        return None;
    }
    let tool_item_id = match &action {
        Action::ToolApproval { tool_item_id, .. } => Some(*tool_item_id),
        _ => None,
    };
    let delivery = match subagents.as_deref() {
        Some(children) => {
            children
                .owner
                .command(session_id, request_id, reply.clone(), action)
                .await
        }
        None => Ok(ChildCommand::Unknown),
    };
    let (unknown, error) = match delivery {
        // The child's loop owns the request now and answers it.
        Ok(ChildCommand::Delivered) => return None,
        Ok(ChildCommand::Unknown) => (true, None),
        Ok(ChildCommand::NotWaiting) => (false, None),
        Err(error) => (false, Some(error)),
    };
    // The child cannot answer, so the root does, and indexes the reply for a retry.
    if !live.begin_request(request_id, reply) {
        return None;
    }
    match tool_item_id {
        // A refused decision is published against its call, under the child's session id, so
        // the UI can offer it again.
        Some(tool_item_id) => {
            live.change(|draft| {
                draft.live_mut().fail_prompt(
                    PromptKey {
                        session_id,
                        tool_item_id,
                    },
                    PromptFailure::Decision(DecisionRejection::NotWaiting),
                );
            });
            live.record_rejection(if unknown {
                Rejection::UnknownSession
            } else {
                Rejection::from(DecisionRejection::NotWaiting)
            });
        }
        None => {
            let error = error.unwrap_or_else(|| AgentError::Other("child is not waiting".into()));
            live.change(|draft| draft.live_mut().fail_child(session_id, error));
            live.record_rejection(if unknown {
                Rejection::UnknownSession
            } else {
                Rejection::ChildNotWaiting
            });
        }
    }
    None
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
                live.change(|draft| draft.live_mut().put_child(session));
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
                    let imported = live.change(|draft| {
                        draft.live_mut().put_child(child.clone());
                        draft.apply_certain_decider(|s| s.import_child_result(&child))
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
                    live.change(|draft| draft.live_mut().fail_child(child_session_id, error));
                    Ok(false)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ChildSignal;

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
