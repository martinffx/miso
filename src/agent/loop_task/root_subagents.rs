use super::{SessionRuleChange, apply_session_rule_change, send_error, send_snapshot};
use crate::agent::live_session::LiveSession;
use crate::agent::protocol::{AgentError, AgentEvent, Command, DecisionRejection};
use crate::agent::shell_permissions::LoopRules;
use crate::agent::subagents::{ChildEvent, LaunchContext, SubagentCoordinator};
use crate::agent::tools::subagent::{SharedSpawnBinding, SpawnBinding};
use crate::agent::types::{ItemId, Session};
use crate::agent::types::{PromptFailure, PromptKey};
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

pub(super) struct RootSubagents {
    owner: SubagentCoordinator,
    events: mpsc::UnboundedReceiver<ChildEvent>,
    factory: CoordinatorFactory,
    binding: SharedSpawnBinding,
    provider: String,
    signal: ChildSignal,
}
impl RootSubagents {
    pub(super) fn new(id: uuid::Uuid, provider: String, factory: CoordinatorFactory) -> Self {
        let (owner, events) = factory(id);
        Self {
            owner,
            events,
            factory,
            binding: Arc::new(RwLock::new(None)),
            provider,
            signal: ChildSignal::Idle,
        }
    }
    pub(super) fn binding(&self) -> SharedSpawnBinding {
        self.binding.clone()
    }
    pub(super) fn provider(&self) -> &str {
        &self.provider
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

pub(super) fn root_scoped_command(
    root: uuid::Uuid,
    owner: uuid::Uuid,
    command: Command,
) -> Option<Command> {
    (root == owner && matches!(command, Command::Cancel | Command::ToolApproval { .. }))
        .then_some(command)
}

pub(super) fn signal_child_cancellation(
    subagents: Option<&mut RootSubagents>,
) -> Result<(), AgentError> {
    if let Some(children) = subagents {
        children.signal.raise_cancel();
        children.owner.request_cancel_all()?;
    }
    Ok(())
}

pub(super) async fn drain_children(
    subagents: Option<&mut RootSubagents>,
    live: &mut LiveSession,
    events: &mpsc::Sender<AgentEvent>,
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
            forward_child_event(event, events, live, rules).await?;
        }
    }
    Ok(())
}

pub(super) async fn route_command(
    subagents: Option<&mut RootSubagents>,
    root: uuid::Uuid,
    command: Command,
    live: &mut LiveSession,
    events: &mpsc::Sender<AgentEvent>,
) -> Option<Command> {
    let command = match command {
        Command::SessionCommand {
            session_id,
            command,
        } if session_id == root => root_scoped_command(root, session_id, *command)?,
        Command::SessionCommand {
            session_id,
            command,
        } => {
            let rejected = match &*command {
                Command::ToolApproval { tool_item_id, .. } => Some(*tool_item_id),
                _ => None,
            };
            let result = if let Some(children) = subagents.as_deref() {
                let owner = &children.owner;
                if matches!(*command, Command::Cancel) {
                    owner.handle().stop(session_id).await.map(|_| ())
                } else {
                    owner.command(session_id, *command).await
                }
            } else {
                Err(AgentError::Other("unknown child Session".into()))
            };
            if let Err(error) = result {
                // A refused decision is published against its call, under the child's session
                // id, so the UI can offer it again.
                match rejected {
                    Some(tool_item_id) => live.update(|session| {
                        session.live_mut().fail_prompt(
                            PromptKey {
                                session_id,
                                tool_item_id,
                            },
                            PromptFailure::Decision(DecisionRejection::NotWaiting),
                        );
                    }),
                    None => {
                        let _ = events
                            .send(AgentEvent::SessionEvent {
                                root_session_id: root,
                                session_id,
                                event: Box::new(AgentEvent::Error(error)),
                            })
                            .await;
                    }
                }
            }
            return None;
        }
        command => command,
    };
    if matches!(command, Command::Cancel | Command::Shutdown) {
        cancel_children(subagents, live, events).await;
    }
    Some(command)
}

/// Asks every running child to stop; a failure is reported as an error event.
pub(super) async fn cancel_children(
    subagents: Option<&mut RootSubagents>,
    live: &mut LiveSession,
    events: &mpsc::Sender<AgentEvent>,
) {
    if let Some(children) = subagents {
        children.signal.raise_cancel();
        if let Err(error) = children.owner.request_cancel_all() {
            let _ = send_error(live, events, error).await;
        }
    }
}

pub(super) async fn forward_child_event(
    event: ChildEvent,
    events: &mpsc::Sender<AgentEvent>,
    live: &mut LiveSession,
    rules: &LoopRules,
) -> Result<bool, AgentError> {
    // A child asking the root to store the rules its user-approved call offered. The root is
    // the only session that stores rules, and the UI never sees the request. A refused add is
    // reported as an error; the child's call stays approved. A closed event channel surfaces
    // on the loop's next send, as it does for the forwards below.
    if let ChildEvent::Event {
        event: AgentEvent::RememberRules(added),
        ..
    } = event
    {
        let _ = apply_session_rule_change(rules, live, events, SessionRuleChange::Add(added)).await;
        return Ok(false);
    }
    let mut wake = false;
    if let ChildEvent::Finished {
        delegating_session_id,
        result: Ok(child),
        ..
    } = &event
        && *delegating_session_id == live.session().id()
        && live.update(|parent| parent.import_child_result(child))
    {
        let _ = send_snapshot(live, events).await;
        wake = child.delegation().is_some_and(|metadata| {
            matches!(
                metadata.outcome().cloned(),
                Some(
                    crate::agent::types::RunOutcome::Completed { .. }
                        | crate::agent::types::RunOutcome::Failed { .. }
                )
            )
        });
    }

    let (root_session_id, session_id, event) = match event {
        ChildEvent::Event {
            delegating_session_id,
            child_session_id,
            event,
        } => (delegating_session_id, child_session_id, event),
        ChildEvent::Finished {
            delegating_session_id,
            child_session_id,
            result,
        } => (
            delegating_session_id,
            child_session_id,
            match result {
                Ok(session) => AgentEvent::SessionSnapshot(session),
                Err(error) => AgentEvent::Error(error),
            },
        ),
    };
    let _ = events
        .send(AgentEvent::SessionEvent {
            root_session_id,
            session_id,
            event: Box::new(event),
        })
        .await;
    Ok(wake)
}

pub(super) async fn events_send_child_snapshot(
    events: &mpsc::Sender<AgentEvent>,
    root: uuid::Uuid,
    child: Session,
) -> bool {
    events
        .send(AgentEvent::SessionEvent {
            root_session_id: root,
            session_id: child.id(),
            event: Box::new(AgentEvent::SessionSnapshot(child)),
        })
        .await
        .is_ok()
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
