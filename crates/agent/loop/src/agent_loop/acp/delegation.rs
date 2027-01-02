//! Only the authenticated MCP channel admits calls. An ACP activity has no path here.
use super::super::root_subagents::{drain_children, forward_and_wake, launch_context};
use super::super::tool_call_assembly::ToolCallAssembly;
use super::super::{ChildEnd, LoopConfig, LoopEnv, LoopRole, Work};
use crate::subagents::ChildEvent;
use miso_core::acp::{AcpClient, Delegation, DelegationCall};
use miso_core::protocol::AgentError;
use miso_core::tool::ToolStatus;
use miso_core::types::{ItemId, LiveChange};
use miso_session::LiveSession;
use miso_tools::{Scheduler, SchedulerEvent, ToolRegistry};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::oneshot;
use uuid::Uuid;

type Response = oneshot::Sender<Result<String, String>>;

/// What `Main::receive` found.
pub(in crate::agent_loop) enum Incoming {
    Withdrawn(ItemId),
    Tool(Option<SchedulerEvent>),
    Child(Box<ChildEvent>),
    /// None when the CLI's offer of delegation changed.
    Call(Option<DelegationCall>),
}

impl Incoming {
    /// Whether taking it in writes to the Session, which needs its history.
    pub(in crate::agent_loop) fn writes(&self) -> bool {
        matches!(self, Self::Child(event) if event.writes_to_delegator())
    }
}

pub(in crate::agent_loop) struct Main {
    server: Option<Delegation>,
    pub(in crate::agent_loop) role: LoopRole,
    pub(super) env: LoopEnv,
    registry: Arc<ToolRegistry>,
    mode: miso_core::prompt::PromptMode,
    work: Work,
    assembly: ToolCallAssembly,
    replies: HashMap<ItemId, Response>,
}

impl Main {
    pub(super) fn new<P>(
        config: &mut LoopConfig<P, Result<Box<dyn AcpClient>, String>>,
    ) -> Result<Self, AgentError> {
        let server = config
            .provider
            .as_mut()
            .ok()
            .and_then(|client| client.take_delegation());
        let mode = config
            .prompt_modes
            .get(&config.mode_id)
            .cloned()
            .ok_or_else(|| AgentError::Config(format!("unsupported mode '{}'", config.mode_id)))?;
        let scheduler = Scheduler::with_shared_admission_and_limits(
            config.wiring.admission.take().ok_or_else(|| {
                AgentError::Config("Missing shared execution capacity for Main".into())
            })?,
            &config.limits,
        );
        let work = Work::new(scheduler, config.live.session());
        let registry = config.registry.clone();
        let env = LoopEnv {
            catalog: config.wiring.catalog.take(),
            instruction_set: Arc::new(std::mem::take(&mut config.instructions)),
            tool_limits: config.limits.clone(),
            skills: config.skills.clone(),
            rules: Arc::new(std::mem::replace(
                &mut config.wiring.rules,
                miso_core::shell_permissions::LoopRules::None,
            )),
        };
        super::super::activate_session_rules(&env.rules, config.live.session());
        let assembly = calls(&registry, &env);
        let mut role = LoopRole::Root(config.wiring.subagents.take());
        let settings = config.live.session().settings().clone();
        super::super::resume::continue_subagents(&mut role, &mut config.live, |id| {
            config
                .prompt_modes
                .get(id)
                .map(|logged| launch_context(&settings, logged, &env, &registry))
        });
        config
            .live
            .change(|draft| draft.emit(LiveChange::Mode(mode.id().into())));
        let mut main = Self {
            server,
            role,
            env,
            registry,
            mode,
            work,
            assembly,
            replies: HashMap::new(),
        };
        // A Client can message an idle Subagent before the CLI makes its first call.
        main.refresh(&config.live);
        Ok(main)
    }

    pub(super) fn available(&self) -> bool {
        self.server.as_ref().is_some_and(|s| *s.available.borrow())
    }

    pub(super) async fn shutdown(mut self, live: &mut LiveSession) -> Result<(), AgentError> {
        let work = self.finish(live).await;
        let drain = drain_children(
            self.role.root_subagents_mut(),
            live,
            &self.env.rules,
            ChildEnd::Close,
        )
        .await;
        if let LoopRole::Root(Some(children)) = self.role {
            children.shutdown().await?;
        }
        work.and(drain)
    }

    pub(super) fn reject_waiting_calls(&mut self) {
        // Bound this pass to the calls queued at the prompt boundary. New arrivals
        // are rejected by the idle loop or at the next prompt boundary.
        if let Some(server) = self.server.as_mut() {
            for _ in 0..server.calls.len() {
                let Ok(call) = server.calls.try_recv() else {
                    break;
                };
                let _ = call.reply.send(Err("No active Main prompt".into()));
            }
        }
    }

    pub(super) async fn finish(&mut self, live: &mut LiveSession) -> Result<(), AgentError> {
        self.reject_waiting_calls();
        if !self.work.is_idle() {
            self.work.drain(live).await?;
        }
        self.replies.clear();
        self.assembly = calls(&self.registry, &self.env);
        Ok(())
    }

    /// Whether nothing of Main's own is under way.
    pub(super) fn is_idle(&self) -> bool {
        self.work.is_idle()
            && self.replies.is_empty()
            && self
                .role
                .root_subagents()
                .is_none_or(|children| !children.is_sending())
    }

    /// Handle one event. Leave execution to the winning outer select arm
    /// because admitting a side effect can wait on a durable checkpoint.
    pub(super) async fn next(
        &mut self,
        live: &mut LiveSession,
        prompting: bool,
    ) -> Option<SchedulerEvent> {
        let incoming = self.receive().await;
        self.apply(live, incoming, prompting)
    }

    /// The next event, not yet taken in. Safe to cancel.
    pub(in crate::agent_loop) async fn receive(&mut self) -> Incoming {
        tokio::select! {
            biased;
            id = withdrawn(&mut self.replies) => Incoming::Withdrawn(id),
            event = self.work.next_event(), if !self.work.is_idle() => Incoming::Tool(event),
            event = self.role.next_child_event() => Incoming::Child(Box::new(event)),
            request = next_call(&mut self.server) => Incoming::Call(request),
        }
    }

    pub(in crate::agent_loop) fn apply(
        &mut self,
        live: &mut LiveSession,
        incoming: Incoming,
        prompting: bool,
    ) -> Option<SchedulerEvent> {
        match incoming {
            Incoming::Withdrawn(id) => {
                self.replies.remove(&id);
                self.work.withdraw(id);
            }
            Incoming::Tool(event) => return event,
            Incoming::Child(event) => {
                forward_and_wake(&mut self.role, *event, live, &self.env.rules);
            }
            Incoming::Call(None) => super::show_delegation(live, self.available()),
            Incoming::Call(Some(call)) if prompting => self.admit(live, call),
            Incoming::Call(Some(call)) => {
                let _ = call.reply.send(Err("No active Main prompt".into()));
            }
        }
        None
    }

    pub(super) async fn execute(
        &mut self,
        live: &mut LiveSession,
        event: SchedulerEvent,
    ) -> Result<(), AgentError> {
        let finished = match &event {
            SchedulerEvent::Finished { item_id, .. } => Some(*item_id),
            _ => None,
        };
        self.work.reduce(live, Some(event)).await?;
        if let Some(id) = finished {
            self.resolve(live, id);
        }
        Ok(())
    }

    pub(super) async fn stop(&mut self, live: &mut LiveSession) -> Result<(), AgentError> {
        if let Some(children) = self.role.root_subagents_mut()
            && children.signal() == super::super::ChildSignal::Cancel
        {
            drain_children(Some(children), live, &self.env.rules, ChildEnd::Stop).await?;
        }
        Ok(())
    }

    fn admit(&mut self, live: &mut LiveSession, call: DelegationCall) {
        if call.reply.is_closed() {
            return;
        }
        // MCP IDs belong to one transport and may be reused on a later request.
        // Generate a fresh pair even after a CLI restart or a repeated wire id.
        let item = Uuid::new_v4().to_string();
        let correlation = format!("mcp-{}-{}", call.id, Uuid::new_v4());
        let mut draft = live.draft();
        let assembled = self
            .assembly
            .start(&mut draft, item.clone(), correlation, "subagent".into())
            .and_then(|()| {
                self.assembly
                    .complete(&mut draft, &item, call.arguments.to_string())
            });
        if let Err(message) = assembled {
            let _ = call.reply.send(Err(message));
            return;
        }
        let Some(id) = self.assembly.item_id(&item) else {
            let _ = call.reply.send(Err("Delegation call has no item".into()));
            return;
        };
        live.commit_or_report(draft);
        self.replies.insert(id, call.reply);
        self.refresh(live);
        for invocation in self.assembly.take_admissible() {
            self.work.admit(invocation);
        }
        // Input or schema failures can settle immediately without an invocation.
        self.resolve(live, id);
    }

    pub(super) fn refresh(&mut self, live: &LiveSession) {
        if let Some(children) = self.role.root_subagents_mut() {
            let context = launch_context(
                live.session().settings(),
                &self.mode,
                &self.env,
                &self.registry,
            );
            children.refresh(context, self.assembly.tool_call_ids());
        }
    }

    fn resolve(&mut self, live: &LiveSession, id: ItemId) {
        let Some(result) = live
            .session()
            .provider_tool_item(id)
            .and_then(|tool| tool.result())
        else {
            return;
        };
        let Some(reply) = self.replies.remove(&id) else {
            return;
        };
        let text = result.model_content();
        let _ = reply.send(if result.status() == ToolStatus::Completed {
            Ok(text)
        } else {
            Err(text)
        });
    }
}

fn calls(registry: &Arc<ToolRegistry>, env: &LoopEnv) -> ToolCallAssembly {
    ToolCallAssembly::new(
        registry.clone(),
        vec!["subagent".into()],
        env.tool_limits.clone(),
        0,
    )
}

async fn next_call(server: &mut Option<Delegation>) -> Option<DelegationCall> {
    match server {
        Some(source) => tokio::select! {
            event = source.available.changed() => {
                if event.is_err() { *server = None; }
                None
            }
            call = source.calls.recv() => {
                if call.is_none() { *server = None; }
                call
            }
        },
        None => std::future::pending().await,
    }
}

async fn withdrawn(replies: &mut HashMap<ItemId, Response>) -> ItemId {
    let mut waiting = futures::stream::FuturesUnordered::new();
    for (&id, reply) in replies {
        waiting.push(async move {
            reply.closed().await;
            id
        });
    }
    use futures::StreamExt;
    match waiting.next().await {
        Some(id) => id,
        None => std::future::pending().await,
    }
}
