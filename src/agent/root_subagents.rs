use crate::agent::loop_task::{persist_required, root_scoped_command, send_error, send_snapshot};
use crate::agent::protocol::{AgentError, AgentEvent, Command};
use crate::agent::session_runtime::SessionRuntime;
use crate::agent::subagents::{ChildEvent, LaunchContext, SubagentCoordinator};
use crate::agent::tools::subagent::{SharedSpawnBinding, SpawnBinding};
use crate::agent::types::{ItemId, Session};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use tokio::sync::mpsc;

pub(super) type CoordinatorFactory = Box<
    dyn Fn(uuid::Uuid) -> (SubagentCoordinator, mpsc::UnboundedReceiver<ChildEvent>) + Send + Sync,
>;

pub(super) struct RootSubagents {
    pub(super) owner: SubagentCoordinator,
    pub(super) events: mpsc::UnboundedReceiver<ChildEvent>,
    factory: CoordinatorFactory,
    pub(super) binding: SharedSpawnBinding,
    pub(super) provider: String,
    pub(super) cancel_pending: bool,
    pub(super) wake_pending: bool,
    #[cfg(test)]
    pub(super) refresh_calls: Arc<std::sync::atomic::AtomicUsize>,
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
            cancel_pending: false,
            wake_pending: false,
            #[cfg(test)]
            refresh_calls: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }
    }
    pub(super) async fn refresh(
        &mut self,
        session: &Session,
        context: LaunchContext,
        tool_call_ids: HashMap<ItemId, String>,
    ) -> Result<(), AgentError> {
        #[cfg(test)]
        self.refresh_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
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
        self.cancel_pending = false;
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

pub(super) fn signal_child_cancellation(
    subagents: &mut Option<RootSubagents>,
) -> Result<(), AgentError> {
    if let Some(children) = subagents {
        children.cancel_pending = true;
        children.wake_pending = false;
        children.owner.request_cancel_all()?;
    }
    Ok(())
}

pub(super) async fn drain_children(
    subagents: &mut Option<RootSubagents>,
    session: &mut Session,
    runtime: &mut SessionRuntime,
    events: &mpsc::Sender<AgentEvent>,
) -> Result<(), AgentError> {
    if let Some(children) = subagents {
        children.drain().await?;
        children.wake_pending = false;
        while let Ok(event) = children.events.try_recv() {
            forward_child_event(event, events, session, runtime).await?;
        }
    }
    Ok(())
}

pub(super) async fn route_command(
    subagents: &mut Option<RootSubagents>,
    root: uuid::Uuid,
    command: Command,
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
            let result = if let Some(children) = subagents.as_ref() {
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
                let _ = events
                    .send(AgentEvent::SessionEvent {
                        root_session_id: root,
                        session_id,
                        event: Box::new(AgentEvent::Error(error)),
                    })
                    .await;
            }
            return None;
        }
        command => command,
    };
    if matches!(command, Command::Cancel | Command::Shutdown)
        && let Some(children) = subagents
    {
        children.cancel_pending = true;
        children.wake_pending = false;
        if let Err(error) = children.owner.request_cancel_all() {
            let _ = send_error(events, error).await;
        }
    }
    Some(command)
}

pub(super) async fn forward_child_event(
    event: ChildEvent,
    events: &mpsc::Sender<AgentEvent>,
    parent: &mut Session,
    runtime: &mut SessionRuntime,
) -> Result<bool, AgentError> {
    let mut wake = false;
    if let ChildEvent::Finished {
        delegating_session_id,
        result: Ok(child),
        ..
    } = &event
        && *delegating_session_id == parent.id()
        && parent.import_child_result(child)
    {
        persist_required(runtime, parent, events).await?;
        let _ = send_snapshot(events, parent).await;
        wake = child.delegation().is_some_and(|metadata| {
            matches!(
                metadata.outcome,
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
