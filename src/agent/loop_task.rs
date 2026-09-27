use crate::agent::definitions::AgentCatalog;
use crate::agent::file_reference::parse_file_references_with_catalog;
use crate::agent::materialization::{MaterializationCoordinator, MaterializationOutcome};
use crate::agent::projection::prompt_projection_with_limits;
use crate::agent::protocol::{
    AgentError, AgentEvent, ApprovalBatch, ApprovalCall, ApprovalDecision, Command, SubmissionId,
};
use crate::agent::question::{QuestionClient, QuestionMessage, QuestionService};
use crate::agent::session_runtime::SessionRuntime;
#[cfg(test)]
use crate::agent::shell::ShellResult;
use crate::agent::shell::resolved_shell;
use crate::agent::subagents::{ChildEvent, CoordinatorConfig, LaunchContext, SubagentCoordinator};
use crate::agent::tools::subagent::{SharedSpawnBinding, SpawnBinding, delegation_tools};
use crate::agent::types::{
    CallSettings, ItemId, Session, ToolItemStatus, Turn, UserMessage, UserTurnStatus,
};
use crate::config::ToolLimits;
use crate::instructions::InstructionSet;
use crate::prompt::PromptModeRegistry;
use crate::provider::factory::ProviderPool;
use crate::provider::trait_def::Provider;
use crate::provider::types::ProviderEvent;
use crate::tool::{Scheduler, SchedulerEvent, ToolInvocation, ToolRegistry};
use futures::StreamExt;
use std::collections::{HashMap, HashSet};
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, RwLock};
use tokio::sync::mpsc;

const TOOL_CALL_LIMIT_ERROR: &str = "provider protocol error: provider tool call limit exceeded";

/// The agent loop: a long-lived async task that owns one session.
///
/// Spawned once when the session starts. It owns the session as a stack local
/// and runs until the command channel closes.
///
/// Uses `tokio::select!` to process commands and stream events concurrently,
/// so cancellation can be handled mid-stream.
#[allow(clippy::too_many_arguments)]
pub async fn agent_task_with_modes<P: Provider>(
    command_rx: mpsc::UnboundedReceiver<Command>,
    event_tx: mpsc::Sender<AgentEvent>,
    provider: P,
    initial_settings: CallSettings,
    initial_session: Session,
    session_runtime: SessionRuntime,
    prompt_modes: PromptModeRegistry,
    initial_mode_id: String,
    instruction_set: InstructionSet,
    workspace_root: PathBuf,
    tool_limits: ToolLimits,
) -> Result<(), AgentError> {
    agent_task_with_modes_and_shell(
        command_rx,
        event_tx,
        provider,
        initial_settings,
        initial_session,
        session_runtime,
        prompt_modes,
        initial_mode_id,
        instruction_set,
        workspace_root,
        resolved_shell(),
        tool_limits,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn agent_task_with_modes_and_shell<P: Provider>(
    command_rx: mpsc::UnboundedReceiver<Command>,
    event_tx: mpsc::Sender<AgentEvent>,
    provider: P,
    initial_settings: CallSettings,
    initial_session: Session,
    session_runtime: SessionRuntime,
    prompt_modes: PromptModeRegistry,
    initial_mode_id: String,
    instruction_set: InstructionSet,
    workspace_root: PathBuf,
    shell: PathBuf,
    tool_limits: ToolLimits,
) -> Result<(), AgentError> {
    agent_task_with_skills(
        command_rx,
        event_tx,
        provider,
        initial_settings,
        initial_session,
        session_runtime,
        prompt_modes,
        initial_mode_id,
        instruction_set,
        workspace_root,
        shell,
        tool_limits,
        Arc::default(),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn agent_task_with_skills<P: Provider>(
    command_rx: mpsc::UnboundedReceiver<Command>,
    event_tx: mpsc::Sender<AgentEvent>,
    provider: P,
    initial_settings: CallSettings,
    initial_session: Session,
    session_runtime: SessionRuntime,
    prompt_modes: PromptModeRegistry,
    initial_mode_id: String,
    instruction_set: InstructionSet,
    workspace_root: PathBuf,
    shell: PathBuf,
    tool_limits: ToolLimits,
    skills: Arc<crate::skills::SkillCatalog>,
) -> Result<(), AgentError> {
    let (registry, question_requests) = runtime_tools(workspace_root, shell, &tool_limits, skills)?;
    agent_task_with_modes_and_question_tools(
        command_rx,
        event_tx,
        provider,
        initial_settings,
        initial_session,
        session_runtime,
        prompt_modes,
        initial_mode_id,
        instruction_set,
        Arc::new(registry),
        tool_limits,
        Some(question_requests),
    )
    .await
}

pub(crate) fn runtime_tools(
    workspace_root: PathBuf,
    shell: PathBuf,
    tool_limits: &ToolLimits,
    skills: Arc<crate::skills::SkillCatalog>,
) -> Result<(ToolRegistry, mpsc::Receiver<QuestionMessage>), AgentError> {
    let mut registry = ToolRegistry::default();
    registry
        .register_all(
            crate::tool::file_tools_with_read_roots(
                &workspace_root,
                tool_limits,
                &skills
                    .read_roots()
                    .map(std::path::Path::to_path_buf)
                    .collect::<Vec<_>>(),
            )
            .map_err(|e| AgentError::Config(format!("{e:?}")))?,
        )
        .map_err(|e| AgentError::Config(e.to_string()))?;
    registry
        .register(Arc::new(
            crate::agent::tools::shell::ShellTool::with_limits(
                workspace_root.clone(),
                shell.clone(),
                tool_limits,
            ),
        ))
        .map_err(|e| AgentError::Config(e.to_string()))?;
    registry
        .register(Arc::new(crate::tool::SkillTool::new(skills, tool_limits)))
        .map_err(|e| AgentError::Config(e.to_string()))?;
    registry
        .register(Arc::new(crate::agent::tools::todo::TodoTool::default()))
        .map_err(|e| AgentError::Config(e.to_string()))?;
    let (question_client, question_requests) = QuestionClient::channel();
    registry
        .register(Arc::new(crate::agent::tools::question::QuestionTool::new(
            question_client,
        )))
        .map_err(|error| AgentError::Config(error.to_string()))?;
    Ok((registry, question_requests))
}

#[allow(clippy::too_many_arguments)]
pub async fn agent_task_with_modes_and_tools<P: Provider>(
    command_rx: mpsc::UnboundedReceiver<Command>,
    event_tx: mpsc::Sender<AgentEvent>,
    provider: P,
    initial_settings: CallSettings,
    initial_session: Session,
    session_runtime: SessionRuntime,
    prompt_modes: PromptModeRegistry,
    initial_mode_id: String,
    instruction_set: InstructionSet,
    registry: Arc<ToolRegistry>,
    tool_limits: ToolLimits,
) -> Result<(), AgentError> {
    run_agent_loop(
        command_rx,
        event_tx,
        provider,
        initial_settings,
        initial_session,
        session_runtime,
        prompt_modes,
        initial_mode_id,
        instruction_set,
        registry,
        tool_limits,
        None,
        None,
        None,
        None,
    )
    .await
    .map(|_| ())
}

#[allow(clippy::too_many_arguments)]
pub async fn agent_task_with_modes_and_tools_and_catalog<P: Provider>(
    catalog: Arc<AgentCatalog>,
    command_rx: mpsc::UnboundedReceiver<Command>,
    event_tx: mpsc::Sender<AgentEvent>,
    provider: P,
    initial_settings: CallSettings,
    initial_session: Session,
    session_runtime: SessionRuntime,
    prompt_modes: PromptModeRegistry,
    initial_mode_id: String,
    instruction_set: InstructionSet,
    registry: Arc<ToolRegistry>,
    tool_limits: ToolLimits,
) -> Result<(), AgentError> {
    run_agent_loop(
        command_rx,
        event_tx,
        provider,
        initial_settings,
        initial_session,
        session_runtime,
        prompt_modes,
        initial_mode_id,
        instruction_set,
        registry,
        tool_limits,
        None,
        Some(catalog),
        None,
        None,
    )
    .await
    .map(|_| ())
}

#[allow(clippy::too_many_arguments)]
pub async fn agent_task_with_modes_and_question_tools<P: Provider>(
    command_rx: mpsc::UnboundedReceiver<Command>,
    event_tx: mpsc::Sender<AgentEvent>,
    provider: P,
    initial_settings: CallSettings,
    initial_session: Session,
    session_runtime: SessionRuntime,
    prompt_modes: PromptModeRegistry,
    initial_mode_id: String,
    instruction_set: InstructionSet,
    registry: Arc<ToolRegistry>,
    tool_limits: ToolLimits,
    question_requests: Option<mpsc::Receiver<QuestionMessage>>,
) -> Result<(), AgentError> {
    run_agent_loop(
        command_rx,
        event_tx,
        provider,
        initial_settings,
        initial_session,
        session_runtime,
        prompt_modes,
        initial_mode_id,
        instruction_set,
        registry,
        tool_limits,
        None,
        None,
        None,
        question_requests,
    )
    .await
    .map(|_| ())
}

/// Production root runtime; legacy entry points retain their unscoped event contract.
#[allow(clippy::too_many_arguments)]
pub async fn agent_task_with_subagents<P: Provider>(
    command_rx: mpsc::UnboundedReceiver<Command>,
    event_tx: mpsc::Sender<AgentEvent>,
    provider: P,
    provider_identity: String,
    providers: ProviderPool,
    initial_settings: CallSettings,
    initial_session: Session,
    session_runtime: SessionRuntime,
    prompt_modes: PromptModeRegistry,
    initial_mode_id: String,
    instruction_set: InstructionSet,
    registry: Arc<ToolRegistry>,
    tool_limits: ToolLimits,
    catalog: Arc<AgentCatalog>,
    max_children: usize,
) -> Result<(), AgentError> {
    agent_task_with_subagents_and_questions(
        command_rx,
        event_tx,
        provider,
        provider_identity,
        providers,
        initial_settings,
        initial_session,
        session_runtime,
        prompt_modes,
        initial_mode_id,
        instruction_set,
        registry,
        tool_limits,
        catalog,
        max_children,
        None,
    )
    .await
}

/// Production root runtime; legacy entry points retain their unscoped event contract.
#[allow(clippy::too_many_arguments)]
pub async fn agent_task_with_subagents_and_questions<P: Provider>(
    command_rx: mpsc::UnboundedReceiver<Command>,
    event_tx: mpsc::Sender<AgentEvent>,
    provider: P,
    provider_identity: String,
    providers: ProviderPool,
    initial_settings: CallSettings,
    initial_session: Session,
    session_runtime: SessionRuntime,
    prompt_modes: PromptModeRegistry,
    initial_mode_id: String,
    instruction_set: InstructionSet,
    registry: Arc<ToolRegistry>,
    tool_limits: ToolLimits,
    catalog: Arc<AgentCatalog>,
    max_children: usize,
    question_requests: Option<mpsc::Receiver<QuestionMessage>>,
) -> Result<(), AgentError> {
    let capacity = NonZeroUsize::new(tool_limits.concurrent_tools)
        .ok_or_else(|| AgentError::Config("tool concurrency must be positive".into()))?;
    let admission = crate::tool::SharedAdmission::new(capacity);
    let store = session_runtime.store().clone();
    let child_catalog = catalog.clone();
    let child_limits = tool_limits.clone();
    let child_admission = admission.clone();
    let factory = Box::new(move |delegating_session_id| {
        SubagentCoordinator::new(
            CoordinatorConfig {
                delegating_session_id,
                store: store.clone(),
                catalog: child_catalog.clone(),
                limits: child_limits.clone(),
                admission: child_admission.clone(),
                max_concurrent: max_children,
            },
            providers.clone(),
        )
    });
    let subagents = RootSubagents::new(initial_session.id(), provider_identity, factory);
    let mut registry = (*registry).clone();
    registry
        .register_all(delegation_tools(&catalog, subagents.binding.clone()))
        .map_err(|error| AgentError::Config(error.to_string()))?;
    let (root_tx, root_rx) = mpsc::channel(64);
    root_tx
        .send(AgentEvent::SessionSnapshot(initial_session.clone()))
        .await
        .map_err(|_| AgentError::Other("root event channel closed".into()))?;
    let run = run_agent_loop(
        command_rx,
        root_tx,
        provider,
        initial_settings,
        initial_session,
        session_runtime,
        prompt_modes,
        initial_mode_id,
        instruction_set,
        Arc::new(registry),
        tool_limits,
        Some(admission),
        Some(catalog),
        Some(subagents),
        question_requests,
    );
    let (result, ()) = tokio::join!(run, forward_root_events(root_rx, event_tx));
    result.map(|_| ())
}

async fn forward_root_events(
    mut input: mpsc::Receiver<AgentEvent>,
    output: mpsc::Sender<AgentEvent>,
) {
    let mut root = None;
    loop {
        let event = tokio::select! {
            _ = output.closed() => break,
            event = input.recv() => match event { Some(event) => event, None => break },
        };
        let event = match event {
            AgentEvent::SessionEvent { .. } => event,
            AgentEvent::SessionSnapshot(ref session) if root != Some(session.id()) => {
                root = Some(session.id());
                // A raw root snapshot is the UI's explicit activation boundary.
                event
            }
            event => match root {
                Some(id) => AgentEvent::SessionEvent {
                    root_session_id: id,
                    session_id: id,
                    event: Box::new(event),
                },
                None => event,
            },
        };
        if output.send(event).await.is_err() {
            break;
        }
    }
}

type CoordinatorFactory = Box<
    dyn Fn(uuid::Uuid) -> (SubagentCoordinator, mpsc::UnboundedReceiver<ChildEvent>) + Send + Sync,
>;

struct RootSubagents {
    owner: SubagentCoordinator,
    events: mpsc::UnboundedReceiver<ChildEvent>,
    factory: CoordinatorFactory,
    binding: SharedSpawnBinding,
    provider: String,
    cancel_pending: bool,
    wake_pending: bool,
    #[cfg(test)]
    refresh_calls: Arc<std::sync::atomic::AtomicUsize>,
}
impl RootSubagents {
    fn new(id: uuid::Uuid, provider: String, factory: CoordinatorFactory) -> Self {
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
    async fn refresh(
        &mut self,
        session: &Session,
        context: LaunchContext,
        calls: Option<&ToolCallAssembly>,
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
            tool_call_ids: calls
                .map(|calls| {
                    calls
                        .call_ids
                        .iter()
                        .map(|(call, item)| (*item, call.clone()))
                        .collect()
                })
                .unwrap_or_default(),
        });
        Ok(())
    }
    async fn drain(&mut self) -> Result<(), AgentError> {
        *self
            .binding
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = None;
        self.owner.cancel_all().await?;
        self.cancel_pending = false;
        Ok(())
    }
    async fn shutdown(self) -> Result<(), AgentError> {
        *self
            .binding
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = None;
        self.owner.shutdown().await
    }
}

fn signal_child_cancellation(subagents: &mut Option<RootSubagents>) -> Result<(), AgentError> {
    if let Some(children) = subagents {
        children.cancel_pending = true;
        children.wake_pending = false;
        children.owner.request_cancel_all()?;
    }
    Ok(())
}

async fn drain_children(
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

async fn route_command(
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
    if matches!(command, Command::SwitchSession(id) if id == root) {
        return None;
    }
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

async fn forward_child_event(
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

async fn events_send_child_snapshot(
    events: &mpsc::Sender<AgentEvent>,
    root: uuid::Uuid,
    child: Session,
) -> Result<(), mpsc::error::SendError<AgentEvent>> {
    events
        .send(AgentEvent::SessionEvent {
            root_session_id: root,
            session_id: child.id(),
            event: Box::new(AgentEvent::SessionSnapshot(child)),
        })
        .await
}

/// Run one fresh delegated assignment, returning only after its terminal outcome is durable.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn child_task<P: Provider>(
    command_rx: mpsc::UnboundedReceiver<Command>,
    event_tx: mpsc::Sender<AgentEvent>,
    provider: P,
    session: Session,
    runtime: SessionRuntime,
    settings: crate::agent::definitions::ChildSettings,
    limits: ToolLimits,
    admission: crate::tool::SharedAdmission,
) -> Result<Session, AgentError> {
    if session
        .delegation()
        .is_none_or(|metadata| metadata.outcome.is_some())
        || !session.turns().is_empty()
    {
        return Err(AgentError::Config(
            "child execution requires a fresh delegated Session".into(),
        ));
    }
    let mode_id = settings.mode.id().to_string();
    run_agent_loop(
        command_rx,
        event_tx,
        provider,
        settings.call_settings,
        session,
        runtime,
        PromptModeRegistry::with_configured(vec![settings.mode]),
        mode_id,
        settings.instructions,
        Arc::new(settings.tools),
        limits,
        Some(admission),
        None,
        None,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn run_agent_loop<P: Provider>(
    mut command_rx: mpsc::UnboundedReceiver<Command>,
    event_tx: mpsc::Sender<AgentEvent>,
    provider: P,
    initial_settings: CallSettings,
    initial_session: Session,
    mut session_runtime: SessionRuntime,
    prompt_modes: PromptModeRegistry,
    initial_mode_id: String,
    instruction_set: InstructionSet,
    registry: Arc<ToolRegistry>,
    tool_limits: ToolLimits,
    shared_admission: Option<crate::tool::SharedAdmission>,
    agent_catalog: Option<Arc<AgentCatalog>>,
    mut subagents: Option<RootSubagents>,
    question_requests: Option<mpsc::Receiver<QuestionMessage>>,
) -> Result<Session, AgentError> {
    let catalog = agent_catalog.as_deref();
    let mut owned_session = initial_session;
    let session = &mut owned_session;
    let mut owned_questions = QuestionService::new(question_requests);
    let questions = &mut owned_questions;
    let finished = async {
    if prompt_modes.get(&initial_mode_id).is_none() {
        return Err(AgentError::Config(format!(
            "unsupported mode '{initial_mode_id}'"
        )));
    }
    let mut tool_calls = None;
    let max_concurrency = NonZeroUsize::new(tool_limits.concurrent_tools).ok_or_else(|| {
        AgentError::Config("tools.limits.concurrent_tools must be greater than zero".to_string())
    })?;
    let mut scheduler = shared_admission.map_or_else(
        || Scheduler::with_limits(max_concurrency, &tool_limits),
        |admission| Scheduler::with_shared_admission_and_limits(admission, &tool_limits),
    );
    let mut materialization = None;
    let mut calls_this_turn = 0;
    let mut interrupt_after_tools_settle = false;
    let mut runtime_settings = initial_settings;
    let mut active_mode_id = initial_mode_id;
    session.replace_settings(runtime_settings.clone());
    let mut allow_startup_call = has_user_turn_provider_start(session);
    let mut active_stream: Option<Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>> =
        None;

    let mut provider_failure = None;
    let result: Result<(), AgentError> = async {
    if (!session.turns().is_empty() || !session.pending_restorations().is_empty())
        && !send_snapshot(&event_tx, session).await
    {
        shutdown_active_work(
            session,
            &mut session_runtime,
            &event_tx,
            &mut scheduler,
            &mut materialization,
            &mut allow_startup_call,
        )
        .await?;
        return Ok(());
    }
    if !send_restored_user_turns(&event_tx, session).await {
        return Ok(());
    }
    if !prepare_activated_session(
        catalog,
        session,
        &mut session_runtime,
        &event_tx,
        &mut scheduler,
        &mut materialization,
        &registry,
        &tool_limits,
        &mut allow_startup_call,
    )
    .await?
    {
        shutdown_active_work(
            session,
            &mut session_runtime,
            &event_tx,
            &mut scheduler,
            &mut materialization,
            &mut allow_startup_call,
        )
        .await?;
        return Ok(());
    }

    let mut displayed_batch = None;
    // (session id, model, mode id, tool-call count) — the only inputs that actually
    // change `LaunchContext` or the child binding's tool_call_ids during the loop.
    // Rebuilding and refreshing on every stream/child event, rather than only when
    // one of these changes, cloned the tool registry, prompt mode and instruction
    // set on every token for no reason.
    let mut last_launch_generation: Option<(uuid::Uuid, String, String, usize)> = None;
    loop {
        if subagents.as_ref().is_some_and(|children| children.cancel_pending) {
            drain_children(&mut subagents, session, &mut session_runtime, &event_tx).await?;
        }
        if subagents.as_ref().is_some_and(|children| children.wake_pending) {
            allow_startup_call = true;
        }
        if let Some(children) = subagents.as_mut() {
            let call_ids_len = tool_calls
                .as_ref()
                .map_or(0, |calls: &ToolCallAssembly| calls.call_ids.len());
            let generation = (
                session.id(),
                runtime_settings.model.clone(),
                active_mode_id.clone(),
                call_ids_len,
            );
            if last_launch_generation.as_ref() != Some(&generation) {
                let mode = prompt_modes.get(&active_mode_id).expect("validated prompt mode").clone();
                let context = LaunchContext {
                    provider: children.provider.clone(), settings: runtime_settings.clone(),
                    tools: Arc::new(registry.for_child(mode.id(), None)), mode,
                    instructions: instruction_set.clone(),
                };
                children.refresh(session, context, tool_calls.as_ref()).await?;
                last_launch_generation = Some(generation);
            }
        }
        if session.delegation().is_some() && active_stream.is_none() && scheduler.is_idle()
            && !session.has_active_assistant_turn() && !allow_startup_call {
            break;
        }
        questions.reconcile(session);
        while questions.has_events() {
            let Ok(permit) = event_tx.try_reserve() else {
                break;
            };
            questions.deliver(permit);
        }
        let batch = tool_calls
            .as_ref()
            .and_then(|calls: &ToolCallAssembly| calls.approval_batch(session));
        if batch != displayed_batch {
            if !send_approval_batch(&event_tx, batch.clone()).await {
                shutdown_active_work(
                    session,
                    &mut session_runtime,
                    &event_tx,
                    &mut scheduler,
                    &mut materialization,
                    &mut allow_startup_call,
                )
                .await?;
                return Ok(());
            }
            displayed_batch = batch;
        }
        if allow_startup_call
            && !questions.has_events()
            && displayed_batch.is_none()
            && active_stream.is_none()
            && !session.is_in_flight()
            && can_start_provider_call(session)
        {
            match wait_for_stream_start(
                &mut subagents,
                catalog,
                &provider,
                session,
                &mut session_runtime,
                &mut command_rx,
                &event_tx,
                &mut runtime_settings,
                &prompt_modes,
                &mut active_mode_id,
                &instruction_set,
                &mut allow_startup_call,
                &mut scheduler,
                &mut materialization,
                &registry,
                &tool_limits,
                questions,
            )
            .await?
            {
                StartupAction::Started {
                    stream,
                    tool_names,
                    continuation_start,
                } => {
                    if !continuation_start {
                        calls_this_turn = 0;
                    }
                    tool_calls = Some(ToolCallAssembly::new(
                        registry.clone(),
                        tool_names,
                        tool_limits.clone(),
                        calls_this_turn,
                    ));
                    active_stream = Some(stream);
                }
                StartupAction::Aborted => {}
                StartupAction::Shutdown => {
                    shutdown_active_work(
                        session,
                        &mut session_runtime,
                        &event_tx,
                        &mut scheduler,
                        &mut materialization,
                        &mut allow_startup_call,
                    )
                    .await?;
                    return Ok(());
                }
            }
            continue;
        }

        if active_stream.is_none() {
            if !scheduler.is_idle() {
                tokio::select! {
                    biased;
                    _ = event_tx.closed() => {
                        shutdown_active_work(
                            session,
                            &mut session_runtime,
                            &event_tx,
                            &mut scheduler,
                            &mut materialization,
                            &mut allow_startup_call,
                        ).await?;
                        return Ok(());
                    }
                    cmd = command_rx.recv() => {
                        let Some(cmd) = cmd else {
                            shutdown_active_work(
                                session,
                                &mut session_runtime,
                                &event_tx,
                                &mut scheduler,
                                &mut materialization,
                                &mut allow_startup_call,
                            ).await?;
                            return Ok(());
                        };
                        if let Command::QuestionResponse(response) = cmd {
                            questions.respond(response);
                            continue;
                        }
                        match process_idle_command(
                            &mut subagents,
                            catalog,
                            session,
                            &mut session_runtime,
                            cmd,
                            &event_tx,
                            &mut runtime_settings,
                            &prompt_modes,
                            &mut active_mode_id,
                            &mut allow_startup_call,
                            &mut scheduler,
                            &mut materialization,
                            &registry,
                            &tool_limits,
                            &mut tool_calls,
                        ).await? {
                            IdleAction::Continue => {}
                            IdleAction::Shutdown => {
                                shutdown_active_work(
                                    session,
                                    &mut session_runtime,
                                    &event_tx,
                                    &mut scheduler,
                                    &mut materialization,
                                    &mut allow_startup_call,
                                ).await?;
                                break;
                            },
                        }
                        if scheduler.is_idle() {
                            interrupt_after_tools_settle = false;
                        }
                    }
            child_event = async { subagents.as_mut().expect("child coordinator").events.recv().await }, if subagents.is_some() => {
                if let Some(event) = child_event {
                    let wake = forward_child_event(event, &event_tx, session, &mut session_runtime).await?;
                    subagents.as_mut().expect("child coordinator").wake_pending |= wake;
                }
                continue;
            }

                    message = questions.receive() => {
                        if let Some(message) = message { questions.register(session, message); }
                        else { questions.requests = None; }
                    }
                    permit = event_tx.reserve(), if questions.has_events() => {
                        if let Ok(permit) = permit { questions.deliver(permit); }
                    }
                    scheduler_event = scheduler.next_event() => {
                        if !handle_scheduler_event(
                            session,
                            &mut session_runtime,
                            &event_tx,
                            &mut scheduler,
                            &mut materialization,
                            &mut allow_startup_call,
                            scheduler_event,
                            true,
                        ).await? {
                            cancel_and_drain_scheduler(
                                session,
                                &mut session_runtime,
                                &event_tx,
                                &mut scheduler,
                                &mut materialization,
                                &mut allow_startup_call,
                            ).await?;
                            shutdown_without_stream(
                                session,
                                &mut session_runtime,
                                &event_tx,
                            ).await?;
                            return Ok(());
                        }
                        if interrupt_after_tools_settle && scheduler.is_idle() {
                            session.interrupt_assistant_turn();
                            allow_startup_call = session.has_ready_user_turn();
                            interrupt_after_tools_settle = false;
                            persist_required(&mut session_runtime, session, &event_tx).await?;
                            if !send_snapshot(&event_tx, session).await {
                                return Ok(());
                            }
                        }
                    }
                }
                continue;
            }
            let cmd = tokio::select! {
                biased;
                _ = event_tx.closed() => {
                    shutdown_active_work(
                        session,
                        &mut session_runtime,
                        &event_tx,
                        &mut scheduler,
                        &mut materialization,
                        &mut allow_startup_call,
                    ).await?;
                    return Ok(());
                }
            child_event = async { subagents.as_mut().expect("child coordinator").events.recv().await }, if subagents.is_some() => {
                if let Some(event) = child_event {
                    let wake = forward_child_event(event, &event_tx, session, &mut session_runtime).await?;
                    subagents.as_mut().expect("child coordinator").wake_pending |= wake;
                }
                continue;
            }
                message = questions.receive() => {
                    if let Some(message) = message { questions.register(session, message); }
                    else { questions.requests = None; }
                    continue;
                }
                permit = event_tx.reserve(), if questions.has_events() => {
                    if let Ok(permit) = permit { questions.deliver(permit); }
                    continue;
                }
                cmd = command_rx.recv() => cmd,
            };
            let cmd = match cmd {
                Some(cmd) => cmd,
                None => {
                    shutdown_active_work(
                        session,
                        &mut session_runtime,
                        &event_tx,
                        &mut scheduler,
                        &mut materialization,
                        &mut allow_startup_call,
                    )
                    .await?;
                    return Ok(());
                }
            };
            if let Command::QuestionResponse(response) = cmd {
                questions.respond(response);
                continue;
            }
            match process_idle_command(
                &mut subagents,
                catalog,
                session,
                &mut session_runtime,
                cmd,
                &event_tx,
                &mut runtime_settings,
                &prompt_modes,
                &mut active_mode_id,
                &mut allow_startup_call,
                &mut scheduler,
                &mut materialization,
                &registry,
                &tool_limits,
                &mut tool_calls,
            )
            .await?
            {
                IdleAction::Continue => {}
                IdleAction::Shutdown => {
                    shutdown_active_work(
                        session,
                        &mut session_runtime,
                        &event_tx,
                        &mut scheduler,
                        &mut materialization,
                        &mut allow_startup_call,
                    )
                    .await?;
                    break;
                }
            }
            if scheduler.is_idle() {
                interrupt_after_tools_settle = false;
            }
            continue;
        }

        let stream = active_stream.as_mut().expect("active stream must exist");
        tokio::select! {
            biased;
            _ = event_tx.closed() => {
                shutdown_active_work(
                    session,
                    &mut session_runtime,
                    &event_tx,
                    &mut scheduler,
                    &mut materialization,
                    &mut allow_startup_call,
                ).await?;
                return Ok(());
            }
            cmd = command_rx.recv() => {
                if let Some(Command::QuestionResponse(response)) = cmd {
                    questions.respond(response);
                    continue;
                }
                if cmd.as_ref().is_some_and(|command| matches!(command, Command::Cancel)
                    || matches!(command, Command::SessionCommand { session_id, command } if *session_id == session.id() && matches!(**command, Command::Cancel))) {
                    active_stream = None;
                }
                match process_stream_command(
                    &mut subagents,
                    catalog,
                    session,
                    &mut session_runtime,
                    cmd,
                    &event_tx,
                    &mut runtime_settings,
                    &prompt_modes,
                    &mut active_mode_id,
                    &mut allow_startup_call,
                    &mut scheduler,
                    &mut materialization,
                    &registry,
                    &tool_limits,
                ).await? {
                    StreamCommandAction::Continue => {}
                    StreamCommandAction::DropStream => {
                        interrupt_after_tools_settle = false;
                        tool_calls = None;
                        active_stream = None;
                    }
                    StreamCommandAction::Shutdown { emit_snapshot } => {
                        shutdown_active_work(
                            session,
                            &mut session_runtime,
                            &event_tx,
                            &mut scheduler,
                            &mut materialization,
                            &mut allow_startup_call,
                        ).await?;
                        if emit_snapshot {
                            let _ = send_snapshot(&event_tx, session).await;
                        }
                        return Ok(());
                    },
                }
            }
            maybe_event = stream.next() => {
                if session.delegation().is_some() {
                    match &maybe_event {
                        Some(ProviderEvent::Error(error)) => { provider_failure.get_or_insert_with(|| error.to_string()); },
                        None => { provider_failure.get_or_insert_with(|| "provider stream ended without a terminal event".into()); },
                        _ => {},
                    }
                }
                let action = handle_stream_event(session, &mut session_runtime, maybe_event, &event_tx, &mut allow_startup_call, tool_calls.as_mut().expect("active stream has tool assembly"), &mut scheduler, &mut materialization, &mut interrupt_after_tools_settle).await?;
                if session.delegation().is_some()
                    && tool_calls.as_ref().is_some_and(ToolCallAssembly::overflowed)
                    && provider_failure.is_none()
                {
                    provider_failure = Some(TOOL_CALL_LIMIT_ERROR.into());
                }
                match action {
                    StreamEventAction::Continue => {}
                    StreamEventAction::DropStream => {
                        calls_this_turn = tool_calls
                            .as_ref()
                            .map_or(calls_this_turn, ToolCallAssembly::calls_seen);
                        active_stream = None;
                    }
                    StreamEventAction::Shutdown => {
                        shutdown_active_work(
                            session,
                            &mut session_runtime,
                            &event_tx,
                            &mut scheduler,
                            &mut materialization,
                            &mut allow_startup_call,
                        ).await?;
                        break;
                    },
                }
            }
            child_event = async { subagents.as_mut().expect("child coordinator").events.recv().await }, if subagents.is_some() => {
                if let Some(event) = child_event {
                    let wake = forward_child_event(event, &event_tx, session, &mut session_runtime).await?;
                    subagents.as_mut().expect("child coordinator").wake_pending |= wake;
                }
                continue;
            }

            message = questions.receive() => {
                if let Some(message) = message { questions.register(session, message); }
                else { questions.requests = None; }
            }
            permit = event_tx.reserve(), if questions.has_events() => {
                if let Ok(permit) = permit { questions.deliver(permit); }
            }
            scheduler_event = scheduler.next_event(), if !scheduler.is_idle() => {
                if !handle_scheduler_event(
                    session,
                    &mut session_runtime,
                    &event_tx,
                    &mut scheduler,
                    &mut materialization,
                    &mut allow_startup_call,
                    scheduler_event,
                    true,
                ).await? {
                    shutdown_active_work(
                        session,
                        &mut session_runtime,
                        &event_tx,
                        &mut scheduler,
                        &mut materialization,
                        &mut allow_startup_call,
                    ).await?;
                    return Ok(());
                }
                if interrupt_after_tools_settle && scheduler.is_idle() {
                    session.interrupt_assistant_turn();
                    allow_startup_call = session.has_ready_user_turn();
                    interrupt_after_tools_settle = false;
                    persist_required(&mut session_runtime, session, &event_tx).await?;
                    if !send_snapshot(&event_tx, session).await {
                        return Ok(());
                    }
                }
            }
        }
    }

    Ok(())
    }.await;

    // Both cleanup steps must run even if one fails, and neither may replace `result`:
    // the loop's own outcome is what the caller (and delegated-settlement below) needs.
    let drain_result =
        drain_children(&mut subagents, session, &mut session_runtime, &event_tx).await;
    let shutdown_result = match subagents.take() {
        Some(children) => children.shutdown().await,
        None => Ok(()),
    };
    let cleanup = drain_result.and(shutdown_result);

    if session.delegation().is_some() {
        // Even error exits must allow already-committing tools to finish before settlement.
        let drained = cancel_and_drain_scheduler(
            session,
            &mut session_runtime,
            &event_tx,
            &mut scheduler,
            &mut materialization,
            &mut allow_startup_call,
        )
        .await;
        let completed = session
            .turns()
            .iter()
            .rev()
            .find_map(|turn| match turn {
                Turn::Assistant(turn) => {
                    Some(turn.status() == crate::agent::types::TurnStatus::Finalized)
                }
                _ => None,
            })
            .unwrap_or(false);
        let response = child_response(session, completed);
        let failure = result.as_ref().err().or(drained.as_ref().err());
        let outcome = if let Some(error) = failure {
            crate::agent::types::RunOutcome::Failed {
                error: error.to_string(),
                incomplete_response: response,
            }
        } else if let Some(error) = provider_failure {
            crate::agent::types::RunOutcome::Failed {
                error,
                incomplete_response: response,
            }
        } else if completed {
            crate::agent::types::RunOutcome::Completed { response }
        } else {
            crate::agent::types::RunOutcome::Cancelled {
                incomplete_response: response,
            }
        };
        session.interrupt_assistant_turn();
        if let Some(metadata) = session.delegation_mut() {
            metadata.outcome = Some(outcome);
        }
        persist_required(&mut session_runtime, session, &event_tx).await?;
        let _ = send_snapshot(&event_tx, session).await;
        return Ok(());
    }
    result.and(cleanup)
    }.await;
    questions.finish(session, &finished, &event_tx).await;
    finished.map(|_| owned_session)
}

/// The durable parent input for a delegated result is "the outcome and final
/// answer" (design.md), not a transcript of the child's narration. `completed`
/// selects between the settled outcome's final answer and a raw in-progress
/// snapshot (used only to observe partial streamed text before settlement).
fn child_response(session: &Session, completed: bool) -> String {
    let Some(last) = session.turns().iter().rev().find_map(|turn| match turn {
        Turn::Assistant(turn) => Some(turn),
        _ => None,
    }) else {
        return String::new();
    };
    if !completed {
        return last.response_text();
    }
    final_child_answer(last)
}

/// The text after a turn's last tool call is the model's final answer; earlier
/// narration between tool calls is not durable parent input. Falls back to the
/// whole turn's response text when nothing follows the last tool call.
fn final_child_answer(turn: &crate::agent::types::AssistantTurn) -> String {
    let after_last_tool = turn
        .items()
        .iter()
        .rposition(|item| matches!(item, crate::agent::types::Item::Tool(_)))
        .map(|index| {
            turn.items()[index + 1..]
                .iter()
                .filter_map(|item| match item {
                    crate::agent::types::Item::Response(response) => Some(response.text.as_str()),
                    _ => None,
                })
                .collect::<String>()
        });
    match after_last_tool {
        Some(text) if !text.trim().is_empty() => text,
        _ => turn.response_text(),
    }
}

fn root_scoped_command(root: uuid::Uuid, owner: uuid::Uuid, command: Command) -> Option<Command> {
    (root == owner
        && matches!(
            command,
            Command::Cancel | Command::ToolApproval { .. } | Command::ExecuteApprovedTools
        ))
    .then_some(command)
}

fn child_command_allowed(session: &Session, command: &Command) -> bool {
    session.delegation().is_none()
        || matches!(
            command,
            Command::Cancel
                | Command::Shutdown
                | Command::ToolApproval { .. }
                | Command::ExecuteApprovedTools
                | Command::ToolResponse { .. }
        )
}

enum StartupAction {
    Started {
        stream: Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>,
        tool_names: Vec<String>,
        continuation_start: bool,
    },
    Aborted,
    Shutdown,
}

// Recovered Pending input has never been submitted, so it can still accumulate
// input while preparation runs. Ready snapshots from earlier submissions stay closed.
#[allow(clippy::too_many_arguments)]
async fn prepare_activated_session(
    catalog: Option<&AgentCatalog>,
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    event_tx: &mpsc::Sender<AgentEvent>,
    scheduler: &mut Scheduler,
    materialization: &mut Option<MaterializationCoordinator>,
    registry: &ToolRegistry,
    tool_limits: &ToolLimits,
    allow_startup_call: &mut bool,
) -> Result<bool, AgentError> {
    if session.delegation().is_none() && !session.turns().is_empty() {
        for record in session_runtime
            .store()
            .children(session.id())
            .map_err(|error| AgentError::Other(error.to_string()))?
        {
            if events_send_child_snapshot(event_tx, session.id(), record.session)
                .await
                .is_err()
            {
                return Ok(false);
            }
        }
    }
    *allow_startup_call = has_user_turn_provider_start(session);
    let Some(turn_id) = session.pending_user_turn_id() else {
        return Ok(true);
    };
    session.open_accumulation_turn_id = Some(turn_id);
    let needs_preparation = session.turns().iter().any(|turn| match turn {
        Turn::User(user) if user.id == turn_id => user.items.iter().any(|item| {
            item.skill_request.is_some()
                || !parse_file_references_with_catalog(&item.text, catalog).is_empty()
        }),
        _ => false,
    });
    let rejection = prepare_user_turn(
        catalog,
        session,
        session_runtime,
        event_tx,
        scheduler,
        materialization,
        registry,
        tool_limits,
        allow_startup_call,
        turn_id,
        needs_preparation,
    )
    .await?;
    if !send_snapshot(event_tx, session).await {
        return Ok(false);
    }
    if let Some(event) = rejection {
        return Ok(event_tx.send(event).await.is_ok());
    }
    Ok(true)
}

fn append_pending_user_turn(
    catalog: Option<&AgentCatalog>,
    session: &mut Session,
    message: UserMessage,
) -> Result<crate::agent::types::TurnId, AgentError> {
    let turn_id = if let Some(turn_id) = session.open_accumulation_turn_id() {
        let invalidates_ready = (message.skill_request.is_some() || !parse_file_references_with_catalog(&message.content, catalog).is_empty())
            && session.turns().iter().any(|turn| {
                matches!(turn, Turn::User(user) if user.id == turn_id && user.status() == UserTurnStatus::Ready)
            });
        session
            .append_to_user_turn(turn_id, message)
            .map_err(map_user_turn_update_error)?;
        if invalidates_ready {
            session
                .start_user_turn_materialization(turn_id)
                .map_err(map_user_turn_update_error)?;
        }
        turn_id
    } else {
        session.create_pending_user_turn(message)
    };
    Ok(turn_id)
}

#[allow(clippy::too_many_arguments)]
async fn enqueue_user_message(
    catalog: Option<&AgentCatalog>,
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    event_tx: &mpsc::Sender<AgentEvent>,
    scheduler: &mut Scheduler,
    materialization: &mut Option<MaterializationCoordinator>,
    registry: &ToolRegistry,
    tool_limits: &ToolLimits,
    allow_startup_call: &mut bool,
    submission_id: SubmissionId,
    message: UserMessage,
) -> Result<bool, AgentError> {
    if !crate::input_limits::input_fits(&message.content) {
        return Ok(event_tx
            .send(AgentEvent::SubmissionFailed {
                submission_id,
                error: AgentError::Other(crate::input_limits::INPUT_LIMIT_ERROR.into()),
            })
            .await
            .is_ok());
    }
    let previous = session.clone();
    let turn_id = append_pending_user_turn(catalog, session, message)?;
    if let Err(error) = session_runtime.persist(session) {
        *session = previous;
        let error = AgentError::Other(format!("session persistence failed: {error}"));
        let _ = event_tx
            .send(AgentEvent::SubmissionFailed {
                submission_id,
                error: error.clone(),
            })
            .await;
        return Err(error);
    }
    if event_tx
        .send(AgentEvent::SubmissionAccepted { submission_id })
        .await
        .is_err()
    {
        return Ok(false);
    }

    let needs_preparation = session
        .turns()
        .iter()
        .find_map(|turn| match turn {
            Turn::User(user) if user.id == turn_id => Some(user.items.last().is_some_and(|item| {
                item.skill_request.is_some()
                    || !parse_file_references_with_catalog(&item.text, catalog).is_empty()
            })),
            Turn::User(_) | Turn::Assistant(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => {
                None
            }
        })
        .ok_or_else(|| AgentError::Other("enqueued user turn is missing".to_string()))?;
    let rejection = prepare_user_turn(
        catalog,
        session,
        session_runtime,
        event_tx,
        scheduler,
        materialization,
        registry,
        tool_limits,
        allow_startup_call,
        turn_id,
        needs_preparation,
    )
    .await?;
    if !send_snapshot(event_tx, session).await {
        return Ok(false);
    }
    if let Some(event) = rejection
        && event_tx.send(event).await.is_err()
    {
        return Ok(false);
    }
    Ok(true)
}

#[allow(clippy::too_many_arguments)]
async fn prepare_user_turn(
    catalog: Option<&AgentCatalog>,
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    event_tx: &mpsc::Sender<AgentEvent>,
    scheduler: &mut Scheduler,
    materialization: &mut Option<MaterializationCoordinator>,
    registry: &ToolRegistry,
    tool_limits: &ToolLimits,
    allow_startup_call: &mut bool,
    turn_id: crate::agent::types::TurnId,
    needs_preparation: bool,
) -> Result<Option<AgentEvent>, AgentError> {
    let status = session
        .turns()
        .iter()
        .find_map(|turn| match turn {
            Turn::User(user) if user.id == turn_id => Some(user.status),
            Turn::User(_) | Turn::Assistant(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => {
                None
            }
        })
        .ok_or_else(|| AgentError::Other("preparing user turn is missing".to_string()))?;
    if !needs_preparation {
        if status == UserTurnStatus::Pending {
            session
                .mark_user_turn_ready(turn_id)
                .map_err(map_user_turn_update_error)?;
        }
        persist_required(session_runtime, session, event_tx).await?;
        *allow_startup_call = has_user_turn_provider_start(session);
        return Ok(None);
    }
    if materialization
        .as_ref()
        .is_none_or(|coordinator| coordinator.turn_id() != turn_id)
    {
        *materialization = Some(MaterializationCoordinator::new(turn_id));
    }
    let turn = session
        .turns()
        .iter()
        .find_map(|turn| match turn {
            Turn::User(user) if user.id == turn_id => Some(user),
            Turn::User(_) | Turn::Assistant(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => {
                None
            }
        })
        .ok_or_else(|| AgentError::Other("materializing user turn is missing".to_string()))?;
    let update = materialization
        .as_mut()
        .expect("materialization coordinator was initialized")
        .prepare_with_catalog(turn, registry, tool_limits, catalog);
    for invocation in update.invocations {
        scheduler.admit_user_materialization(invocation);
    }
    let rejection = match update.outcome {
        Some(MaterializationOutcome::Ready(snapshots)) if snapshots.is_empty() => {
            if matches!(
                status,
                UserTurnStatus::Pending | UserTurnStatus::Materializing
            ) {
                session
                    .mark_user_turn_ready(turn_id)
                    .map_err(map_user_turn_update_error)?;
            }
            None
        }
        Some(MaterializationOutcome::Ready(snapshots)) => {
            if matches!(status, UserTurnStatus::Pending | UserTurnStatus::Ready) {
                session
                    .start_user_turn_materialization(turn_id)
                    .map_err(map_user_turn_update_error)?;
            }
            apply_materialization_outcome(
                session,
                materialization,
                turn_id,
                MaterializationOutcome::Ready(snapshots),
            )?
        }
        Some(MaterializationOutcome::Rejected(failures)) => {
            if matches!(status, UserTurnStatus::Pending | UserTurnStatus::Ready) {
                session
                    .start_user_turn_materialization(turn_id)
                    .map_err(map_user_turn_update_error)?;
            }
            apply_materialization_outcome(
                session,
                materialization,
                turn_id,
                MaterializationOutcome::Rejected(failures),
            )?
        }
        Some(MaterializationOutcome::Cancelled) | None => {
            if matches!(status, UserTurnStatus::Pending | UserTurnStatus::Ready) {
                session
                    .start_user_turn_materialization(turn_id)
                    .map_err(map_user_turn_update_error)?;
            }
            None
        }
    };
    persist_required(session_runtime, session, event_tx).await?;
    *allow_startup_call = has_user_turn_provider_start(session);
    Ok(rejection)
}

fn revert_submitting_user_turns(session: &mut Session) -> Result<(), AgentError> {
    session
        .revert_submitting_user_turns_to_ready(&session.submitting_user_turn_ids())
        .map_err(map_user_turn_update_error)
}

#[allow(clippy::too_many_arguments)]
async fn wait_for_stream_start<P: Provider>(
    subagents: &mut Option<RootSubagents>,
    catalog: Option<&AgentCatalog>,
    provider: &P,
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    command_rx: &mut mpsc::UnboundedReceiver<Command>,
    event_tx: &mpsc::Sender<AgentEvent>,
    runtime_settings: &mut CallSettings,
    prompt_modes: &PromptModeRegistry,
    active_mode_id: &mut String,
    instruction_set: &InstructionSet,
    allow_startup_call: &mut bool,
    scheduler: &mut Scheduler,
    materialization: &mut Option<MaterializationCoordinator>,
    registry: &ToolRegistry,
    tool_limits: &ToolLimits,
    questions: &mut QuestionService,
) -> Result<StartupAction, AgentError> {
    let continuation_start = session.has_assistant_continuation_ready();

    if !continuation_start && !session.has_submitting_user_turn() {
        session.select_ready_user_turns();
        persist_required(session_runtime, session, event_tx).await?;
        if !send_snapshot(event_tx, session).await {
            return Ok(StartupAction::Shutdown);
        }
    }
    // A continuation reopens the earlier turn awaiting a tool response and streams
    // the model's reaction into it. Selecting a pending child result here would let
    // it jump ahead of that reaction in every later prompt, so leave it Pending and
    // keep `wake_pending` set: `can_start_provider_call` still starts a fresh call
    // for it once the continuation's turn finalizes.
    if !continuation_start {
        session.select_child_results(session.has_submitting_user_turn());
        if let Some(children) = subagents {
            children.wake_pending = false;
        }
    }
    persist_required(session_runtime, session, event_tx).await?;
    if !send_snapshot(event_tx, session).await {
        return Ok(StartupAction::Shutdown);
    }
    let startup_mode = prompt_modes
        .get(active_mode_id)
        .ok_or_else(|| AgentError::Config(format!("unsupported mode '{active_mode_id}'")))?;
    let startup_prompt = prompt_projection_with_limits(
        startup_mode,
        instruction_set,
        session,
        registry,
        tool_limits,
    );
    let startup_settings = runtime_settings.clone();
    let mut startup = Box::pin(provider.stream(session.id(), &startup_prompt, &startup_settings));

    loop {
        tokio::select! {
            biased;
            _ = event_tx.closed() => return Ok(StartupAction::Shutdown),
            permit = event_tx.reserve(), if questions.has_events() => {
                if let Ok(permit) = permit { questions.deliver(permit); }
            }
            cmd = command_rx.recv() => {
                let cmd = match cmd {
                    Some(command) => match route_command(subagents, session.id(), command, event_tx).await {
                        Some(command) => Some(command), None => continue,
                    },
                    None => None,
                };
                if cmd.as_ref().is_some_and(|cmd| !child_command_allowed(session, cmd)) {
                    continue;
                }
                match cmd {
                    Some(Command::SessionCommand { .. }) => continue,
                    Some(Command::QuestionResponse(response)) => { questions.respond(response); }
                    Some(Command::Enqueue { submission_id, message }) => {
                        if !enqueue_user_message(
                            catalog,
                            session,
                            session_runtime,
                            event_tx,
                            scheduler,
                            materialization,
                            registry,
                            tool_limits,
                            allow_startup_call,
                            submission_id,
                            message,
                        ).await? {
                            return Ok(StartupAction::Shutdown);
                        }
                    }
                    Some(Command::AcknowledgeRestoration { session_id, turn_ids }) => {
                        acknowledge_restorations(session, session_runtime, event_tx, session_id, &turn_ids).await;
                    }
                    Some(
                        Command::ToolResponse { .. }
                        | Command::ToolApproval { .. }
                        | Command::ExecuteApprovedTools,
                    ) => {
                        if !send_error(
                            event_tx,
                            AgentError::Other(
                                "tool responses require a paused assistant turn".to_string(),
                            ),
                        )
                        .await
                        {
                            return Ok(StartupAction::Shutdown);
                        }
                    }
                    Some(Command::Cancel) => {
                        session.revert_child_results();
                        drop(startup);
                        restore_cancelled_materialization(session, session_runtime, event_tx, materialization).await?;
                        cancel_and_drain_scheduler(
                            session,
                            session_runtime,
                            event_tx,
                            scheduler,
                            materialization,
                            allow_startup_call,
                        )
                        .await?;
                        if continuation_start {
                            session.interrupt_assistant_turn();
                            *allow_startup_call = session.has_ready_user_turn();
                        } else {
                            if session.has_submitting_user_turn() {
                                revert_submitting_user_turns(session)?;
                            }
                            *allow_startup_call = false;
                        }
                        persist_boundary(session_runtime, session, event_tx).await;
                        if !send_snapshot(event_tx, session).await {
                            return Ok(StartupAction::Shutdown);
                        }
                        return Ok(StartupAction::Aborted);
                    }
                    Some(Command::Shutdown) => return Ok(StartupAction::Shutdown),
                    Some(Command::NewSession) => {
                        session.revert_child_results();
                        drop(startup);
                        signal_child_cancellation(subagents)?;
                        cancel_and_drain_scheduler(
                            session,
                            session_runtime,
                            event_tx,
                            scheduler,
                            materialization,
                            allow_startup_call,
                        )
                        .await?;
                        if continuation_start {
                            session.interrupt_assistant_turn();
                        } else {
                            recover_startup_gap_user_turn(session)?;
                        }
                        if !session.turns().is_empty() {
                            persist_required(session_runtime, session, event_tx).await?;
                        }
                        drain_children(subagents, session, session_runtime, event_tx).await?;
            *session = session_runtime.begin_new_session(runtime_settings.clone());
                        *allow_startup_call = false;
                        if !send_snapshot(event_tx, session).await {
                            return Ok(StartupAction::Shutdown);
                        }
                        return Ok(StartupAction::Aborted);
                    }
                    Some(Command::SetModel(model)) => {
                        runtime_settings.model = model.clone();
                        session.set_model(model);
                        if !send_snapshot(event_tx, session).await {
                            return Ok(StartupAction::Shutdown);
                        }
                    }
                    Some(Command::SetMode(mode_id)) => {
                        match set_active_mode(prompt_modes, active_mode_id, mode_id) {
                            Ok(mode_id) => {
                                if !send_mode_changed(event_tx, mode_id).await {
                                    return Ok(StartupAction::Shutdown);
                                }
                                if !send_snapshot(event_tx, session).await {
                                    return Ok(StartupAction::Shutdown);
                                }
                            }
                            Err(err) => {
                                if !send_error(event_tx, err).await {
                                    return Ok(StartupAction::Shutdown);
                                }
                            }
                        }
                    }
                    Some(Command::SwitchSession(session_id)) => {
                        let mut prepared_runtime = session_runtime.clone();
                        let prepared_recovery = match prepared_runtime.prepare_switch(session_id) {
                            Ok(prepared_recovery) => prepared_recovery,
                            Err(err) => {
                                if !send_snapshot(event_tx, session).await {
                                    return Ok(StartupAction::Shutdown);
                                }
                                if !send_error(event_tx, AgentError::Other(err.to_string())).await {
                                    return Ok(StartupAction::Shutdown);
                                }
                                continue;
                            }
                        };
                        session.revert_child_results();
                        drop(startup);
                        signal_child_cancellation(subagents)?;
                        cancel_and_drain_scheduler(
                            session,
                            session_runtime,
                            event_tx,
                            scheduler,
                            materialization,
                            allow_startup_call,
                        )
                        .await?;
                        if continuation_start {
                            session.interrupt_assistant_turn();
                        } else {
                            recover_startup_gap_user_turn(session)?;
                        }
                        if !session.turns().is_empty() {
                            persist_required(session_runtime, session, event_tx).await?;
                        }
                        drain_children(subagents, session, session_runtime, event_tx).await?;
            let mut next_session = prepared_runtime
                            .activate_switch(prepared_recovery)
                            .map_err(|err| AgentError::Other(err.to_string()))?;
                        next_session.replace_settings(runtime_settings.clone());
                        *session_runtime = prepared_runtime;
                        *session = next_session;
                        *allow_startup_call = has_user_turn_provider_start(session);
                        if !send_snapshot(event_tx, session).await {
                            return Ok(StartupAction::Shutdown);
                        }
                        if !send_restored_user_turns(event_tx, session).await
                            || !prepare_activated_session(
                                catalog,
                                session, session_runtime, event_tx, scheduler, materialization,
                                registry, tool_limits, allow_startup_call,
                            ).await?
                        {
                            return Ok(StartupAction::Shutdown);
                        }
                        return Ok(StartupAction::Aborted);
                    }
                    None => return Ok(StartupAction::Shutdown),
                }
            }
            child_event = async { subagents.as_mut().expect("child coordinator").events.recv().await }, if subagents.is_some() => {
                if let Some(event) = child_event {
                    let wake = forward_child_event(event, event_tx, session, session_runtime).await?;
                    subagents.as_mut().expect("child coordinator").wake_pending |= wake;
                }
            }
            stream = &mut startup => {
                if continuation_start {
                    let _ = session.resume_assistant_continuation();
                }
                return Ok(StartupAction::Started {
                    stream,
                    tool_names: startup_prompt.tool_names(),
                    continuation_start,
                });
            }
            scheduler_event = scheduler.next_event(), if !scheduler.is_idle() => {
                if !handle_scheduler_event(
                    session, session_runtime, event_tx, scheduler, materialization,
                    allow_startup_call, scheduler_event, true,
                ).await? {
                    return Ok(StartupAction::Shutdown);
                }
            }
        }
    }
}

enum IdleAction {
    Continue,
    Shutdown,
}

#[allow(clippy::too_many_arguments)]
async fn process_idle_command(
    subagents: &mut Option<RootSubagents>,
    catalog: Option<&AgentCatalog>,
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    cmd: Command,
    event_tx: &mpsc::Sender<AgentEvent>,
    runtime_settings: &mut CallSettings,
    prompt_modes: &PromptModeRegistry,
    active_mode_id: &mut String,
    allow_startup_call: &mut bool,
    scheduler: &mut Scheduler,
    materialization: &mut Option<MaterializationCoordinator>,
    registry: &ToolRegistry,
    tool_limits: &ToolLimits,
    tool_calls: &mut Option<ToolCallAssembly>,
) -> Result<IdleAction, AgentError> {
    let Some(cmd) = route_command(subagents, session.id(), cmd, event_tx).await else {
        return Ok(IdleAction::Continue);
    };
    if !child_command_allowed(session, &cmd) {
        return Ok(IdleAction::Continue);
    }
    match cmd {
        Command::SessionCommand { .. } => Ok(IdleAction::Continue),
        // The main loop routes these to the question service before dispatch.
        Command::QuestionResponse(_) => Ok(IdleAction::Continue),
        Command::AcknowledgeRestoration {
            session_id,
            turn_ids,
        } => {
            acknowledge_restorations(session, session_runtime, event_tx, session_id, &turn_ids)
                .await;
            Ok(IdleAction::Continue)
        }
        Command::Enqueue {
            submission_id,
            message,
        } => {
            if !enqueue_user_message(
                catalog,
                session,
                session_runtime,
                event_tx,
                scheduler,
                materialization,
                registry,
                tool_limits,
                allow_startup_call,
                submission_id,
                message,
            )
            .await?
            {
                return Ok(IdleAction::Shutdown);
            }
            Ok(IdleAction::Continue)
        }
        Command::ToolResponse {
            tool_item_id,
            response,
        } => {
            if let Err(err) = session.complete_tool_item(tool_item_id, response) {
                if !send_error(event_tx, map_tool_item_update_error(err)).await {
                    return Ok(IdleAction::Shutdown);
                }
                return Ok(IdleAction::Continue);
            }

            if session.has_ready_user_turn() && !session.has_open_tool_item() {
                session.interrupt_assistant_turn();
                *allow_startup_call = true;
            } else if session.has_assistant_continuation_ready() {
                *allow_startup_call = true;
            }

            persist_boundary(session_runtime, session, event_tx).await;
            if !send_snapshot(event_tx, session).await {
                return Ok(IdleAction::Shutdown);
            }
            Ok(IdleAction::Continue)
        }
        Command::ToolApproval {
            tool_item_id,
            approved,
        } => {
            let mut prepared_session = session.clone();
            let mut prepared_runtime = session_runtime.clone();
            let result = if approved {
                prepared_session.approve_provider_tool(tool_item_id)
            } else {
                prepared_session.settle_provider_tool(
                    tool_item_id,
                    crate::tool::ToolResult::from_execution(
                        Err(crate::tool::ToolError::denied("denied by user")),
                        false,
                    ),
                )
            };
            if let Err(err) = result {
                if !send_error(event_tx, map_tool_item_update_error(err)).await {
                    return Ok(IdleAction::Shutdown);
                }
                return Ok(IdleAction::Continue);
            }
            if persist_required(&mut prepared_runtime, &prepared_session, event_tx)
                .await
                .is_err()
            {
                return Ok(IdleAction::Continue);
            }
            *session = prepared_session;
            *session_runtime = prepared_runtime;
            if !send_snapshot(event_tx, session).await {
                return Ok(IdleAction::Shutdown);
            }
            if !send_approval_batch(
                event_tx,
                tool_calls
                    .as_ref()
                    .and_then(|calls| calls.approval_batch(session)),
            )
            .await
            {
                return Ok(IdleAction::Shutdown);
            }
            Ok(IdleAction::Continue)
        }
        Command::ExecuteApprovedTools => {
            let Some(tool_calls) = tool_calls.as_mut() else {
                if !send_error(event_tx, AgentError::Other("no approval batch".to_string())).await {
                    return Ok(IdleAction::Shutdown);
                }
                return Ok(IdleAction::Continue);
            };
            match tool_calls.execute_approved(session, scheduler) {
                Ok(()) => {
                    if !send_approval_batch(event_tx, None).await {
                        return Ok(IdleAction::Shutdown);
                    }
                    for invocation in tool_calls.take_admissible() {
                        scheduler.admit(invocation);
                    }
                    persist_boundary(session_runtime, session, event_tx).await;
                    if session.has_ready_user_turn() && !session.has_open_tool_item() {
                        session.interrupt_assistant_turn();
                        *allow_startup_call = true;
                    } else if session.has_assistant_continuation_ready() {
                        *allow_startup_call = true;
                    }
                    if !send_snapshot(event_tx, session).await {
                        return Ok(IdleAction::Shutdown);
                    }
                }
                Err(error) => {
                    if !send_error(event_tx, AgentError::Other(error)).await {
                        return Ok(IdleAction::Shutdown);
                    }
                }
            }
            Ok(IdleAction::Continue)
        }
        Command::Cancel => {
            session.revert_child_results();
            let had_materialization = restore_cancelled_materialization(
                session,
                session_runtime,
                event_tx,
                materialization,
            )
            .await?;
            if session.has_active_assistant_turn() || had_materialization {
                cancel_and_drain_scheduler(
                    session,
                    session_runtime,
                    event_tx,
                    scheduler,
                    materialization,
                    allow_startup_call,
                )
                .await?;
                session.interrupt_assistant_turn();
                *allow_startup_call = session.has_ready_user_turn();
                persist_boundary(session_runtime, session, event_tx).await;
                if !send_snapshot(event_tx, session).await {
                    return Ok(IdleAction::Shutdown);
                }
                if !send_approval_batch(event_tx, None).await {
                    return Ok(IdleAction::Shutdown);
                }
            }
            Ok(IdleAction::Continue)
        }
        Command::Shutdown => Ok(IdleAction::Shutdown),
        Command::NewSession => {
            session.revert_child_results();
            signal_child_cancellation(subagents)?;
            cancel_and_drain_scheduler(
                session,
                session_runtime,
                event_tx,
                scheduler,
                materialization,
                allow_startup_call,
            )
            .await?;
            session.interrupt_assistant_turn();
            if !session.turns().is_empty() {
                persist_required(session_runtime, session, event_tx).await?;
            }
            drain_children(subagents, session, session_runtime, event_tx).await?;
            *session = session_runtime.begin_new_session(runtime_settings.clone());
            *allow_startup_call = false;
            if !send_approval_batch(event_tx, None).await {
                return Ok(IdleAction::Shutdown);
            }
            if !send_snapshot(event_tx, session).await {
                return Ok(IdleAction::Shutdown);
            }
            Ok(IdleAction::Continue)
        }
        Command::SetModel(model) => {
            runtime_settings.model = model.clone();
            session.set_model(model);
            if !send_snapshot(event_tx, session).await {
                return Ok(IdleAction::Shutdown);
            }
            Ok(IdleAction::Continue)
        }
        Command::SetMode(mode_id) => {
            match set_active_mode(prompt_modes, active_mode_id, mode_id) {
                Ok(mode_id) => {
                    if !send_mode_changed(event_tx, mode_id).await {
                        return Ok(IdleAction::Shutdown);
                    }
                    if !send_snapshot(event_tx, session).await {
                        return Ok(IdleAction::Shutdown);
                    }
                }
                Err(err) => {
                    if !send_error(event_tx, err).await {
                        return Ok(IdleAction::Shutdown);
                    }
                }
            }
            Ok(IdleAction::Continue)
        }
        Command::SwitchSession(session_id) => {
            let mut prepared_runtime = session_runtime.clone();
            let prepared_recovery = match prepared_runtime.prepare_switch(session_id) {
                Ok(prepared_recovery) => prepared_recovery,
                Err(err) => {
                    if !send_snapshot(event_tx, session).await {
                        return Ok(IdleAction::Shutdown);
                    }
                    if !send_error(event_tx, AgentError::Other(err.to_string())).await {
                        return Ok(IdleAction::Shutdown);
                    }
                    return Ok(IdleAction::Continue);
                }
            };
            session.revert_child_results();
            signal_child_cancellation(subagents)?;
            cancel_and_drain_scheduler(
                session,
                session_runtime,
                event_tx,
                scheduler,
                materialization,
                allow_startup_call,
            )
            .await?;
            session.interrupt_assistant_turn();
            if !session.turns().is_empty() {
                persist_required(session_runtime, session, event_tx).await?;
            }
            drain_children(subagents, session, session_runtime, event_tx).await?;
            let mut next_session = prepared_runtime
                .activate_switch(prepared_recovery)
                .map_err(|err| AgentError::Other(err.to_string()))?;
            next_session.replace_settings(runtime_settings.clone());
            *session_runtime = prepared_runtime;
            *session = next_session;
            *allow_startup_call = has_user_turn_provider_start(session);
            if !send_approval_batch(event_tx, None).await {
                return Ok(IdleAction::Shutdown);
            }
            if !send_snapshot(event_tx, session).await {
                return Ok(IdleAction::Shutdown);
            }
            if !send_restored_user_turns(event_tx, session).await
                || !prepare_activated_session(
                    catalog,
                    session,
                    session_runtime,
                    event_tx,
                    scheduler,
                    materialization,
                    registry,
                    tool_limits,
                    allow_startup_call,
                )
                .await?
            {
                return Ok(IdleAction::Shutdown);
            }
            Ok(IdleAction::Continue)
        }
    }
}

enum StreamCommandAction {
    Continue,
    DropStream,
    Shutdown { emit_snapshot: bool },
}

#[allow(clippy::too_many_arguments)]
async fn process_stream_command(
    subagents: &mut Option<RootSubagents>,
    catalog: Option<&AgentCatalog>,
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    cmd: Option<Command>,
    event_tx: &mpsc::Sender<AgentEvent>,
    runtime_settings: &mut CallSettings,
    prompt_modes: &PromptModeRegistry,
    active_mode_id: &mut String,
    allow_startup_call: &mut bool,
    scheduler: &mut Scheduler,
    materialization: &mut Option<MaterializationCoordinator>,
    registry: &ToolRegistry,
    tool_limits: &ToolLimits,
) -> Result<StreamCommandAction, AgentError> {
    let cmd = match cmd {
        Some(command) => match route_command(subagents, session.id(), command, event_tx).await {
            Some(command) => Some(command),
            None => return Ok(StreamCommandAction::Continue),
        },
        None => None,
    };
    if cmd
        .as_ref()
        .is_some_and(|cmd| !child_command_allowed(session, cmd))
    {
        return Ok(StreamCommandAction::Continue);
    }
    match cmd {
        Some(Command::SessionCommand { .. }) => Ok(StreamCommandAction::Continue),
        // The main loop routes these to the question service before dispatch.
        Some(Command::QuestionResponse(_)) => Ok(StreamCommandAction::Continue),
        Some(Command::AcknowledgeRestoration {
            session_id,
            turn_ids,
        }) => {
            acknowledge_restorations(session, session_runtime, event_tx, session_id, &turn_ids)
                .await;
            Ok(StreamCommandAction::Continue)
        }
        Some(Command::Enqueue {
            submission_id,
            message,
        }) => {
            if !enqueue_user_message(
                catalog,
                session,
                session_runtime,
                event_tx,
                scheduler,
                materialization,
                registry,
                tool_limits,
                allow_startup_call,
                submission_id,
                message,
            )
            .await?
            {
                return Ok(StreamCommandAction::Shutdown {
                    emit_snapshot: false,
                });
            }
            Ok(StreamCommandAction::Continue)
        }
        Some(
            Command::ToolResponse { .. }
            | Command::ToolApproval { .. }
            | Command::ExecuteApprovedTools,
        ) => {
            if !send_error(
                event_tx,
                AgentError::Other("tool responses require a paused assistant turn".to_string()),
            )
            .await
            {
                return Ok(StreamCommandAction::Shutdown {
                    emit_snapshot: false,
                });
            }
            Ok(StreamCommandAction::Continue)
        }
        Some(Command::Cancel) => {
            session.revert_child_results();
            restore_cancelled_materialization(session, session_runtime, event_tx, materialization)
                .await?;
            cancel_and_drain_scheduler(
                session,
                session_runtime,
                event_tx,
                scheduler,
                materialization,
                allow_startup_call,
            )
            .await?;
            if session.has_submitting_user_turn() && !session.has_active_assistant_turn() {
                recover_startup_gap_user_turn(session)?;
                *allow_startup_call = false;
            } else {
                session.interrupt_assistant_turn();
                *allow_startup_call = session.has_ready_user_turn();
            }
            persist_boundary(session_runtime, session, event_tx).await;
            if !send_snapshot(event_tx, session).await {
                return Ok(StreamCommandAction::Shutdown {
                    emit_snapshot: false,
                });
            }
            Ok(StreamCommandAction::DropStream)
        }
        Some(Command::Shutdown) => Ok(StreamCommandAction::Shutdown {
            emit_snapshot: true,
        }),
        Some(Command::NewSession) => {
            session.revert_child_results();
            signal_child_cancellation(subagents)?;
            cancel_and_drain_scheduler(
                session,
                session_runtime,
                event_tx,
                scheduler,
                materialization,
                allow_startup_call,
            )
            .await?;
            if session.has_submitting_user_turn() && !session.has_active_assistant_turn() {
                recover_startup_gap_user_turn(session)?;
            } else {
                session.interrupt_assistant_turn();
            }
            persist_required(session_runtime, session, event_tx).await?;
            drain_children(subagents, session, session_runtime, event_tx).await?;
            *session = session_runtime.begin_new_session(runtime_settings.clone());
            *allow_startup_call = false;
            if !send_snapshot(event_tx, session).await {
                return Ok(StreamCommandAction::Shutdown {
                    emit_snapshot: false,
                });
            }
            Ok(StreamCommandAction::DropStream)
        }
        Some(Command::SetModel(model)) => {
            runtime_settings.model = model.clone();
            session.set_model(model);
            if !send_snapshot(event_tx, session).await {
                return Ok(StreamCommandAction::Shutdown {
                    emit_snapshot: false,
                });
            }
            Ok(StreamCommandAction::Continue)
        }
        Some(Command::SetMode(mode_id)) => {
            match set_active_mode(prompt_modes, active_mode_id, mode_id) {
                Ok(mode_id) => {
                    if !send_mode_changed(event_tx, mode_id).await {
                        return Ok(StreamCommandAction::Shutdown {
                            emit_snapshot: false,
                        });
                    }
                    if !send_snapshot(event_tx, session).await {
                        return Ok(StreamCommandAction::Shutdown {
                            emit_snapshot: false,
                        });
                    }
                }
                Err(err) => {
                    if !send_error(event_tx, err).await {
                        return Ok(StreamCommandAction::Shutdown {
                            emit_snapshot: false,
                        });
                    }
                }
            }
            Ok(StreamCommandAction::Continue)
        }
        Some(Command::SwitchSession(session_id)) => {
            let mut prepared_runtime = session_runtime.clone();
            let prepared_recovery = match prepared_runtime.prepare_switch(session_id) {
                Ok(prepared_recovery) => prepared_recovery,
                Err(err) => {
                    if !send_snapshot(event_tx, session).await {
                        return Ok(StreamCommandAction::Shutdown {
                            emit_snapshot: false,
                        });
                    }
                    if !send_error(event_tx, AgentError::Other(err.to_string())).await {
                        return Ok(StreamCommandAction::Shutdown {
                            emit_snapshot: false,
                        });
                    }
                    return Ok(StreamCommandAction::Continue);
                }
            };
            session.revert_child_results();
            signal_child_cancellation(subagents)?;
            cancel_and_drain_scheduler(
                session,
                session_runtime,
                event_tx,
                scheduler,
                materialization,
                allow_startup_call,
            )
            .await?;
            if session.has_submitting_user_turn() && !session.has_active_assistant_turn() {
                recover_startup_gap_user_turn(session)?;
            } else {
                session.interrupt_assistant_turn();
            }
            persist_required(session_runtime, session, event_tx).await?;
            drain_children(subagents, session, session_runtime, event_tx).await?;
            let mut next_session = prepared_runtime
                .activate_switch(prepared_recovery)
                .map_err(|err| AgentError::Other(err.to_string()))?;
            next_session.replace_settings(runtime_settings.clone());
            *session_runtime = prepared_runtime;
            *session = next_session;
            *allow_startup_call = has_user_turn_provider_start(session);
            if !send_snapshot(event_tx, session).await {
                return Ok(StreamCommandAction::Shutdown {
                    emit_snapshot: false,
                });
            }
            if !send_restored_user_turns(event_tx, session).await
                || !prepare_activated_session(
                    catalog,
                    session,
                    session_runtime,
                    event_tx,
                    scheduler,
                    materialization,
                    registry,
                    tool_limits,
                    allow_startup_call,
                )
                .await?
            {
                return Ok(StreamCommandAction::Shutdown {
                    emit_snapshot: false,
                });
            }
            Ok(StreamCommandAction::DropStream)
        }
        None => Ok(StreamCommandAction::Shutdown {
            emit_snapshot: true,
        }),
    }
}

fn map_tool_item_update_error(err: crate::agent::types::ToolItemUpdateError) -> AgentError {
    match err {
        crate::agent::types::ToolItemUpdateError::NoActiveAssistantTurn => {
            AgentError::Other("tool responses require a paused assistant turn".to_string())
        }
        crate::agent::types::ToolItemUpdateError::UnknownToolItem => {
            AgentError::Other("unknown tool item".to_string())
        }
        crate::agent::types::ToolItemUpdateError::RunningToolItem => {
            AgentError::Other("running tool item cannot accept a response".to_string())
        }
        crate::agent::types::ToolItemUpdateError::TerminalToolItem => {
            AgentError::Other("terminal tool item cannot accept a response".to_string())
        }
        crate::agent::types::ToolItemUpdateError::InvalidToolStatus => {
            AgentError::Other("tool item cannot transition to that status".to_string())
        }
    }
}

fn map_user_turn_update_error(err: crate::agent::types::UserTurnUpdateError) -> AgentError {
    AgentError::Other(format!("user turn update failed: {err}"))
}

fn set_active_mode(
    prompt_modes: &PromptModeRegistry,
    active_mode_id: &mut String,
    mode_id: String,
) -> Result<String, AgentError> {
    if prompt_modes.get(&mode_id).is_none() {
        return Err(AgentError::Config(format!("unsupported mode '{mode_id}'")));
    }

    *active_mode_id = mode_id.clone();
    Ok(mode_id)
}

enum StreamEventAction {
    Continue,
    DropStream,
    Shutdown,
}

fn apply_materialization_outcome(
    session: &mut Session,
    materialization: &mut Option<MaterializationCoordinator>,
    turn_id: crate::agent::types::TurnId,
    outcome: MaterializationOutcome,
) -> Result<Option<AgentEvent>, AgentError> {
    match outcome {
        MaterializationOutcome::Ready(snapshots) => {
            if !snapshots.is_empty() {
                session
                    .attach_user_turn_snapshots(turn_id, snapshots)
                    .map_err(map_user_turn_update_error)?;
            }
            Ok(None)
        }
        MaterializationOutcome::Rejected(failures) => {
            session
                .reject_user_turn(turn_id)
                .map_err(map_user_turn_update_error)?;
            *materialization = None;
            Ok(Some(restoration_event(session, failures)))
        }
        MaterializationOutcome::Cancelled => Ok(None),
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_scheduler_event(
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    event_tx: &mpsc::Sender<AgentEvent>,
    scheduler: &mut Scheduler,
    materialization: &mut Option<MaterializationCoordinator>,
    allow_startup_call: &mut bool,
    event: Option<SchedulerEvent>,
    emit_snapshot: bool,
) -> Result<bool, AgentError> {
    if event
        .as_ref()
        .is_some_and(SchedulerEvent::is_user_materialization)
    {
        return match event {
            Some(SchedulerEvent::Started { item_id, .. }) => {
                if !scheduler.acknowledge_started(item_id) {
                    return Err(AgentError::Other(
                        "scheduler could not acknowledge a started user context load".to_string(),
                    ));
                }
                Ok(true)
            }
            Some(SchedulerEvent::Finished {
                item_id, result, ..
            }) => {
                let Some(coordinator) = materialization.as_mut() else {
                    return Ok(true);
                };
                let turn_id = coordinator.turn_id();
                let Some(outcome) = coordinator.settle(item_id, result) else {
                    return Ok(true);
                };
                let rejection =
                    apply_materialization_outcome(session, materialization, turn_id, outcome)?;
                *allow_startup_call = has_user_turn_provider_start(session);
                persist_completed_outcome(session_runtime, session, event_tx).await?;
                if !send_snapshot(event_tx, session).await {
                    return Ok(false);
                }
                if let Some(event) = rejection
                    && event_tx.send(event).await.is_err()
                {
                    return Ok(false);
                }
                Ok(true)
            }
            None | Some(SchedulerEvent::Prepared { .. } | SchedulerEvent::Progress { .. }) => {
                Ok(true)
            }
        };
    }
    match event {
        Some(SchedulerEvent::Prepared {
            item_id, request, ..
        }) => {
            session
                .prepare_provider_tool(item_id, request)
                .map_err(map_tool_item_update_error)?;
            persist_required(session_runtime, session, event_tx).await?;
            if emit_snapshot {
                return Ok(send_snapshot(event_tx, session).await);
            }
            Ok(true)
        }
        Some(SchedulerEvent::Started { item_id, .. }) => {
            if matches!(
                session.tool_item_status(item_id),
                Some(ToolItemStatus::Pending | ToolItemStatus::Approved)
            ) {
                session
                    .start_provider_tool_item(item_id)
                    .map_err(map_tool_item_update_error)?;
                persist_required(session_runtime, session, event_tx).await?;
                if emit_snapshot && !send_snapshot(event_tx, session).await {
                    return Ok(false);
                }
            }
            if !scheduler.acknowledge_started(item_id) {
                return Err(AgentError::Other(
                    "scheduler could not acknowledge a started tool".to_string(),
                ));
            }
            Ok(true)
        }
        Some(SchedulerEvent::Finished {
            item_id,
            mut result,
            ..
        }) => {
            if matches!(
                session.tool_item_status(item_id),
                Some(
                    ToolItemStatus::Pending
                        | ToolItemStatus::AwaitingApproval
                        | ToolItemStatus::Approved
                        | ToolItemStatus::Running
                )
            ) {
                let is_todo = session
                    .provider_tool_item(item_id)
                    .is_some_and(|tool| tool.name() == "todo");
                // A checklist and its terminal result must become live together, after saving.
                let mut candidate = is_todo.then(|| session.clone());
                let settling = candidate.as_mut().unwrap_or(session);
                if is_todo && result.status == crate::tool::ToolStatus::Completed {
                    match crate::agent::todo::TodoUpdate::from_result(&result) {
                        Ok(update) => settling.todos = update.todos,
                        Err(message) => {
                            result = crate::tool::ToolResult::from_execution(
                                Err(crate::tool::ToolError::failure("protocol_error", message)),
                                true,
                            );
                        }
                    }
                }
                settling
                    .settle_provider_tool(item_id, result)
                    .map_err(map_tool_item_update_error)?;
                let allow_continuation =
                    if settling.has_ready_user_turn() && !settling.has_open_tool_item() {
                        settling.interrupt_assistant_turn();
                        true
                    } else {
                        settling.has_assistant_continuation_ready()
                    };
                persist_completed_outcome(session_runtime, settling, event_tx).await?;
                if let Some(candidate) = candidate {
                    *session = candidate;
                }
                *allow_startup_call |= allow_continuation;
                return Ok(!emit_snapshot || send_snapshot(event_tx, session).await);
            }
            Ok(true)
        }
        Some(SchedulerEvent::Progress { item_id, progress }) => {
            match event_tx.try_send(AgentEvent::ToolProgress {
                tool_item_id: item_id,
                progress,
            }) {
                Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => Ok(true),
                Err(mpsc::error::TrySendError::Closed(_)) => Ok(false),
            }
        }
        None => Ok(true),
    }
}

async fn restore_cancelled_materialization(
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    event_tx: &mpsc::Sender<AgentEvent>,
    materialization: &mut Option<MaterializationCoordinator>,
) -> Result<bool, AgentError> {
    let Some(coordinator) = materialization.take() else {
        return Ok(false);
    };
    let turn_id = coordinator.turn_id();
    if !session.turns().iter().any(|turn| {
        matches!(turn, Turn::User(user)
        if user.id == turn_id && user.status() == UserTurnStatus::Materializing)
    }) {
        return Ok(false);
    }
    session
        .reject_user_turn(turn_id)
        .map_err(map_user_turn_update_error)?;
    persist_required(session_runtime, session, event_tx).await?;
    if send_snapshot(event_tx, session).await {
        let _ = send_restored_user_turns(event_tx, session).await;
    }
    Ok(true)
}

// A failed provider stream must not cancel the next User Turn's file reads.
async fn cancel_and_drain_provider_tools(
    session: &mut Session,
    runtime: &mut SessionRuntime,
    event_tx: &mpsc::Sender<AgentEvent>,
    scheduler: &mut Scheduler,
    materialization: &mut Option<MaterializationCoordinator>,
    allow_startup: &mut bool,
) -> Result<(), AgentError> {
    scheduler.cancel_provider_tools();
    while scheduler.has_provider_work() {
        let event = scheduler.next_event().await;
        handle_scheduler_event(
            session,
            runtime,
            event_tx,
            scheduler,
            materialization,
            allow_startup,
            event,
            false,
        )
        .await?;
    }
    session.interrupt_open_tool_items();
    session.cancel_running_tool_items();
    persist_required(runtime, session, event_tx).await
}

async fn cancel_and_drain_scheduler(
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    event_tx: &mpsc::Sender<AgentEvent>,
    scheduler: &mut Scheduler,
    materialization: &mut Option<MaterializationCoordinator>,
    allow_startup_call: &mut bool,
) -> Result<(), AgentError> {
    // Detach before draining: a completed read may still have an undelivered result.
    // Switch and shutdown retain durable Materializing text for activation recovery.
    *materialization = None;
    let had_scheduler_work = !scheduler.is_idle();
    scheduler.cancel();
    let mut first_error = None;
    while !scheduler.is_idle() {
        let event = scheduler.next_event().await;
        match handle_scheduler_event(
            session,
            session_runtime,
            event_tx,
            scheduler,
            materialization,
            allow_startup_call,
            event,
            false,
        )
        .await
        {
            Ok(_) => {}
            Err(err) => {
                first_error.get_or_insert(err);
            }
        }
    }

    let interrupted_shell_items = session.interrupt_open_tool_items();
    let cancelled_open_items = session.cancel_running_tool_items();
    if (cancelled_open_items || interrupted_shell_items)
        && let Err(err) = persist_required(session_runtime, session, event_tx).await
    {
        first_error.get_or_insert(err);
    }
    if had_scheduler_work || cancelled_open_items || interrupted_shell_items {
        let _ = event_tx.try_send(AgentEvent::SessionSnapshot(session.clone()));
    }
    match first_error {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_stream_event(
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    maybe_event: Option<ProviderEvent>,
    event_tx: &mpsc::Sender<AgentEvent>,
    allow_startup_call: &mut bool,
    tool_calls: &mut ToolCallAssembly,
    scheduler: &mut Scheduler,
    materialization: &mut Option<MaterializationCoordinator>,
    interrupt_after_tools_settle: &mut bool,
) -> Result<StreamEventAction, AgentError> {
    if session.has_submitting_child_results()
        && matches!(&maybe_event, Some(event) if !matches!(event, ProviderEvent::Error(_)))
    {
        accept_submitting_turn_on_first_provider_event(session)?;
        persist_required(session_runtime, session, event_tx).await?;
    }
    let rejected_children = session.has_submitting_child_results()
        && matches!(&maybe_event, None | Some(ProviderEvent::Error(_)));
    if rejected_children {
        session.revert_child_results();
    }
    match maybe_event {
        Some(ProviderEvent::TextDelta(delta)) => {
            accept_submitting_turn_on_first_provider_event(session)?;
            session.append_response_text(&delta);
            if !send_snapshot(event_tx, session).await {
                return Ok(StreamEventAction::Shutdown);
            }
            Ok(StreamEventAction::Continue)
        }
        Some(ProviderEvent::ReasoningSummaryDelta { provider_id, delta }) => {
            accept_submitting_turn_on_first_provider_event(session)?;
            session.append_reasoning_summary_delta(provider_id, &delta);
            if !send_snapshot(event_tx, session).await {
                return Ok(StreamEventAction::Shutdown);
            }
            Ok(StreamEventAction::Continue)
        }
        Some(ProviderEvent::ReasoningStarted { provider_id }) => {
            accept_submitting_turn_on_first_provider_event(session)?;
            session.start_reasoning_item(provider_id);
            if !send_snapshot(event_tx, session).await {
                return Ok(StreamEventAction::Shutdown);
            }
            Ok(StreamEventAction::Continue)
        }
        Some(ProviderEvent::ReasoningDone(reasoning)) => {
            accept_submitting_turn_on_first_provider_event(session)?;
            session.complete_reasoning_item(
                reasoning.provider_id,
                reasoning.summaries,
                reasoning.content,
                reasoning.encrypted_content,
            );
            if !send_snapshot(event_tx, session).await {
                return Ok(StreamEventAction::Shutdown);
            }
            Ok(StreamEventAction::Continue)
        }
        Some(ProviderEvent::ReasoningTextDelta { .. }) => {
            // Provider-only event support is intentionally ahead of Agent persistence and rendering.
            accept_submitting_turn_on_first_provider_event(session)?;
            Ok(StreamEventAction::Continue)
        }
        Some(ProviderEvent::ToolCallStarted {
            item_id,
            call_id,
            name,
        }) => {
            accept_submitting_turn_on_first_provider_event(session)?;
            if let Err(error) = tool_calls.start(session, item_id, call_id, name)
                && !send_error(event_tx, AgentError::Other(error)).await
            {
                return Ok(StreamEventAction::Shutdown);
            }
            persist_boundary(session_runtime, session, event_tx).await;
            let _ = tool_calls.take_terminal_update();
            if !send_snapshot(event_tx, session).await {
                return Ok(StreamEventAction::Shutdown);
            }
            Ok(StreamEventAction::Continue)
        }
        Some(ProviderEvent::ToolCallArgumentsDelta { item_id, delta }) => {
            accept_submitting_turn_on_first_provider_event(session)?;
            if let Err(error) = tool_calls.append_delta(session, &item_id, delta)
                && !send_error(event_tx, AgentError::Other(error)).await
            {
                return Ok(StreamEventAction::Shutdown);
            }
            for invocation in tool_calls.take_admissible() {
                scheduler.admit(invocation);
            }
            if tool_calls.take_terminal_update() {
                persist_boundary(session_runtime, session, event_tx).await;
                if !send_snapshot(event_tx, session).await {
                    return Ok(StreamEventAction::Shutdown);
                }
            }
            Ok(StreamEventAction::Continue)
        }
        Some(ProviderEvent::ToolCallArgumentsDone { item_id, arguments }) => {
            accept_submitting_turn_on_first_provider_event(session)?;
            match tool_calls.complete(session, &item_id, arguments) {
                Ok(()) => {
                    persist_required(session_runtime, session, event_tx).await?;
                }
                Err(error) => {
                    if !send_error(event_tx, AgentError::Other(error)).await {
                        return Ok(StreamEventAction::Shutdown);
                    }
                }
            }
            for invocation in tool_calls.take_admissible() {
                scheduler.admit(invocation);
            }
            let _ = tool_calls.take_terminal_update();
            if !send_snapshot(event_tx, session).await {
                return Ok(StreamEventAction::Shutdown);
            }
            Ok(StreamEventAction::Continue)
        }
        Some(ProviderEvent::Done { stop_reason }) => {
            accept_submitting_turn_on_first_provider_event(session)?;
            let had_tool_calls = tool_calls.has_calls();
            let overflowed = tool_calls.overflowed();
            tool_calls.fail_incomplete(session);
            for invocation in tool_calls.take_admissible() {
                scheduler.admit(invocation);
            }
            if overflowed {
                let _ = session.await_tool_response();
                if session.has_open_tool_item() {
                    *interrupt_after_tools_settle = true;
                    *allow_startup_call = false;
                } else {
                    session.interrupt_assistant_turn();
                    *allow_startup_call = session.has_ready_user_turn();
                }
            } else if session.has_open_tool_item() || had_tool_calls {
                let _ = session.await_tool_response();
                if session.has_ready_user_turn() && !session.has_open_tool_item() {
                    session.interrupt_assistant_turn();
                    *allow_startup_call = true;
                } else if session.has_assistant_continuation_ready() {
                    *allow_startup_call = true;
                }
            } else {
                let _ = session.finalize_assistant_turn();
                *allow_startup_call = session.has_ready_user_turn();
            }
            persist_boundary(session_runtime, session, event_tx).await;
            let _ = stop_reason;
            if !send_snapshot(event_tx, session).await {
                return Ok(StreamEventAction::Shutdown);
            }
            if !send_approval_batch(event_tx, tool_calls.approval_batch(session)).await {
                return Ok(StreamEventAction::Shutdown);
            }
            Ok(StreamEventAction::DropStream)
        }
        Some(ProviderEvent::Error(err)) => {
            tool_calls.fail_incomplete(session);
            if (session.has_submitting_user_turn() || rejected_children) && !session.is_in_flight()
            {
                if session.has_submitting_user_turn() {
                    revert_submitting_user_turns(session)?;
                }
                *allow_startup_call = false;
                persist_required(session_runtime, session, event_tx).await?;
                if !send_snapshot(event_tx, session).await {
                    return Ok(StreamEventAction::Shutdown);
                }
                if !send_error(event_tx, AgentError::Provider(err)).await {
                    return Ok(StreamEventAction::Shutdown);
                }
                return Ok(StreamEventAction::DropStream);
            }
            cancel_and_drain_provider_tools(
                session,
                session_runtime,
                event_tx,
                scheduler,
                materialization,
                allow_startup_call,
            )
            .await?;
            session.interrupt_assistant_turn();
            *allow_startup_call = session.has_ready_user_turn();
            persist_boundary(session_runtime, session, event_tx).await;
            if !send_snapshot(event_tx, session).await {
                return Ok(StreamEventAction::Shutdown);
            }
            if !send_error(event_tx, AgentError::Provider(err)).await {
                return Ok(StreamEventAction::Shutdown);
            }
            Ok(StreamEventAction::DropStream)
        }
        None => {
            tool_calls.fail_incomplete(session);
            if (session.has_submitting_user_turn() || rejected_children) && !session.is_in_flight()
            {
                if session.has_submitting_user_turn() {
                    revert_submitting_user_turns(session)?;
                }
                *allow_startup_call = false;
                persist_required(session_runtime, session, event_tx).await?;
                if !send_snapshot(event_tx, session).await {
                    return Ok(StreamEventAction::Shutdown);
                }
                return Ok(StreamEventAction::DropStream);
            }
            cancel_and_drain_provider_tools(
                session,
                session_runtime,
                event_tx,
                scheduler,
                materialization,
                allow_startup_call,
            )
            .await?;
            session.interrupt_assistant_turn();
            *allow_startup_call = session.has_ready_user_turn();
            persist_boundary(session_runtime, session, event_tx).await;
            if !send_snapshot(event_tx, session).await {
                return Ok(StreamEventAction::Shutdown);
            }
            Ok(StreamEventAction::DropStream)
        }
    }
}

struct ToolCallAssembly {
    registry: Arc<ToolRegistry>,
    allowed_tool_names: HashSet<String>,
    limits: ToolLimits,
    calls_seen: usize,
    item_ids: HashMap<String, ItemId>,
    call_ids: HashMap<String, ItemId>,
    arguments: HashMap<String, String>,
    completed: HashSet<String>,
    sequences: HashMap<String, usize>,
    ready: Vec<ToolInvocation>,
    terminal_update: bool,
    overflowed: bool,
    response_done: bool,
    executed: bool,
}

impl ToolCallAssembly {
    fn new(
        registry: Arc<ToolRegistry>,
        allowed_tool_names: Vec<String>,
        limits: ToolLimits,
        calls_seen: usize,
    ) -> Self {
        Self {
            registry,
            allowed_tool_names: allowed_tool_names.into_iter().collect(),
            limits,
            calls_seen,
            item_ids: HashMap::new(),
            call_ids: HashMap::new(),
            arguments: HashMap::new(),
            completed: HashSet::new(),
            sequences: HashMap::new(),
            ready: Vec::new(),
            terminal_update: false,
            overflowed: false,
            response_done: false,
            executed: false,
        }
    }
    fn has_calls(&self) -> bool {
        !self.item_ids.is_empty()
    }
    fn calls_seen(&self) -> usize {
        self.calls_seen
    }
    fn overflowed(&self) -> bool {
        self.overflowed
    }
    fn fail(&mut self, session: &mut Session, id: ItemId, code: &str, message: &str) {
        let result = crate::tool::ToolResult::from_execution(
            Err(crate::tool::ToolError::failure(code, message)),
            false,
        );
        let _ = session.settle_provider_tool(id, result);
        self.terminal_update = true;
    }
    fn start(
        &mut self,
        session: &mut Session,
        item_id: String,
        call_id: String,
        name: String,
    ) -> Result<(), String> {
        if let Some(id) = self
            .item_ids
            .get(&item_id)
            .or_else(|| self.call_ids.get(&call_id))
            .copied()
        {
            let provider_id = self
                .item_ids
                .iter()
                .find(|(_, existing)| **existing == id)
                .unwrap()
                .0
                .clone();
            if self.completed.insert(provider_id) {
                self.fail(
                    session,
                    id,
                    "invalid_arguments",
                    "duplicate provider tool correlation",
                );
            }
            return Err("provider protocol error: duplicate provider tool correlation".into());
        }
        if self.calls_seen >= self.limits.calls_per_turn {
            self.overflowed = true;
            return Err(TOOL_CALL_LIMIT_ERROR.into());
        }
        let id = session
            .append_provider_tool_call(&item_id, &call_id, name, "")
            .map_err(|_| "provider protocol error: invalid tool correlation".to_string())?;
        self.sequences.insert(item_id.clone(), self.item_ids.len());
        self.item_ids.insert(item_id, id);
        self.call_ids.insert(call_id, id);
        self.calls_seen = self.calls_seen.saturating_add(1);
        Ok(())
    }
    fn append_delta(
        &mut self,
        session: &mut Session,
        item_id: &str,
        delta: String,
    ) -> Result<(), String> {
        let id = *self.item_ids.get(item_id).ok_or_else(|| {
            format!("provider protocol error: orphan tool arguments delta '{item_id}'")
        })?;
        if self.completed.contains(item_id) {
            return Ok(());
        }
        let arguments = self.arguments.entry(item_id.into()).or_default();
        if arguments.len().saturating_add(delta.len()) > self.limits.arguments_bytes {
            self.completed.insert(item_id.into());
            self.arguments.insert(item_id.into(), "{}".into());
            let _ = session.set_provider_tool_item_input_by_provider_item_id(item_id, "{}");
            self.fail(
                session,
                id,
                "invalid_arguments",
                "provider tool arguments exceed configured limit",
            );
        } else {
            arguments.push_str(&delta);
        }
        Ok(())
    }
    fn complete(
        &mut self,
        session: &mut Session,
        item_id: &str,
        arguments: String,
    ) -> Result<(), String> {
        let id = *self.item_ids.get(item_id).ok_or_else(|| {
            format!("provider protocol error: orphan tool arguments completion '{item_id}'")
        })?;
        if !self.completed.insert(item_id.into()) {
            if self.arguments.get(item_id) == Some(&arguments) {
                tracing::debug!(provider_item_id = item_id, tool_item_id = %id, "ignored duplicate tool arguments completion");
            } else {
                tracing::warn!(provider_item_id = item_id, tool_item_id = %id, "ignored conflicting tool arguments completion; first completion retained");
            }
            return Ok(());
        }
        if arguments.len() > self.limits.arguments_bytes {
            self.arguments.insert(item_id.into(), "{}".into());
            let _ = session.set_provider_tool_item_input_by_provider_item_id(item_id, "{}");
            self.fail(
                session,
                id,
                "invalid_arguments",
                "provider tool arguments exceed configured limit",
            );
            return Ok(());
        }
        self.arguments.insert(item_id.into(), arguments.clone());
        session
            .set_provider_tool_item_input_by_provider_item_id(item_id, arguments.clone())
            .map_err(|_| {
                format!("provider protocol error: invalid tool arguments completion '{item_id}'")
            })?;
        let name = session.provider_tool_item(id).unwrap().name().to_string();
        if !self.allowed_tool_names.contains(&name) {
            self.fail(session, id, "unknown_tool", "tool is unknown or ineligible");
            return Ok(());
        }
        let result = serde_json::from_str(&arguments)
            .map_err(|_| {
                crate::tool::ToolError::failure("invalid_arguments", "invalid tool arguments")
            })
            .and_then(|arguments| {
                self.registry
                    .lookup(&name, &arguments, "code")
                    .map(|tool| (tool, arguments))
            });
        match result {
            Ok((tool, arguments)) => self.ready.push(ToolInvocation::registered(
                self.sequences[item_id],
                id,
                tool,
                arguments,
            )),
            Err(error) => {
                let _ = session.settle_provider_tool(
                    id,
                    crate::tool::ToolResult::from_execution(Err(error), false),
                );
                self.terminal_update = true;
            }
        }
        Ok(())
    }
    fn take_admissible(&mut self) -> Vec<ToolInvocation> {
        std::mem::take(&mut self.ready)
    }
    fn execute_approved(
        &mut self,
        session: &Session,
        scheduler: &mut Scheduler,
    ) -> Result<(), String> {
        let batch = self
            .approval_batch(session)
            .ok_or_else(|| "no approval batch awaits execution".to_string())?;
        if batch
            .calls
            .iter()
            .any(|call| call.decision == ApprovalDecision::Awaiting)
        {
            return Err("every tool call must be approved or denied before execution".into());
        }
        for call in batch.calls {
            scheduler.release_approval(
                call.tool_item_id,
                call.decision == ApprovalDecision::Approved,
            );
        }
        self.executed = true;
        Ok(())
    }
    fn approval_batch(&self, session: &Session) -> Option<ApprovalBatch> {
        if !self.response_done
            || self.executed
            || self.item_ids.values().any(|id| {
                session.provider_tool_item(*id).is_some_and(|tool| {
                    tool.status() == ToolItemStatus::Pending && tool.canonical_arguments.is_none()
                })
            })
        {
            return None;
        }
        let mut calls = self
            .item_ids
            .iter()
            .filter_map(|(provider_id, id)| {
                let tool = session.provider_tool_item(*id)?;
                let request = tool.approval()?.clone();
                let decision = match tool.status() {
                    ToolItemStatus::AwaitingApproval => ApprovalDecision::Awaiting,
                    ToolItemStatus::Approved => ApprovalDecision::Approved,
                    ToolItemStatus::Denied => ApprovalDecision::Denied,
                    _ => return None,
                };
                Some((
                    self.sequences[provider_id],
                    ApprovalCall {
                        tool_item_id: *id,
                        name: tool.name().to_string(),
                        request,
                        decision,
                    },
                ))
            })
            .collect::<Vec<_>>();
        calls.sort_unstable_by_key(|(sequence, _)| *sequence);
        (!calls.is_empty()).then(|| ApprovalBatch {
            calls: calls.into_iter().map(|(_, call)| call).collect(),
        })
    }
    fn take_terminal_update(&mut self) -> bool {
        std::mem::take(&mut self.terminal_update)
    }
    fn fail_incomplete(&mut self, session: &mut Session) {
        self.response_done = true;
        for (provider_id, id) in self.item_ids.clone() {
            if self.completed.insert(provider_id) {
                self.fail(
                    session,
                    id,
                    "invalid_arguments",
                    "incomplete provider tool call",
                );
            }
        }
    }
}

fn accept_submitting_turn_on_first_provider_event(session: &mut Session) -> Result<(), AgentError> {
    let accepted_child_results = session.accept_child_results();
    if fresh_child_assignment(session)
        || (accepted_child_results && !session.has_active_assistant_turn())
    {
        session.start_assistant_turn();
    }
    if session.has_submitting_user_turn()
        && (!session.has_active_assistant_turn() || accepted_child_results)
    {
        session
            .mark_submitting_user_turns_done(&session.submitting_user_turn_ids())
            .map_err(map_user_turn_update_error)?;
        if !session.has_active_assistant_turn() {
            session.start_assistant_turn();
        }
    }
    Ok(())
}

fn can_start_provider_call(session: &Session) -> bool {
    fresh_child_assignment(session)
        || ((session.has_ready_user_turn()
            || session.has_submitting_user_turn()
            || session.has_pending_child_results())
            && !session.has_active_assistant_turn())
        || session.has_assistant_continuation_ready()
}

fn has_user_turn_provider_start(session: &Session) -> bool {
    fresh_child_assignment(session)
        || session.has_ready_user_turn()
        || session.has_submitting_user_turn()
}

fn fresh_child_assignment(session: &Session) -> bool {
    session
        .delegation()
        .is_some_and(|metadata| metadata.outcome.is_none())
        && session.turns().is_empty()
}

fn recover_startup_gap_user_turn(session: &mut Session) -> Result<(), AgentError> {
    session.revert_child_results();
    if session.has_submitting_user_turn() {
        revert_submitting_user_turns(session)?;
    }
    Ok(())
}

async fn shutdown_active_work(
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    event_tx: &mpsc::Sender<AgentEvent>,
    scheduler: &mut Scheduler,
    materialization: &mut Option<MaterializationCoordinator>,
    allow_startup_call: &mut bool,
) -> Result<(), AgentError> {
    session.revert_child_results();
    cancel_and_drain_scheduler(
        session,
        session_runtime,
        event_tx,
        scheduler,
        materialization,
        allow_startup_call,
    )
    .await?;
    if session.has_submitting_user_turn() && !session.has_active_assistant_turn() {
        recover_startup_gap_user_turn(session)?;
    } else {
        session.interrupt_assistant_turn();
    }
    shutdown_without_stream(session, session_runtime, event_tx).await
}

async fn shutdown_without_stream(
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    event_tx: &mpsc::Sender<AgentEvent>,
) -> Result<(), AgentError> {
    if !session.turns().is_empty() {
        persist_required(session_runtime, session, event_tx).await?;
    }
    Ok(())
}

/// Send a session snapshot to the UI.
/// Returns false if the event channel is closed (time to shut down).
async fn send_snapshot(event_tx: &mpsc::Sender<AgentEvent>, session: &Session) -> bool {
    event_tx
        .send(AgentEvent::SessionSnapshot(session.clone()))
        .await
        .is_ok()
}

fn restoration_event(
    session: &Session,
    failures: Vec<crate::agent::protocol::FileReferenceFailure>,
) -> AgentEvent {
    AgentEvent::UserTurnsRestored {
        session_id: session.id(),
        turns: session.pending_restorations().to_vec(),
        failures,
    }
}

async fn send_restored_user_turns(event_tx: &mpsc::Sender<AgentEvent>, session: &Session) -> bool {
    session.pending_restorations().is_empty()
        || event_tx
            .send(restoration_event(session, Vec::new()))
            .await
            .is_ok()
}

async fn acknowledge_restorations(
    session: &mut Session,
    runtime: &mut SessionRuntime,
    event_tx: &mpsc::Sender<AgentEvent>,
    session_id: uuid::Uuid,
    turn_ids: &[crate::agent::types::TurnId],
) {
    if let Err(err) = runtime.acknowledge_restorations(session, session_id, turn_ids) {
        // Keep the durable copy for redelivery if acknowledgment cannot be committed.
        let _ = send_error(
            event_tx,
            AgentError::Other(format!("restoration acknowledgment failed: {err}")),
        )
        .await;
    }
}

async fn send_approval_batch(
    event_tx: &mpsc::Sender<AgentEvent>,
    batch: Option<ApprovalBatch>,
) -> bool {
    event_tx
        .send(AgentEvent::ApprovalBatch(batch))
        .await
        .is_ok()
}

async fn send_mode_changed(event_tx: &mpsc::Sender<AgentEvent>, mode_id: String) -> bool {
    event_tx
        .send(AgentEvent::ModeChanged(mode_id))
        .await
        .is_ok()
}

async fn send_error(event_tx: &mpsc::Sender<AgentEvent>, err: AgentError) -> bool {
    event_tx.send(AgentEvent::Error(err)).await.is_ok()
}

async fn persist_boundary(
    session_runtime: &mut SessionRuntime,
    session: &Session,
    event_tx: &mpsc::Sender<AgentEvent>,
) {
    if let Err(err) = session_runtime.persist(session) {
        let _ = send_error(
            event_tx,
            AgentError::Other(format!("session persistence failed: {err}")),
        )
        .await;
    }
}

// The completed outcome already lives in `session`. Keep this handler pending so
// neither provider continuation nor another execution gate can pass a failed save.
async fn persist_completed_outcome(
    session_runtime: &mut SessionRuntime,
    session: &Session,
    event_tx: &mpsc::Sender<AgentEvent>,
) -> Result<(), AgentError> {
    let mut reported = false;
    loop {
        match session_runtime.persist(session) {
            Ok(()) => return Ok(()),
            Err(error) => {
                let retryable = matches!(
                    &error,
                    crate::agent::session_runtime::SessionRuntimeError::Store(
                        crate::session_store::SessionStoreError::Io(_)
                    )
                );
                let error = AgentError::Other(format!("session persistence failed: {error}"));
                if !reported {
                    let _ = send_error(event_tx, error.clone()).await;
                    reported = true;
                }
                if !retryable {
                    return Err(error);
                }
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
        }
    }
}

async fn persist_required(
    session_runtime: &mut SessionRuntime,
    session: &Session,
    event_tx: &mpsc::Sender<AgentEvent>,
) -> Result<(), AgentError> {
    if let Err(err) = session_runtime.persist(session) {
        let err = AgentError::Other(format!("session persistence failed: {err}"));
        let _ = send_error(event_tx, err.clone()).await;
        return Err(err);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::session_runtime::StartupSessionMode;
    use crate::project::Project;
    use crate::session_store::SessionStore;

    #[test]
    fn child_response_final_answer_excludes_narration_before_the_last_tool_call() {
        use crate::agent::types::{
            AssistantTurn, Item, ResponseItem, ToolItem, ToolItemStatus, ToolRecordFormat,
            fixture_tool_result,
        };
        let now = chrono::Utc::now();
        let tool = ToolItem {
            format: ToolRecordFormat::V1,
            canonical_arguments: None,
            approval: None,
            id: uuid::Uuid::new_v4(),
            provider_item_id: None,
            call_id: Some("call-1".into()),
            name: "read".into(),
            status: ToolItemStatus::Completed,
            input: "{}".into(),
            output: Some(fixture_tool_result(
                ToolItemStatus::Completed,
                "file contents".into(),
            )),
            source_sha256: None,
        };
        let turn = AssistantTurn {
            id: uuid::Uuid::new_v4(),
            started_at: now,
            ended_at: Some(now),
            items: vec![
                Item::Response(ResponseItem {
                    id: uuid::Uuid::new_v4(),
                    text: "Let me check the file.".into(),
                }),
                Item::Tool(tool),
                Item::Response(ResponseItem {
                    id: uuid::Uuid::new_v4(),
                    text: "Based on that, the answer is 42.".into(),
                }),
            ],
            status: crate::agent::types::TurnStatus::Finalized,
        };
        let session = Session {
            turns: vec![Turn::Assistant(turn)],
            ..Session::default()
        };

        // A completed outcome keeps only the text after the last tool call.
        assert_eq!(
            child_response(&session, true),
            "Based on that, the answer is 42."
        );
        // An incomplete/in-progress snapshot keeps everything, unfiltered.
        assert_eq!(
            child_response(&session, false),
            "Let me check the file.Based on that, the answer is 42."
        );
    }

    #[test]
    fn child_response_falls_back_to_whole_turn_when_nothing_follows_the_last_tool_call() {
        use crate::agent::types::{
            AssistantTurn, Item, ResponseItem, ToolItem, ToolItemStatus, ToolRecordFormat,
            fixture_tool_result,
        };
        let now = chrono::Utc::now();
        let tool = ToolItem {
            format: ToolRecordFormat::V1,
            canonical_arguments: None,
            approval: None,
            id: uuid::Uuid::new_v4(),
            provider_item_id: None,
            call_id: Some("call-1".into()),
            name: "read".into(),
            status: ToolItemStatus::Completed,
            input: "{}".into(),
            output: Some(fixture_tool_result(
                ToolItemStatus::Completed,
                "file contents".into(),
            )),
            source_sha256: None,
        };
        let turn = AssistantTurn {
            id: uuid::Uuid::new_v4(),
            started_at: now,
            ended_at: Some(now),
            items: vec![
                Item::Response(ResponseItem {
                    id: uuid::Uuid::new_v4(),
                    text: "Let me check the file.".into(),
                }),
                Item::Tool(tool),
            ],
            status: crate::agent::types::TurnStatus::Finalized,
        };
        let session = Session {
            turns: vec![Turn::Assistant(turn)],
            ..Session::default()
        };

        assert_eq!(child_response(&session, true), "Let me check the file.");
    }

    #[tokio::test]
    async fn skill_preparation_checkpoints_success_rejection_and_cancellation() {
        for outcome in ["success", "missing", "cancel"] {
            let workspace = tempfile::tempdir().unwrap();
            let state = tempfile::tempdir().unwrap();
            let package = workspace.path().join(".agents/skills/review");
            std::fs::create_dir_all(&package).unwrap();
            std::fs::write(
                package.join("SKILL.md"),
                "---\nname: review\ndescription: Review\n---\nFull instructions",
            )
            .unwrap();
            let limits = ToolLimits::default();
            let catalog =
                crate::skills::SkillCatalog::discover(None, workspace.path(), None, &limits);
            let mut registry = crate::agent::projection::test_registry_at(workspace.path());
            registry
                .register(std::sync::Arc::new(crate::tool::SkillTool::new(
                    std::sync::Arc::new(catalog),
                    &limits,
                )))
                .unwrap();
            if outcome == "missing" {
                std::fs::remove_file(package.join("SKILL.md")).unwrap();
            }
            let store = SessionStore::new(
                state.path().into(),
                Project::from_cwd(workspace.path()).unwrap(),
            );
            let (mut runtime, mut session) =
                SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
            let text = "/review plain arguments";
            let message = UserMessage::with_skill(
                text,
                crate::agent::types::SkillRequest {
                    name: "review".into(),
                    arguments: "plain arguments".into(),
                },
            );
            // Activation of a never-submitted request follows the same preparation path.
            session.create_pending_user_turn(message);
            runtime.persist(&session).unwrap();
            let (mut runtime, mut session) =
                SessionRuntime::start(store.clone(), StartupSessionMode::Resume(session.id()))
                    .unwrap();
            let (tx, _rx) = mpsc::channel(128);
            let mut scheduler = Scheduler::new();
            let mut coordinator = None;
            let mut allow = false;
            prepare_activated_session(
                None,
                &mut session,
                &mut runtime,
                &tx,
                &mut scheduler,
                &mut coordinator,
                &registry,
                &limits,
                &mut allow,
            )
            .await
            .unwrap();
            assert!(!allow);
            assert!(!session.has_ready_user_turn());
            if outcome == "cancel" {
                scheduler.cancel();
            }
            while !scheduler.is_idle() {
                let event = scheduler.next_event().await;
                handle_scheduler_event(
                    &mut session,
                    &mut runtime,
                    &tx,
                    &mut scheduler,
                    &mut coordinator,
                    &mut allow,
                    event,
                    true,
                )
                .await
                .unwrap();
            }
            if outcome == "cancel" {
                restore_cancelled_materialization(
                    &mut session,
                    &mut runtime,
                    &tx,
                    &mut coordinator,
                )
                .await
                .unwrap();
            }
            let persisted = store.read(session.id()).unwrap().session;
            if outcome == "success" {
                assert!(allow);
                assert!(persisted.has_ready_user_turn());
                let Turn::User(user) = &persisted.turns()[0] else {
                    panic!("user")
                };
                assert_eq!(user.tool_items()[0].name(), "skill");
                assert_eq!(user.tool_items()[0].output(), Some("Full instructions"));
            } else {
                assert!(!persisted.has_ready_user_turn());
                assert!(persisted.turns().is_empty());
                assert_eq!(persisted.pending_restorations()[0].items, [text]);
            }
        }
    }

    #[test]
    fn skill_steering_invalidates_ready_before_checkpoint() {
        let mut session = Session::new();
        let id = session.create_pending_user_turn(UserMessage::new("first"));
        session.mark_user_turn_ready(id).unwrap();
        append_pending_user_turn(
            None,
            &mut session,
            UserMessage::with_skill(
                "/review",
                crate::agent::types::SkillRequest {
                    name: "review".into(),
                    arguments: String::new(),
                },
            ),
        )
        .unwrap();
        assert!(
            !session.has_ready_user_turn(),
            "skill-only steering must prepare before inference"
        );
    }

    fn todo_snapshot(content: &str, status: &str) -> serde_json::Value {
        serde_json::json!({"todos": [{"content": content, "status": status}]})
    }

    fn todo_success(data: serde_json::Value) -> crate::tool::ToolResult {
        crate::tool::ToolResult::from_execution(
            Ok(crate::tool::ToolOutput {
                text: "Checklist updated.".into(),
                data: Some(Box::new(data)),
                ..crate::tool::ToolOutput::default()
            }),
            true,
        )
    }

    fn running_todo(session: &mut Session, call: &str) -> ItemId {
        if !session.resume_assistant_continuation() && !session.has_active_assistant_turn() {
            session.start_assistant_turn();
        }
        let id = session
            .append_provider_tool_call(call, call, "todo", r#"{"todos":[]}"#)
            .unwrap();
        session
            .prepare_provider_tool(
                id,
                crate::tool::GateRequest::new(serde_json::json!({"todos": []})),
            )
            .unwrap();
        session.start_provider_tool_item(id).unwrap();
        session.await_tool_response();
        id
    }

    async fn finish_todo(
        session: &mut Session,
        runtime: &mut SessionRuntime,
        tx: &mpsc::Sender<AgentEvent>,
        allow: &mut bool,
        id: ItemId,
        result: crate::tool::ToolResult,
    ) -> Result<bool, AgentError> {
        handle_scheduler_event(
            session,
            runtime,
            tx,
            &mut Scheduler::new(),
            &mut None,
            allow,
            Some(SchedulerEvent::Finished {
                sequence: 0,
                item_id: id,
                result,
                work: crate::tool::SchedulerWork::ProviderTool,
            }),
            true,
        )
        .await
    }

    #[tokio::test]
    async fn todo_settlement_persists_before_snapshot_and_ignores_duplicate_completion() {
        let state = tempfile::tempdir().unwrap();
        let store = SessionStore::new(
            state.path().into(),
            Project::from_cwd(state.path()).unwrap(),
        );
        let (mut runtime, mut session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        let (tx, mut rx) = mpsc::channel(16);
        let id = running_todo(&mut session, "first");
        let expected = todo_snapshot("Keep the complete text", "in_progress");
        let mut allow = false;
        finish_todo(
            &mut session,
            &mut runtime,
            &tx,
            &mut allow,
            id,
            todo_success(expected.clone()),
        )
        .await
        .unwrap();
        assert_eq!(serde_json::json!(session.todos()), expected["todos"]);
        let stored = store.read(session.id()).unwrap().session;
        assert_eq!(stored.todos(), session.todos());
        assert_eq!(
            stored.provider_tool_item(id).unwrap().result(),
            session.provider_tool_item(id).unwrap().result()
        );
        let AgentEvent::SessionSnapshot(published) = rx.try_recv().unwrap() else {
            panic!("expected snapshot")
        };
        assert_eq!(published.todos(), stored.todos());
        assert!(allow);
        let before = session.clone();
        finish_todo(
            &mut session,
            &mut runtime,
            &tx,
            &mut allow,
            id,
            todo_success(todo_snapshot("duplicate", "done")),
        )
        .await
        .unwrap();
        assert_eq!(session, before);
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn todo_settlement_retries_save_before_updating_live_state_and_continuation() {
        let state = tempfile::tempdir().unwrap();
        let store = SessionStore::new(
            state.path().into(),
            Project::from_cwd(state.path()).unwrap(),
        );
        let (mut runtime, mut session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        session.todos =
            serde_json::from_value(todo_snapshot("previous", "todo")["todos"].clone()).unwrap();
        let id = running_todo(&mut session, "failure");
        runtime.persist(&session).unwrap();
        let path = store.session_path(session.id());
        let directory = path.parent().unwrap();
        std::fs::rename(directory, directory.with_extension("backup")).unwrap();
        std::fs::write(directory, "block persistence").unwrap();
        let before = session.clone();
        let (tx, mut rx) = mpsc::channel(16);
        let mut allow = false;
        {
            let completion = finish_todo(
                &mut session,
                &mut runtime,
                &tx,
                &mut allow,
                id,
                todo_success(todo_snapshot("new", "done")),
            );
            tokio::pin!(completion);
            tokio::select! {
                result = &mut completion => panic!("save failure must stay pending: {result:?}"),
                event = rx.recv() => assert!(matches!(event, Some(AgentEvent::Error(_)))),
            }
            assert!(
                tokio::time::timeout(std::time::Duration::from_millis(20), &mut completion)
                    .await
                    .is_err()
            );
        }
        assert_eq!(session, before);
        assert!(!allow);
        assert!(rx.try_recv().is_err());

        let completion = finish_todo(
            &mut session,
            &mut runtime,
            &tx,
            &mut allow,
            id,
            todo_success(todo_snapshot("new", "done")),
        );
        let repair = async {
            assert!(matches!(rx.recv().await, Some(AgentEvent::Error(_))));
            assert!(rx.try_recv().is_err(), "no snapshot before persistence");
            std::fs::remove_file(directory).unwrap();
            std::fs::rename(directory.with_extension("backup"), directory).unwrap();
        };
        let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            tokio::join!(completion, repair)
        })
        .await
        .unwrap();
        result.unwrap();
        assert!(allow);
        assert_eq!(
            serde_json::json!(session.todos()),
            todo_snapshot("new", "done")["todos"]
        );
        assert_eq!(store.read(session.id()).unwrap().session, session);
        assert!(
            matches!(rx.try_recv(), Ok(AgentEvent::SessionSnapshot(saved)) if saved == session)
        );
    }

    #[tokio::test]
    async fn todo_settlement_validates_success_and_preserves_state_for_other_outcomes() {
        use crate::tool::{ToolError, ToolResult};
        let state = tempfile::tempdir().unwrap();
        let store = SessionStore::new(
            state.path().into(),
            Project::from_cwd(state.path()).unwrap(),
        );
        let (mut runtime, mut session) =
            SessionRuntime::start(store, StartupSessionMode::New).unwrap();
        session.todos =
            serde_json::from_value(todo_snapshot("previous", "todo")["todos"].clone()).unwrap();
        let before = session.todos.clone();
        let (tx, _rx) = mpsc::channel(32);
        let cases = [
            todo_success(serde_json::json!({"todos": [{"content": " ", "status": "todo"}]})),
            todo_success(serde_json::json!({"todos": [], "extra": true})),
            ToolResult::from_execution(Ok("missing snapshot".into()), true),
            ToolResult::from_execution(Err(ToolError::failure("test_failure", "failed")), true),
            ToolResult::from_execution(Err(ToolError::cancelled()), false),
            ToolResult::from_execution(
                Err(ToolError::interrupted(crate::tool::ToolOutput {
                    data: Some(Box::new(todo_snapshot("partial", "done"))),
                    ..Default::default()
                })),
                true,
            ),
        ];
        for (index, result) in cases.into_iter().enumerate() {
            let id = running_todo(&mut session, &format!("call_{index}"));
            if result.status == crate::tool::ToolStatus::Cancelled {
                // Cancellation before admission has a pending Tool Item.
                for turn in &mut session.turns {
                    if let Turn::Assistant(assistant) = turn {
                        for item in &mut assistant.items {
                            if let crate::agent::types::Item::Tool(tool) = item
                                && tool.id == id
                            {
                                tool.status = ToolItemStatus::Pending;
                            }
                        }
                    }
                }
            }
            finish_todo(&mut session, &mut runtime, &tx, &mut false, id, result)
                .await
                .unwrap();
            assert_eq!(session.todos, before);
            if index < 3 {
                assert_eq!(
                    session
                        .provider_tool_item(id)
                        .unwrap()
                        .result()
                        .unwrap()
                        .code
                        .as_deref(),
                    Some("protocol_error")
                );
            }
        }
    }

    #[tokio::test]
    async fn todo_last_successful_settlement_wins_and_replacement_can_reopen_reorder_or_clear() {
        let state = tempfile::tempdir().unwrap();
        let store = SessionStore::new(
            state.path().into(),
            Project::from_cwd(state.path()).unwrap(),
        );
        let (mut runtime, mut session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        let first = running_todo(&mut session, "first");
        let second = running_todo(&mut session, "second");
        let (tx, _rx) = mpsc::channel(32);
        let newer_call = todo_snapshot("second call settled first", "done");
        finish_todo(
            &mut session,
            &mut runtime,
            &tx,
            &mut false,
            second,
            todo_success(newer_call.clone()),
        )
        .await
        .unwrap();
        let older_call = serde_json::json!({"todos": [
            {"content": "B", "status": "done"}, {"content": "A", "status": "done"}
        ]});
        finish_todo(
            &mut session,
            &mut runtime,
            &tx,
            &mut false,
            first,
            todo_success(older_call.clone()),
        )
        .await
        .unwrap();
        assert_eq!(serde_json::json!(session.todos()), older_call["todos"]);
        assert_eq!(
            session
                .provider_tool_item(second)
                .unwrap()
                .result()
                .unwrap()
                .output
                .as_ref()
                .unwrap()
                .data
                .as_deref(),
            Some(&newer_call)
        );
        for (index, snapshot) in [
            serde_json::json!({"todos": [{"content": "A", "status": "in_progress"}, {"content": "B", "status": "todo"}]}),
            serde_json::json!({"todos": []}),
        ].into_iter().enumerate() {
            let id = running_todo(&mut session, &format!("replace_{index}"));
            finish_todo(&mut session, &mut runtime, &tx, &mut false, id, todo_success(snapshot.clone())).await.unwrap();
            assert_eq!(serde_json::json!(session.todos()), snapshot["todos"]);
            assert_eq!(store.read(session.id()).unwrap().session.todos(), session.todos());
        }
    }

    #[tokio::test]
    async fn todo_completed_result_survives_cancellation_and_switch_draining() {
        use crate::tool::{Tool, ToolContext, ToolDefinition, ToolError, ToolOutput};
        struct NotifyingTodo {
            tool: crate::agent::tools::todo::TodoTool,
            completed: std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
        }
        #[async_trait::async_trait]
        impl Tool for NotifyingTodo {
            fn definition(&self) -> &ToolDefinition {
                self.tool.definition()
            }
            async fn execute(
                &self,
                arguments: serde_json::Value,
                context: ToolContext,
            ) -> Result<ToolOutput, ToolError> {
                let result = self.tool.execute(arguments, context).await;
                self.completed
                    .lock()
                    .unwrap()
                    .take()
                    .unwrap()
                    .send(())
                    .unwrap();
                result
            }
        }
        for switch in [false, true] {
            let state = tempfile::tempdir().unwrap();
            let store = SessionStore::new(
                state.path().into(),
                Project::from_cwd(state.path()).unwrap(),
            );
            let (mut runtime, mut session) =
                SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
            let original_id = session.id();
            let target = Session::default();
            let (mut target_runtime, _) =
                SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
            target_runtime.persist(&target).unwrap();
            let id = running_todo(&mut session, "drained");
            // The scheduler must perform the pending -> running transition itself.
            let Turn::Assistant(assistant) = &mut session.turns[0] else {
                unreachable!()
            };
            let crate::agent::types::Item::Tool(item) = &mut assistant.items[0] else {
                unreachable!()
            };
            item.status = ToolItemStatus::Pending;
            item.canonical_arguments = None;
            let (completed_tx, completed_rx) = tokio::sync::oneshot::channel();
            let expected = todo_snapshot("completed before interruption", "done");
            let mut scheduler = Scheduler::new();
            scheduler.admit(ToolInvocation::registered(
                0,
                id,
                Arc::new(NotifyingTodo {
                    tool: Default::default(),
                    completed: std::sync::Mutex::new(Some(completed_tx)),
                }),
                expected.clone(),
            ));
            let (tx, _rx) = mpsc::channel(32);
            let mut allow = false;
            for _ in 0..2 {
                let event = scheduler.next_event().await;
                assert!(matches!(
                    event,
                    Some(SchedulerEvent::Prepared { .. } | SchedulerEvent::Started { .. })
                ));
                handle_scheduler_event(
                    &mut session,
                    &mut runtime,
                    &tx,
                    &mut scheduler,
                    &mut None,
                    &mut allow,
                    event,
                    true,
                )
                .await
                .unwrap();
            }
            // Completion is ready, but the Agent has not consumed its terminal event.
            completed_rx.await.unwrap();
            cancel_and_drain_scheduler(
                &mut session,
                &mut runtime,
                &tx,
                &mut scheduler,
                &mut None,
                &mut allow,
            )
            .await
            .unwrap();
            if switch {
                let prepared = runtime.prepare_switch(target.id()).unwrap();
                session = runtime.activate_switch(prepared).unwrap();
                assert!(session.todos().is_empty());
            } else {
                assert_eq!(serde_json::json!(session.todos()), expected["todos"]);
            }
            let stored = store.read(original_id).unwrap().session;
            assert_eq!(serde_json::json!(stored.todos()), expected["todos"]);
            assert_eq!(stored.tool_item_status(id), Some(ToolItemStatus::Completed));
        }
    }

    #[test]
    fn todo_recovery_keeps_current_state_without_replaying_unfinished_calls() {
        let state = tempfile::tempdir().unwrap();
        let store = SessionStore::new(
            state.path().into(),
            Project::from_cwd(state.path()).unwrap(),
        );
        let (mut runtime, mut session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        session.todos =
            serde_json::from_value(todo_snapshot("saved", "in_progress")["todos"].clone()).unwrap();
        let id = running_todo(&mut session, "unfinished");
        runtime.persist(&session).unwrap();
        let (_, recovered) =
            SessionRuntime::start(store, StartupSessionMode::Resume(session.id())).unwrap();
        assert_eq!(recovered.todos(), session.todos());
        assert_eq!(
            recovered.tool_item_status(id),
            Some(ToolItemStatus::Interrupted)
        );
    }

    #[test]
    fn scoped_commands_cannot_retarget_root_or_nest_envelopes() {
        let root = uuid::Uuid::new_v4();
        assert_eq!(
            root_scoped_command(root, root, Command::Cancel),
            Some(Command::Cancel)
        );
        assert_eq!(
            root_scoped_command(root, uuid::Uuid::new_v4(), Command::Cancel),
            None
        );
        assert_eq!(root_scoped_command(root, root, Command::NewSession), None);
        assert_eq!(
            root_scoped_command(
                root,
                root,
                Command::SessionCommand {
                    session_id: root,
                    command: Box::new(Command::Cancel),
                }
            ),
            None
        );
    }

    #[test]
    fn checkpointed_append_cannot_recover_as_ready_before_reading_new_reference() {
        let state = tempfile::tempdir().unwrap();
        let store = SessionStore::new(
            state.path().to_path_buf(),
            Project::from_cwd(state.path()).unwrap(),
        );
        let (mut runtime, mut session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        let turn_id = session.create_pending_user_turn(UserMessage::new("first"));
        session.mark_user_turn_ready(turn_id).unwrap();
        append_pending_user_turn(None, &mut session, UserMessage::new("also @missing.txt"))
            .unwrap();
        runtime.persist(&session).unwrap();

        let (_, recovered) =
            SessionRuntime::start(store, StartupSessionMode::Resume(session.id())).unwrap();
        assert!(
            !recovered.has_ready_user_turn(),
            "unread references must not be provider eligible"
        );
    }

    #[tokio::test]
    async fn completed_outcomes_retry_checkpoint_without_losing_results() {
        for user_owned in [false, true] {
            let workspace = tempfile::tempdir().unwrap();
            std::fs::write(workspace.path().join("context.txt"), "original").unwrap();
            let state = tempfile::tempdir().unwrap();
            let store = SessionStore::new(
                state.path().into(),
                Project::from_cwd(workspace.path()).unwrap(),
            );
            let (mut runtime, mut session) =
                SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
            let registry = crate::agent::projection::test_registry_at(workspace.path());
            let (tx, mut rx) = mpsc::channel(64);
            let mut scheduler = Scheduler::new();
            let mut materialization = None;
            let mut allow = false;
            if user_owned {
                enqueue_user_message(
                    None,
                    &mut session,
                    &mut runtime,
                    &tx,
                    &mut scheduler,
                    &mut materialization,
                    &registry,
                    &ToolLimits::default(),
                    &mut allow,
                    uuid::Uuid::new_v4(),
                    UserMessage::new("read @context.txt"),
                )
                .await
                .unwrap();
            } else {
                session.start_assistant_turn();
                let arguments = serde_json::json!({"path":"context.txt"});
                let id = session
                    .append_provider_tool_call("p", "c", "read", arguments.to_string())
                    .unwrap();
                scheduler.admit(ToolInvocation::registered(
                    0,
                    id,
                    registry.lookup("read", &arguments, "code").unwrap(),
                    arguments,
                ));
            }
            let finished = loop {
                let event = scheduler.next_event().await;
                if matches!(event, Some(SchedulerEvent::Finished { .. })) {
                    break event;
                }
                handle_scheduler_event(
                    &mut session,
                    &mut runtime,
                    &tx,
                    &mut scheduler,
                    &mut materialization,
                    &mut allow,
                    event,
                    true,
                )
                .await
                .unwrap();
            };
            let expected = match &finished {
                Some(SchedulerEvent::Finished { result, .. }) => result.clone(),
                _ => unreachable!(),
            };
            while rx.try_recv().is_ok() {}
            let session_id = session.id();
            let directory = store
                .session_path(session_id)
                .parent()
                .unwrap()
                .to_path_buf();
            let backup = directory.with_extension("backup");
            std::fs::rename(&directory, &backup).unwrap();
            std::fs::write(&directory, "block checkpoint").unwrap();
            let handle = tokio::spawn(async move {
                let result = handle_scheduler_event(
                    &mut session,
                    &mut runtime,
                    &tx,
                    &mut scheduler,
                    &mut materialization,
                    &mut allow,
                    finished,
                    true,
                )
                .await;
                (result, session)
            });
            assert!(matches!(rx.recv().await, Some(AgentEvent::Error(_))));
            tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
            let retained = !handle.is_finished();
            assert!(
                rx.try_recv().is_err(),
                "no repeated errors or success snapshot before commit"
            );
            // A retry must save the captured result, never execute the read again.
            std::fs::write(workspace.path().join("context.txt"), "changed").unwrap();
            std::fs::remove_file(&directory).unwrap();
            std::fs::rename(&backup, &directory).unwrap();
            let (result, session) = tokio::time::timeout(std::time::Duration::from_secs(3), handle)
                .await
                .unwrap()
                .unwrap();
            assert!(retained, "completion was discarded on checkpoint failure");
            result.unwrap();
            let stored = store.read(session_id).unwrap().session;
            assert_eq!(stored.turns(), session.turns());
            let actual = match &stored.turns()[0] {
                Turn::User(user) => user.tool_items()[0].result().unwrap(),
                Turn::Assistant(assistant) => assistant
                    .items
                    .iter()
                    .find_map(|item| match item {
                        crate::agent::types::Item::Tool(tool) => tool.result(),
                        _ => None,
                    })
                    .unwrap(),
                _ => unreachable!(),
            };
            assert_eq!(actual, &expected);
        }
    }

    #[tokio::test]
    async fn failed_running_checkpoint_never_releases_the_registered_execution_gate() {
        let workspace = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let store = SessionStore::new(
            state.path().into(),
            Project::from_cwd(workspace.path()).unwrap(),
        );
        let (mut runtime, mut session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        session.start_assistant_turn();
        let arguments = serde_json::json!({"path":"marker", "content":"executed"});
        let id = session
            .append_provider_tool_call("p", "c", "write", arguments.to_string())
            .unwrap();
        let registry = crate::agent::projection::test_registry_at(workspace.path());
        let mut scheduler = Scheduler::new();
        scheduler.admit(ToolInvocation::registered(
            0,
            id,
            registry.lookup("write", &arguments, "code").unwrap(),
            arguments,
        ));
        let (tx, _rx) = mpsc::channel(64);
        let mut materialization = None;
        let mut allow = false;
        let prepared = scheduler.next_event().await;
        assert!(matches!(prepared, Some(SchedulerEvent::Prepared { .. })));
        handle_scheduler_event(
            &mut session,
            &mut runtime,
            &tx,
            &mut scheduler,
            &mut materialization,
            &mut allow,
            prepared,
            true,
        )
        .await
        .unwrap();
        let started = scheduler.next_event().await;
        assert!(matches!(started, Some(SchedulerEvent::Started { .. })));
        let directory = store
            .session_path(session.id())
            .parent()
            .unwrap()
            .to_path_buf();
        let backup = directory.with_extension("backup");
        std::fs::rename(&directory, &backup).unwrap();
        std::fs::write(&directory, "block checkpoint").unwrap();
        assert!(
            handle_scheduler_event(
                &mut session,
                &mut runtime,
                &tx,
                &mut scheduler,
                &mut materialization,
                &mut allow,
                started,
                true
            )
            .await
            .is_err()
        );
        scheduler.cancel();
        while let Some(event) = scheduler.next_event().await {
            if let SchedulerEvent::Finished { result, .. } = event {
                assert_eq!(result.status, crate::tool::ToolStatus::Cancelled);
            }
        }
        assert!(!workspace.path().join("marker").exists());
        std::fs::remove_file(&directory).unwrap();
        std::fs::rename(&backup, &directory).unwrap();
        assert_eq!(
            store
                .read(session.id())
                .unwrap()
                .session
                .tool_item_status(id),
            Some(ToolItemStatus::Pending)
        );
    }

    #[tokio::test]
    async fn agent_mentions_enqueue_without_materialization_and_force_colliding_file_reads() {
        let workspace = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        std::fs::write(workspace.path().join("general"), "file contents").unwrap();
        let store = SessionStore::new(
            state.path().to_path_buf(),
            Project::from_cwd(workspace.path()).unwrap(),
        );
        let (mut runtime, mut session) =
            SessionRuntime::start(store, StartupSessionMode::New).unwrap();
        let (tx, _rx) = mpsc::channel(128);
        let mut scheduler = Scheduler::new();
        let mut coordinator = None;
        let mut allow = false;
        let catalog = AgentCatalog::default();
        let registry = crate::agent::projection::test_registry_at(workspace.path());
        enqueue_user_message(
            Some(&catalog),
            &mut session,
            &mut runtime,
            &tx,
            &mut scheduler,
            &mut coordinator,
            &registry,
            &ToolLimits::default(),
            &mut allow,
            uuid::Uuid::new_v4(),
            UserMessage::new("Ask @general to inspect this"),
        )
        .await
        .unwrap();
        assert!(
            coordinator.is_none(),
            "agent-only text must not enter file materialization"
        );
        assert!(scheduler.is_idle());
        let Turn::User(user) = &session.turns()[0] else {
            unreachable!()
        };
        assert_eq!(user.items[0].text, "Ask @general to inspect this");
        assert_eq!(user.status(), UserTurnStatus::Ready);
        enqueue_user_message(
            Some(&catalog),
            &mut session,
            &mut runtime,
            &tx,
            &mut scheduler,
            &mut coordinator,
            &registry,
            &ToolLimits::default(),
            &mut allow,
            uuid::Uuid::new_v4(),
            UserMessage::new("also @./general"),
        )
        .await
        .unwrap();
        assert!(
            !scheduler.is_idle(),
            "explicit ./ must still schedule the colliding file"
        );
    }

    #[tokio::test]
    async fn activated_pending_references_keep_accumulating_while_reads_are_running() {
        let workspace = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        std::fs::write(workspace.path().join("first.txt"), "first").unwrap();
        std::fs::write(workspace.path().join("second.txt"), "second").unwrap();
        let store = SessionStore::new(
            state.path().to_path_buf(),
            Project::from_cwd(workspace.path()).unwrap(),
        );
        let (mut runtime, mut session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        let turn_id = session.create_pending_user_turn(UserMessage::new("@first.txt"));
        runtime.persist(&session).unwrap();
        let (mut runtime, mut session) =
            SessionRuntime::start(store, StartupSessionMode::Resume(session.id())).unwrap();
        assert_eq!(session.open_accumulation_turn_id(), None);
        let (tx, _rx) = mpsc::channel(128);
        let mut scheduler = Scheduler::new();
        let mut coordinator = None;
        let mut allow = false;
        prepare_activated_session(
            None,
            &mut session,
            &mut runtime,
            &tx,
            &mut scheduler,
            &mut coordinator,
            &crate::agent::projection::test_registry_at(workspace.path()),
            &ToolLimits::default(),
            &mut allow,
        )
        .await
        .unwrap();
        // Start the recovered read, but enqueue more input before consuming completion.
        let event = scheduler.next_event().await;
        handle_scheduler_event(
            &mut session,
            &mut runtime,
            &tx,
            &mut scheduler,
            &mut coordinator,
            &mut allow,
            event,
            true,
        )
        .await
        .unwrap();
        enqueue_user_message(
            None,
            &mut session,
            &mut runtime,
            &tx,
            &mut scheduler,
            &mut coordinator,
            &crate::agent::projection::test_registry_at(workspace.path()),
            &ToolLimits::default(),
            &mut allow,
            uuid::Uuid::new_v4(),
            UserMessage::new("also @second.txt"),
        )
        .await
        .unwrap();
        while !scheduler.is_idle() {
            let event = scheduler.next_event().await;
            handle_scheduler_event(
                &mut session,
                &mut runtime,
                &tx,
                &mut scheduler,
                &mut coordinator,
                &mut allow,
                event,
                true,
            )
            .await
            .unwrap();
        }
        assert_eq!(session.turns().len(), 1);
        let Turn::User(user) = &session.turns()[0] else {
            unreachable!()
        };
        assert_eq!(user.id, turn_id);
        assert_eq!(user.status(), UserTurnStatus::Ready);
        assert_eq!(user.items.len(), 2);
        assert_eq!(user.tool_items().len(), 2);
        assert!(session.validate().is_ok());
    }

    #[tokio::test]
    async fn file_hashes_round_trip_and_deduplicate_actual_reads_across_turns() {
        let workspace = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let store = SessionStore::new(
            state.path().to_path_buf(),
            Project::from_cwd(workspace.path()).unwrap(),
        );
        let (mut runtime, mut session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        let (tx, _rx) = mpsc::channel(128);
        let mut scheduler = Scheduler::new();
        let mut coordinator = None;
        let mut allow = false;
        for (text, expected_outputs) in [("first", 1), ("first", 1), ("second", 2), ("first", 3)] {
            std::fs::write(workspace.path().join("context.txt"), text).unwrap();
            enqueue_user_message(
                None,
                &mut session,
                &mut runtime,
                &tx,
                &mut scheduler,
                &mut coordinator,
                &crate::agent::projection::test_registry_at(workspace.path()),
                &ToolLimits::default(),
                &mut allow,
                uuid::Uuid::new_v4(),
                UserMessage::new("read @context.txt @./context.txt"),
            )
            .await
            .unwrap();
            while !scheduler.is_idle() {
                let event = scheduler.next_event().await;
                handle_scheduler_event(
                    &mut session,
                    &mut runtime,
                    &tx,
                    &mut scheduler,
                    &mut coordinator,
                    &mut allow,
                    event,
                    true,
                )
                .await
                .unwrap();
            }
            let batch = session.select_ready_user_turns();
            session.mark_submitting_user_turns_done(&batch).unwrap();
            let Turn::User(user) = session.turns().last().unwrap() else {
                panic!("missing user turn")
            };
            assert_eq!(user.tool_items().len(), 1);
            use sha2::Digest;
            assert_eq!(
                user.tool_items()[0].source_sha256,
                Some(format!("{:x}", sha2::Sha256::digest(text.as_bytes())))
            );
            let prompt = crate::agent::projection::prompt_turns_for_pending_call(&session);
            assert_eq!(
                prompt
                    .iter()
                    .filter(|turn| matches!(
                        turn,
                        crate::agent::projection::PromptTurn::ToolOutput { .. }
                    ))
                    .count(),
                expected_outputs
            );
            runtime.persist(&session).unwrap();
        }
        std::fs::write(
            workspace.path().join("context.txt"),
            "changed after all submissions",
        )
        .unwrap();
        let (_, replay) =
            SessionRuntime::start(store, StartupSessionMode::Resume(session.id())).unwrap();
        assert_eq!(
            crate::agent::projection::prompt_turns_for_pending_call(&session),
            crate::agent::projection::prompt_turns_for_pending_call(&replay)
        );
    }

    #[tokio::test]
    async fn rejected_text_survives_receiver_closure_after_acceptance() {
        let workspace = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let store = SessionStore::new(
            state.path().to_path_buf(),
            Project::from_cwd(workspace.path()).unwrap(),
        );
        let (mut runtime, mut session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        let (tx, mut rx) = mpsc::channel(1);
        let mut scheduler = Scheduler::new();
        let mut coordinator = None;
        let mut allow = false;
        let limits = ToolLimits::default();
        let registry = crate::agent::projection::test_registry_at(workspace.path());
        let submission = enqueue_user_message(
            None,
            &mut session,
            &mut runtime,
            &tx,
            &mut scheduler,
            &mut coordinator,
            &registry,
            &limits,
            &mut allow,
            uuid::Uuid::new_v4(),
            UserMessage::new("keep @../invalid.txt"),
        );
        let (result, ()) = tokio::join!(submission, async move {
            assert!(matches!(
                rx.recv().await,
                Some(AgentEvent::SubmissionAccepted { .. })
            ));
            drop(rx);
        });
        assert!(!result.unwrap());
        assert!(session.turns().is_empty());
        let (_, recovered) =
            SessionRuntime::start(store, StartupSessionMode::Resume(session.id())).unwrap();
        assert_eq!(
            recovered.pending_restorations()[0].items,
            ["keep @../invalid.txt"]
        );
    }

    #[tokio::test]
    async fn oversized_input_is_rejected_without_mutation_and_agent_can_continue() {
        let workspace = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let store = SessionStore::new(
            state.path().to_path_buf(),
            Project::from_cwd(workspace.path()).unwrap(),
        );
        let (mut runtime, mut session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        runtime.persist(&session).unwrap();
        let before = serde_json::to_value(&session).unwrap();
        let (tx, mut rx) = mpsc::channel(16);
        let mut scheduler = Scheduler::new();
        let mut coordinator = None;
        let mut allow = false;
        let registry = crate::agent::projection::test_registry_at(workspace.path());
        for count in [32_001, 32_000] {
            let id = uuid::Uuid::new_v4();
            assert!(
                enqueue_user_message(
                    None,
                    &mut session,
                    &mut runtime,
                    &tx,
                    &mut scheduler,
                    &mut coordinator,
                    &registry,
                    &ToolLimits::default(),
                    &mut allow,
                    id,
                    UserMessage::new("é".repeat(count))
                )
                .await
                .unwrap()
            );
            let event = rx.recv().await.unwrap();
            if count > 32_000 {
                assert!(
                    matches!(event, AgentEvent::SubmissionFailed { submission_id, .. } if submission_id == id)
                );
                assert_eq!(serde_json::to_value(&session).unwrap(), before);
                assert!(rx.try_recv().is_err());
                assert!(store.read(session.id()).unwrap().session.turns().is_empty());
            } else {
                assert!(
                    matches!(event, AgentEvent::SubmissionAccepted { submission_id } if submission_id == id)
                );
                assert_eq!(session.turns().len(), 1);
            }
        }
    }

    #[tokio::test]
    async fn accepted_stream_failure_preserves_next_turn_reads_for_submission() {
        for event in [
            None,
            Some(ProviderEvent::Error(
                crate::provider::types::ProviderError::Network {
                    message: "connection lost".into(),
                    retryable: true,
                },
            )),
        ] {
            let workspace = tempfile::tempdir().unwrap();
            std::fs::write(workspace.path().join("next.txt"), "next context").unwrap();
            let state = tempfile::tempdir().unwrap();
            let store = SessionStore::new(
                state.path().to_path_buf(),
                Project::from_cwd(workspace.path()).unwrap(),
            );
            let (mut runtime, mut session) =
                SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
            let first = session.create_pending_user_turn(UserMessage::new("first"));
            session.mark_user_turn_ready(first).unwrap();
            let selected = session.select_ready_user_turns();
            session.mark_submitting_user_turns_done(&selected).unwrap();
            session.start_assistant_turn();
            session.append_response_text("partial response");
            let shell_id = session
                .append_provider_tool_call("shell", "call_shell", "shell", r#"{"command":"pwd"}"#)
                .unwrap();
            session
                .prepare_provider_tool(
                    shell_id,
                    crate::tool::GateRequest {
                        arguments: serde_json::from_str(
                            session.provider_tool_item(shell_id).unwrap().input(),
                        )
                        .unwrap(),
                        approval: Some(crate::tool::ToolApproval {
                            title: "Run shell command".into(),
                            details: serde_json::json!({}),
                        }),
                        exclusive_resource: None,
                    },
                )
                .unwrap();
            let (tx, _rx) = mpsc::channel(64);
            let mut scheduler = Scheduler::new();
            let mut materialization = None;
            let mut allow = false;
            enqueue_user_message(
                None,
                &mut session,
                &mut runtime,
                &tx,
                &mut scheduler,
                &mut materialization,
                &crate::agent::projection::test_registry_at(workspace.path()),
                &ToolLimits::default(),
                &mut allow,
                uuid::Uuid::new_v4(),
                UserMessage::new("next @next.txt"),
            )
            .await
            .unwrap();
            // The queued Started event has not been acknowledged: failure deterministically
            // occurs before any file read executes, without timing sleeps.
            let mut calls = ToolCallAssembly::new(
                Arc::new(crate::agent::projection::test_registry()),
                vec!["read".into()],
                ToolLimits::default(),
                0,
            );
            let mut interrupt_after = false;
            handle_stream_event(
                &mut session,
                &mut runtime,
                event,
                &tx,
                &mut allow,
                &mut calls,
                &mut scheduler,
                &mut materialization,
                &mut interrupt_after,
            )
            .await
            .unwrap();
            assert_eq!(
                session.tool_item_status(shell_id),
                Some(ToolItemStatus::Cancelled)
            );
            assert!(matches!(
                session
                    .provider_tool_item(shell_id)
                    .unwrap()
                    .result()
                    .unwrap()
                    .status,
                crate::tool::ToolStatus::Cancelled
            ));
            assert!(
                materialization.is_some(),
                "provider failure must not detach user preparation"
            );
            while !scheduler.is_idle() {
                let event = scheduler.next_event().await;
                handle_scheduler_event(
                    &mut session,
                    &mut runtime,
                    &tx,
                    &mut scheduler,
                    &mut materialization,
                    &mut allow,
                    event,
                    true,
                )
                .await
                .unwrap();
            }
            assert!(allow && can_start_provider_call(&session));
            assert!(
                matches!(&session.turns()[1], Turn::Assistant(turn) if turn.status() == crate::agent::types::TurnStatus::Interrupted)
            );
            let batch = session.select_ready_user_turns();
            assert_eq!(batch.len(), 1);
            let prompt = crate::agent::projection::prompt_turns_for_pending_call(&session);
            assert!(prompt.iter().any(|turn| matches!(turn, crate::agent::projection::PromptTurn::ToolOutput {output, ..} if output.contains("next context"))));
            assert_eq!(
                store
                    .read(session.id())
                    .unwrap()
                    .session
                    .turns()
                    .last()
                    .and_then(|turn| match turn {
                        Turn::User(user) => Some(user.status()),
                        _ => None,
                    }),
                Some(UserTurnStatus::Ready)
            );
        }
    }

    #[tokio::test]
    async fn drained_materialization_ignores_late_success_and_preserves_durable_text() {
        let workspace = tempfile::tempdir().unwrap();
        std::fs::write(workspace.path().join("context.txt"), "context").unwrap();
        let state = tempfile::tempdir().unwrap();
        let store = SessionStore::new(
            state.path().to_path_buf(),
            Project::from_cwd(workspace.path()).unwrap(),
        );
        let (mut runtime, mut session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        let (event_tx, _event_rx) = mpsc::channel(64);
        let mut scheduler = Scheduler::new();
        let mut materialization = None;
        let mut allow_startup = false;
        enqueue_user_message(
            None,
            &mut session,
            &mut runtime,
            &event_tx,
            &mut scheduler,
            &mut materialization,
            &crate::agent::projection::test_registry_at(workspace.path()),
            &ToolLimits::default(),
            &mut allow_startup,
            uuid::Uuid::new_v4(),
            UserMessage::new("read @context.txt"),
        )
        .await
        .unwrap();
        let Some(SchedulerEvent::Started { item_id, .. }) = (loop {
            let event = scheduler.next_event().await;
            if !matches!(event, Some(SchedulerEvent::Prepared { .. })) {
                break event;
            }
        }) else {
            panic!("expected read start")
        };
        assert!(scheduler.acknowledge_started(item_id));
        let late_success = scheduler.next_event().await;
        assert!(matches!(
            &late_success,
            Some(SchedulerEvent::Finished {
                result: crate::tool::ToolResult {
                    status: crate::tool::ToolStatus::Completed,
                    ..
                },
                ..
            })
        ));
        cancel_and_drain_scheduler(
            &mut session,
            &mut runtime,
            &event_tx,
            &mut scheduler,
            &mut materialization,
            &mut allow_startup,
        )
        .await
        .unwrap();
        handle_scheduler_event(
            &mut session,
            &mut runtime,
            &event_tx,
            &mut scheduler,
            &mut materialization,
            &mut allow_startup,
            late_success,
            true,
        )
        .await
        .unwrap();
        let Turn::User(user) = &session.turns()[0] else {
            panic!("expected user")
        };
        assert_eq!(user.status(), UserTurnStatus::Materializing);
        assert!(user.tool_items().is_empty());
        assert_eq!(
            store.read(session.id()).unwrap().session.turns(),
            session.turns()
        );
    }
    fn shell_assembly(allowed_tool_names: Vec<String>, limits: ToolLimits) -> ToolCallAssembly {
        ToolCallAssembly::new(
            Arc::new(crate::agent::projection::test_registry()),
            allowed_tool_names,
            limits,
            0,
        )
    }

    fn shell_error(session: &Session, item_id: ItemId) -> serde_json::Value {
        serde_json::to_value(
            session
                .provider_tool_item(item_id)
                .unwrap()
                .result()
                .unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn correlated_shell_protocol_failures_persist_structured_errors() {
        let mut session = Session::default();
        session.start_assistant_turn();
        let mut assembly = shell_assembly(vec!["shell".to_string()], ToolLimits::default());

        assembly
            .start(
                &mut session,
                "invalid".to_string(),
                "call_invalid".to_string(),
                "shell".to_string(),
            )
            .unwrap();
        let invalid_id = *assembly.item_ids.get("invalid").unwrap();
        assembly
            .complete(&mut session, "invalid", "{}".to_string())
            .unwrap();

        assembly
            .start(
                &mut session,
                "incomplete".to_string(),
                "call_incomplete".to_string(),
                "shell".to_string(),
            )
            .unwrap();
        let incomplete_id = *assembly.item_ids.get("incomplete").unwrap();
        assembly.fail_incomplete(&mut session);

        assembly
            .start(
                &mut session,
                "duplicate".to_string(),
                "call_duplicate".to_string(),
                "shell".to_string(),
            )
            .unwrap();
        let duplicate_id = *assembly.item_ids.get("duplicate").unwrap();
        assert!(
            assembly
                .start(
                    &mut session,
                    "duplicate".to_string(),
                    "call_duplicate".to_string(),
                    "shell".to_string(),
                )
                .is_err()
        );

        for item_id in [invalid_id, incomplete_id, duplicate_id] {
            assert_eq!(
                session.tool_item_status(item_id),
                Some(ToolItemStatus::Failed)
            );
            assert_eq!(shell_error(&session, item_id)["status"], "failed");
        }
    }

    #[test]
    fn oversized_and_ineligible_shell_calls_persist_structured_errors() {
        let mut session = Session::default();
        session.start_assistant_turn();
        let mut oversized = shell_assembly(
            vec!["shell".to_string()],
            ToolLimits {
                arguments_bytes: 1,
                ..ToolLimits::default()
            },
        );
        oversized
            .start(
                &mut session,
                "oversized".to_string(),
                "call_oversized".to_string(),
                "shell".to_string(),
            )
            .unwrap();
        let oversized_id = *oversized.item_ids.get("oversized").unwrap();
        oversized
            .append_delta(&mut session, "oversized", "xx".to_string())
            .unwrap();

        let mut ineligible = shell_assembly(Vec::new(), ToolLimits::default());
        ineligible
            .start(
                &mut session,
                "ineligible".to_string(),
                "call_ineligible".to_string(),
                "shell".to_string(),
            )
            .unwrap();
        let ineligible_id = *ineligible.item_ids.get("ineligible").unwrap();
        ineligible
            .complete(
                &mut session,
                "ineligible",
                r#"{"command":"pwd"}"#.to_string(),
            )
            .unwrap();

        for item_id in [oversized_id, ineligible_id] {
            assert_eq!(
                session.tool_item_status(item_id),
                Some(ToolItemStatus::Failed)
            );
            assert_eq!(shell_error(&session, item_id)["status"], "failed");
        }
    }
    #[tokio::test]
    async fn shell_settlement_does_not_interrupt_for_materializing_user_input() {
        let state = tempfile::tempdir().unwrap();
        let store = SessionStore::new(
            state.path().to_path_buf(),
            Project::from_cwd(state.path()).unwrap(),
        );
        let (mut runtime, mut session) =
            SessionRuntime::start(store, StartupSessionMode::New).unwrap();
        session.start_assistant_turn();
        let tool_id = session
            .append_provider_tool_call("shell", "call_shell", "shell", r#"{"command":"pwd"}"#)
            .unwrap();
        session
            .prepare_provider_tool(
                tool_id,
                crate::tool::GateRequest {
                    arguments: serde_json::from_str(
                        session.provider_tool_item(tool_id).unwrap().input(),
                    )
                    .unwrap(),
                    approval: Some(crate::tool::ToolApproval {
                        title: "Run shell command".into(),
                        details: serde_json::json!({}),
                    }),
                    exclusive_resource: None,
                },
            )
            .unwrap();
        session.approve_provider_tool(tool_id).unwrap();
        session.start_provider_tool_item(tool_id).unwrap();
        session.await_tool_response();
        let user_id = session.create_pending_user_turn(UserMessage::new("@context.txt"));
        session.start_user_turn_materialization(user_id).unwrap();
        let (tx, _rx) = mpsc::channel(16);
        let mut scheduler = Scheduler::new();
        let mut materialization = None;
        let mut allow = false;
        let result = ShellResult::completed("workspace", "", Some(0), None, false, false, false);
        handle_scheduler_event(
            &mut session,
            &mut runtime,
            &tx,
            &mut scheduler,
            &mut materialization,
            &mut allow,
            Some(SchedulerEvent::Finished {
                sequence: 0,
                item_id: tool_id,
                result: crate::tool::ToolResult::from_execution(
                    crate::agent::tools::shell::shell_execution_result(result),
                    true,
                ),
                work: crate::tool::SchedulerWork::ProviderTool,
            }),
            true,
        )
        .await
        .unwrap();
        assert_eq!(
            session.tool_item_status(tool_id),
            Some(ToolItemStatus::Completed)
        );
        assert!(session.has_active_assistant_turn());
        assert!(!session.has_ready_user_turn());
        assert!(
            matches!(&session.turns()[1], Turn::User(user) if user.status() == UserTurnStatus::Materializing)
        );
    }
    #[tokio::test]
    async fn cancellation_and_session_changes_preserve_reads_and_revoke_shell_approval() {
        for action in ["cancel", "new", "switch"] {
            let workspace = tempfile::tempdir().unwrap();
            std::fs::write(workspace.path().join("context.txt"), "context").unwrap();
            let state = tempfile::tempdir().unwrap();
            let store = SessionStore::new(
                state.path().to_path_buf(),
                Project::from_cwd(workspace.path()).unwrap(),
            );
            let (mut target_runtime, target) =
                SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
            target_runtime.persist(&target).unwrap();
            let (mut runtime, mut session) =
                SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
            let session_id = session.id();
            let first = session.create_pending_user_turn(UserMessage::new("first"));
            session.mark_user_turn_ready(first).unwrap();
            let selected = session.select_ready_user_turns();
            session.mark_submitting_user_turns_done(&selected).unwrap();
            session.start_assistant_turn();
            let shell_id = session
                .append_provider_tool_call("shell", "call_shell", "shell", r#"{"command":"pwd"}"#)
                .unwrap();
            session
                .prepare_provider_tool(
                    shell_id,
                    crate::tool::GateRequest {
                        arguments: serde_json::from_str(
                            session.provider_tool_item(shell_id).unwrap().input(),
                        )
                        .unwrap(),
                        approval: Some(crate::tool::ToolApproval {
                            title: "Run shell command".into(),
                            details: serde_json::json!({}),
                        }),
                        exclusive_resource: None,
                    },
                )
                .unwrap();
            session.approve_provider_tool(shell_id).unwrap();
            session.await_tool_response();
            let (tx, _rx) = mpsc::channel(128);
            let mut scheduler = Scheduler::new();
            let mut materialization = None;
            let mut allow = false;
            enqueue_user_message(
                None,
                &mut session,
                &mut runtime,
                &tx,
                &mut scheduler,
                &mut materialization,
                &crate::agent::projection::test_registry_at(workspace.path()),
                &ToolLimits::default(),
                &mut allow,
                uuid::Uuid::new_v4(),
                UserMessage::new("@context.txt"),
            )
            .await
            .unwrap();
            assert!(materialization.is_some());
            let command = match action {
                "cancel" => Command::Cancel,
                "new" => Command::NewSession,
                _ => Command::SwitchSession(target.id()),
            };
            process_idle_command(
                &mut None,
                None,
                &mut session,
                &mut runtime,
                command,
                &tx,
                &mut CallSettings::default(),
                &PromptModeRegistry::built_in(),
                &mut "code".to_string(),
                &mut allow,
                &mut scheduler,
                &mut materialization,
                &crate::agent::projection::test_registry_at(workspace.path()),
                &ToolLimits::default(),
                &mut None,
            )
            .await
            .unwrap();
            assert!(scheduler.is_idle());
            let saved = store.read(session_id).unwrap().session;
            assert_eq!(
                saved.tool_item_status(shell_id),
                Some(ToolItemStatus::Cancelled)
            );
            let (_, recovered) =
                SessionRuntime::start(store, StartupSessionMode::Resume(session_id)).unwrap();
            assert_eq!(recovered.pending_restorations()[0].items, ["@context.txt"]);
            assert!(!recovered.has_ready_user_turn());
        }
    }
}

#[cfg(test)]
mod child_tests {
    use super::*;
    use crate::agent::session_runtime::StartupSessionMode;
    use crate::agent::types::{
        AssignmentProvenance, DelegatedAssignment, DelegationMetadata, RunOutcome,
    };
    use crate::project::Project;
    use crate::provider::types::{ProviderError, StopReason};
    use crate::session_store::SessionStore;
    use std::sync::Mutex;

    struct Scripted {
        events: Mutex<Vec<Vec<ProviderEvent>>>,
        prompts: Arc<Mutex<Vec<crate::agent::projection::PromptProjection>>>,
    }
    impl Provider for Scripted {
        async fn stream(
            &self,
            _: uuid::Uuid,
            prompt: &crate::agent::projection::PromptProjection,
            _: &CallSettings,
        ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
            self.prompts.lock().unwrap().push(prompt.clone());
            Box::pin(futures::stream::iter(self.events.lock().unwrap().remove(0)))
        }
    }

    fn child_session(session: &mut Session) -> uuid::Uuid {
        let parent = uuid::Uuid::new_v4();
        session.delegation = Some(Box::new(DelegationMetadata {
            delegating_session_id: parent,
            spawn_tool_call_id: "spawn-1".into(),
            definition: "general".into(),
            color: None,
            assignment: DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "Inspect literal @secret.txt".into(),
            },
            label: "inspection".into(),
            outcome: None,
        }));
        parent
    }

    #[tokio::test]
    async fn child_assignment_runs_once_without_human_input_and_persists_outcome() {
        for (events, expected) in [
            (
                vec![],
                RunOutcome::Failed {
                    error: "provider stream ended without a terminal event".into(),
                    incomplete_response: "".into(),
                },
            ),
            (
                vec![
                    ProviderEvent::TextDelta("Unable to solve".into()),
                    ProviderEvent::Done {
                        stop_reason: StopReason::EndTurn,
                    },
                ],
                RunOutcome::Completed {
                    response: "Unable to solve".into(),
                },
            ),
            (
                vec![ProviderEvent::Error(ProviderError::Parse("bad".into()))],
                RunOutcome::Failed {
                    error: "Parse error: bad".into(),
                    incomplete_response: "".into(),
                },
            ),
            (
                vec![
                    ProviderEvent::TextDelta("partial".into()),
                    ProviderEvent::Error(ProviderError::Parse("bad".into())),
                ],
                RunOutcome::Failed {
                    error: "Parse error: bad".into(),
                    incomplete_response: "partial".into(),
                },
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let store = SessionStore::new(
                dir.path().to_path_buf(),
                Project::from_cwd(dir.path()).unwrap(),
            );
            let (mut runtime, mut session) =
                SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
            let parent = child_session(&mut session);
            runtime.persist(&session).unwrap();
            let id = session.id();
            let prompts = Arc::new(Mutex::new(Vec::new()));
            let provider = Scripted {
                events: Mutex::new(vec![events]),
                prompts: prompts.clone(),
            };
            let (_cmd, rx) = mpsc::unbounded_channel();
            let (tx, mut events) = mpsc::channel(64);
            let drain = tokio::spawn(async move { while events.recv().await.is_some() {} });
            let mode = PromptModeRegistry::built_in().get("code").unwrap().clone();
            let settings = crate::agent::definitions::ChildSettings {
                provider: "test".into(),
                call_settings: CallSettings::default(),
                mode,
                instructions: InstructionSet::default(),
                tools: ToolRegistry::default(),
            };
            let final_session = tokio::time::timeout(
                std::time::Duration::from_secs(2),
                child_task(
                    rx,
                    tx,
                    provider,
                    session,
                    runtime,
                    settings,
                    ToolLimits::default(),
                    crate::tool::SharedAdmission::new(NonZeroUsize::new(2).unwrap()),
                ),
            )
            .await
            .expect("child should terminate")
            .unwrap();
            drain.await.unwrap();
            assert_eq!(
                final_session.delegation().unwrap().outcome.as_ref(),
                Some(&expected)
            );
            assert_eq!(
                store
                    .read_child(parent, id)
                    .unwrap()
                    .session
                    .delegation()
                    .unwrap()
                    .outcome
                    .as_ref(),
                Some(&expected)
            );
            assert!(
                final_session
                    .turns()
                    .iter()
                    .all(|turn| !matches!(turn, Turn::User(_)))
            );
            let prompts = prompts.lock().unwrap();
            assert_eq!(prompts.len(), 1);
            assert_eq!(prompts[0].turns().len(), 1);
            assert!(
                matches!(&prompts[0].turns()[0], crate::agent::projection::PromptTurn::User {content} if content.contains("Delegating assistant") && content.contains("@secret.txt"))
            );
            assert!(
                !prompts[0]
                    .system_context()
                    .rendered()
                    .contains("@secret.txt")
            );
        }
    }
    fn child_settings(tools: ToolRegistry) -> crate::agent::definitions::ChildSettings {
        crate::agent::definitions::ChildSettings {
            provider: "test".into(),
            call_settings: CallSettings::default(),
            mode: PromptModeRegistry::built_in().get("code").unwrap().clone(),
            instructions: InstructionSet::default(),
            tools,
        }
    }

    fn tool_events(name: &str, arguments: &str) -> Vec<ProviderEvent> {
        vec![
            ProviderEvent::TextDelta("working".into()),
            ProviderEvent::ToolCallStarted {
                item_id: "tool-1".into(),
                call_id: "call-1".into(),
                name: name.into(),
            },
            ProviderEvent::ToolCallArgumentsDone {
                item_id: "tool-1".into(),
                arguments: arguments.into(),
            },
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ]
    }

    #[tokio::test]
    async fn child_tools_require_approval_then_continue_assignment() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(
            dir.path().to_path_buf(),
            Project::from_cwd(dir.path()).unwrap(),
        );
        let (runtime, mut session) = SessionRuntime::start(store, StartupSessionMode::New).unwrap();
        child_session(&mut session);
        let prompts = Arc::new(Mutex::new(Vec::new()));
        let provider = Scripted {
            events: Mutex::new(vec![
                tool_events("shell", r#"{"command":"printf approved > result"}"#),
                vec![
                    ProviderEvent::TextDelta("done".into()),
                    ProviderEvent::Done {
                        stop_reason: StopReason::EndTurn,
                    },
                ],
            ]),
            prompts: prompts.clone(),
        };
        let mut registry = ToolRegistry::default();
        registry
            .register_all(crate::agent::tools::shell_tools(
                dir.path().to_path_buf(),
                PathBuf::from("/bin/sh"),
            ))
            .unwrap();
        let (commands, rx) = mpsc::unbounded_channel();
        // Attempts to inject a new human turn or widen the launch policy are ignored.
        commands
            .send(Command::Enqueue {
                submission_id: uuid::Uuid::new_v4(),
                message: UserMessage::new("injected @secret.txt"),
            })
            .unwrap();
        commands
            .send(Command::SetModel("injected-model".into()))
            .unwrap();
        commands.send(Command::NewSession).unwrap();
        let (tx, mut events) = mpsc::channel(64);
        let task = tokio::spawn(child_task(
            rx,
            tx,
            provider,
            session,
            runtime,
            child_settings(registry),
            ToolLimits::default(),
            crate::tool::SharedAdmission::new(NonZeroUsize::new(2).unwrap()),
        ));
        let mut approved = false;
        while let Some(event) =
            tokio::time::timeout(std::time::Duration::from_secs(2), events.recv())
                .await
                .unwrap()
        {
            if let AgentEvent::ApprovalBatch(Some(batch)) = event
                && !approved
            {
                assert!(!dir.path().join("result").exists());
                assert_eq!(batch.calls.len(), 1);
                commands
                    .send(Command::ToolApproval {
                        tool_item_id: batch.calls[0].tool_item_id,
                        approved: true,
                    })
                    .unwrap();
                commands.send(Command::ExecuteApprovedTools).unwrap();
                approved = true;
            }
        }
        let session = task.await.unwrap().unwrap();
        assert!(approved);
        assert!(matches!(
            session.delegation().unwrap().outcome,
            Some(RunOutcome::Completed { .. })
        ));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("result")).unwrap(),
            "approved"
        );
        assert!(
            session
                .turns()
                .iter()
                .all(|turn| matches!(turn, Turn::Assistant(_)))
        );
        let prompts = prompts.lock().unwrap();
        assert_eq!(prompts.len(), 2);
        assert!(prompts[1].turns().iter().any(|turn| matches!(
            turn,
            crate::agent::projection::PromptTurn::ToolOutput { .. }
        )));
        assert!(!format!("{:?}", prompts[1]).contains("injected"));
    }

    #[tokio::test]
    async fn child_cancellation_drains_committing_tool_before_terminal_outcome() {
        struct CommittingTool {
            definition: crate::tool::ToolDefinition,
            entered: Arc<tokio::sync::Notify>,
            release: Arc<tokio::sync::Notify>,
        }
        #[async_trait::async_trait]
        impl crate::tool::Tool for CommittingTool {
            fn definition(&self) -> &crate::tool::ToolDefinition {
                &self.definition
            }
            async fn execute(
                &self,
                args: serde_json::Value,
                mut context: crate::tool::ToolContext,
            ) -> Result<crate::tool::ToolOutput, crate::tool::ToolError> {
                context
                    .permission(crate::tool::GateRequest::new(args))
                    .await?;
                context.cancellation.begin_commit()?;
                self.entered.notify_one();
                self.release.notified().await;
                Ok("durably committed".into())
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(
            dir.path().to_path_buf(),
            Project::from_cwd(dir.path()).unwrap(),
        );
        let (runtime, mut session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        let parent = child_session(&mut session);
        let id = session.id();
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let mut registry = ToolRegistry::default();
        registry
            .register_all(vec![Arc::new(CommittingTool {
                definition: crate::tool::ToolDefinition {
                    name: "commit".into(),
                    description: "test".into(),
                    parameters: serde_json::json!({"type":"object"}),
                    eligibility: crate::tool::ToolEligibility::AllModes,
                    scope: crate::tool::ToolScope::AllSessions,
                },
                entered: entered.clone(),
                release: release.clone(),
            }) as Arc<dyn crate::tool::Tool>])
            .unwrap();
        let provider = Scripted {
            events: Mutex::new(vec![tool_events("commit", "{}")]),
            prompts: Arc::new(Mutex::new(Vec::new())),
        };
        let (commands, rx) = mpsc::unbounded_channel();
        let (tx, mut events) = mpsc::channel(64);
        let drain = tokio::spawn(async move { while events.recv().await.is_some() {} });
        let task = tokio::spawn(child_task(
            rx,
            tx,
            provider,
            session,
            runtime,
            child_settings(registry),
            ToolLimits::default(),
            crate::tool::SharedAdmission::new(NonZeroUsize::new(2).unwrap()),
        ));
        tokio::time::timeout(std::time::Duration::from_secs(2), entered.notified())
            .await
            .unwrap();
        commands.send(Command::Cancel).unwrap();
        assert!(!task.is_finished());
        assert!(
            store
                .read_child(parent, id)
                .unwrap()
                .session
                .delegation()
                .unwrap()
                .outcome
                .is_none()
        );
        release.notify_one();
        let session = tokio::time::timeout(std::time::Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        drain.await.unwrap();
        assert_eq!(
            session.delegation().unwrap().outcome,
            Some(RunOutcome::Cancelled {
                incomplete_response: "working".into()
            })
        );
        let Turn::Assistant(turn) = &session.turns()[0] else {
            panic!("assistant")
        };
        assert!(turn.items.iter().any(|item| matches!(item, crate::agent::types::Item::Tool(tool) if tool.status() == ToolItemStatus::Completed)));
    }
    #[tokio::test]
    async fn child_cancel_during_startup_or_stream_is_terminal() {
        struct WaitingProvider {
            started: Arc<tokio::sync::Notify>,
            startup: bool,
        }
        impl Provider for WaitingProvider {
            async fn stream(
                &self,
                _: uuid::Uuid,
                _: &crate::agent::projection::PromptProjection,
                _: &CallSettings,
            ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
                if self.startup {
                    self.started.notify_one();
                    futures::future::pending::<()>().await;
                }
                Box::pin(
                    futures::stream::once(futures::future::ready(ProviderEvent::TextDelta(
                        "partial".into(),
                    )))
                    .chain(futures::stream::pending()),
                )
            }
        }
        for startup in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let store = SessionStore::new(
                dir.path().to_path_buf(),
                Project::from_cwd(dir.path()).unwrap(),
            );
            let (runtime, mut session) =
                SessionRuntime::start(store, StartupSessionMode::New).unwrap();
            child_session(&mut session);
            let started = Arc::new(tokio::sync::Notify::new());
            let (commands, rx) = mpsc::unbounded_channel();
            let (tx, mut events) = mpsc::channel(64);
            let seen_text = started.clone();
            let drain = tokio::spawn(async move {
                while let Some(event) = events.recv().await {
                    if let AgentEvent::SessionSnapshot(session) = event
                        && child_response(&session, false) == "partial"
                    {
                        seen_text.notify_one();
                    }
                }
            });
            let task = tokio::spawn(child_task(
                rx,
                tx,
                WaitingProvider {
                    started: started.clone(),
                    startup,
                },
                session,
                runtime,
                child_settings(ToolRegistry::default()),
                ToolLimits::default(),
                crate::tool::SharedAdmission::new(NonZeroUsize::new(1).unwrap()),
            ));
            tokio::time::timeout(std::time::Duration::from_secs(2), started.notified())
                .await
                .unwrap();
            commands.send(Command::Cancel).unwrap();
            let final_session = tokio::time::timeout(std::time::Duration::from_secs(2), task)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            drain.await.unwrap();
            assert_eq!(
                final_session.delegation().unwrap().outcome,
                Some(RunOutcome::Cancelled {
                    incomplete_response: if startup { "" } else { "partial" }.into()
                })
            );
        }
    }

    #[tokio::test]
    async fn recovered_child_cannot_restart() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(
            dir.path().to_path_buf(),
            Project::from_cwd(dir.path()).unwrap(),
        );
        let (runtime, mut session) = SessionRuntime::start(store, StartupSessionMode::New).unwrap();
        child_session(&mut session);
        session.delegation_mut().unwrap().outcome = Some(RunOutcome::Interrupted {
            incomplete_response: "old".into(),
        });
        let (_commands, rx) = mpsc::unbounded_channel();
        let (tx, _events) = mpsc::channel(64);
        let prompts = Arc::new(Mutex::new(Vec::new()));
        let provider = Scripted {
            events: Mutex::new(Vec::new()),
            prompts: prompts.clone(),
        };
        assert!(
            child_task(
                rx,
                tx,
                provider,
                session,
                runtime,
                child_settings(ToolRegistry::default()),
                ToolLimits::default(),
                crate::tool::SharedAdmission::new(NonZeroUsize::new(1).unwrap())
            )
            .await
            .is_err()
        );
        assert!(prompts.lock().unwrap().is_empty());
    }
    #[tokio::test]
    async fn child_tool_budget_overflow_fails_without_follow_up_call() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(
            dir.path().to_path_buf(),
            Project::from_cwd(dir.path()).unwrap(),
        );
        let (runtime, mut session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        let parent = child_session(&mut session);
        let id = session.id();
        let prompts = Arc::new(Mutex::new(Vec::new()));
        let mut script = tool_events("unavailable", "{}");
        script.insert(
            script.len() - 1,
            ProviderEvent::ToolCallStarted {
                item_id: "tool-2".into(),
                call_id: "call-2".into(),
                name: "unavailable".into(),
            },
        );
        let provider = Scripted {
            events: Mutex::new(vec![script]),
            prompts: prompts.clone(),
        };
        let (_commands, rx) = mpsc::unbounded_channel();
        let (tx, mut events) = mpsc::channel(64);
        let drain = tokio::spawn(async move { while events.recv().await.is_some() {} });
        let final_session = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            child_task(
                rx,
                tx,
                provider,
                session,
                runtime,
                child_settings(ToolRegistry::default()),
                ToolLimits {
                    calls_per_turn: 1,
                    ..ToolLimits::default()
                },
                crate::tool::SharedAdmission::new(NonZeroUsize::new(1).unwrap()),
            ),
        )
        .await
        .unwrap()
        .unwrap();
        drain.await.unwrap();
        let expected = Some(RunOutcome::Failed {
            error: "provider protocol error: provider tool call limit exceeded".into(),
            incomplete_response: "working".into(),
        });
        assert_eq!(final_session.delegation().unwrap().outcome, expected);
        assert_eq!(
            store
                .read_child(parent, id)
                .unwrap()
                .session
                .delegation()
                .unwrap()
                .outcome,
            expected
        );
        assert_eq!(prompts.lock().unwrap().len(), 1);
    }
}

#[cfg(test)]
mod root_subagent_tests {
    use super::*;
    use crate::agent::projection::{PromptProjection, PromptTurn};
    use crate::agent::session_runtime::StartupSessionMode;
    use crate::agent::types::RunOutcome;
    use crate::project::Project;
    use crate::provider::types::StopReason;
    use crate::session_store::SessionStore;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct RootProvider(AtomicUsize, bool);
    impl Provider for RootProvider {
        async fn stream(
            &self,
            _: uuid::Uuid,
            _: &PromptProjection,
            _: &CallSettings,
        ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
            if self.0.fetch_add(1, Ordering::SeqCst) > 0 {
                return futures::future::pending().await;
            }
            let mut events = vec![
                ProviderEvent::ToolCallStarted {
                    item_id: "spawn-item".into(),
                    call_id: "actual-spawn-call".into(),
                    name: "spawn_agent".into(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "spawn-item".into(),
                    arguments: r#"{"description":"inspection","prompt":"inspect @literal"}"#.into(),
                },
            ];
            if self.1 {
                events.push(ProviderEvent::ToolCallStarted {
                    item_id: "commit-item".into(),
                    call_id: "commit-call".into(),
                    name: "commit".into(),
                });
                events.push(ProviderEvent::ToolCallArgumentsDone {
                    item_id: "commit-item".into(),
                    arguments: "{}".into(),
                });
            }
            events.push(ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            });
            Box::pin(futures::stream::iter(events))
        }
    }
    struct ChildProvider(mpsc::UnboundedSender<(uuid::Uuid, CallSettings, PromptProjection)>);
    impl Provider for ChildProvider {
        async fn stream(
            &self,
            id: uuid::Uuid,
            prompt: &PromptProjection,
            settings: &CallSettings,
        ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
            self.0.send((id, settings.clone(), prompt.clone())).unwrap();
            Box::pin(
                futures::stream::iter(vec![ProviderEvent::TextDelta("child partial".into())])
                    .chain(futures::stream::pending()),
            )
        }
    }

    struct DeliveryProvider(
        mpsc::UnboundedSender<(PromptProjection, mpsc::UnboundedSender<ProviderEvent>)>,
    );
    impl Provider for DeliveryProvider {
        async fn stream(
            &self,
            _: uuid::Uuid,
            prompt: &PromptProjection,
            _: &CallSettings,
        ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
            let (tx, rx) = mpsc::unbounded_channel();
            self.0.send((prompt.clone(), tx)).unwrap();
            Box::pin(futures::stream::unfold(rx, |mut rx| async move {
                rx.recv().await.map(|event| (event, rx))
            }))
        }
    }

    fn terminal_child(parent: uuid::Uuid, outcome: RunOutcome) -> Session {
        use crate::agent::types::{AssignmentProvenance, DelegatedAssignment, DelegationMetadata};
        let mut child = Session::new();
        child.delegation = Some(Box::new(DelegationMetadata {
            delegating_session_id: parent,
            spawn_tool_call_id: "receipt-unchanged".into(),
            definition: "general".into(),
            color: None,
            label: "Inspector".into(),
            assignment: DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "inspect".into(),
            },
            outcome: Some(outcome),
        }));
        child
    }

    async fn next_delivery_event(
        events: &mut mpsc::UnboundedReceiver<AgentEvent>,
        matches: impl Fn(&AgentEvent) -> bool,
    ) {
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while let Some(event) = events.recv().await {
                if matches(&event) {
                    return;
                }
            }
            panic!("event stream closed before expected boundary");
        })
        .await
        .expect("runtime reached expected event boundary");
    }

    #[tokio::test]
    async fn durable_child_delivery_wakes_once_and_preaccept_failure_waits_for_prompt() {
        for (outcome, scenario) in [
            (
                RunOutcome::Completed {
                    response: "answer".into(),
                },
                "idle",
            ),
            (
                RunOutcome::Failed {
                    error: "failure".into(),
                    incomplete_response: "partial".into(),
                },
                "idle",
            ),
            (
                RunOutcome::Cancelled {
                    incomplete_response: "cancelled".into(),
                },
                "idle",
            ),
            (
                RunOutcome::Completed {
                    response: "busy answer".into(),
                },
                "busy",
            ),
            (
                RunOutcome::Cancelled {
                    incomplete_response: "busy cancelled".into(),
                },
                "busy_cancel",
            ),
            (
                RunOutcome::Completed {
                    response: "cancel race".into(),
                },
                "cancel",
            ),
            (
                RunOutcome::Completed {
                    response: "switch race".into(),
                },
                "switch",
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let store =
                SessionStore::new(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
            let (mut runtime, session) =
                SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
            let root = session.id();
            runtime.persist(&session).unwrap();
            let catalog = Arc::new(AgentCatalog::default());
            let factory_store = store.clone();
            let factory_catalog = catalog.clone();
            let mut children = RootSubagents::new(
                root,
                "test".into(),
                Box::new(move |id| {
                    SubagentCoordinator::start_with(
                        CoordinatorConfig {
                            delegating_session_id: id,
                            store: factory_store.clone(),
                            catalog: factory_catalog.clone(),
                            limits: ToolLimits::default(),
                            admission: crate::tool::SharedAdmission::new(
                                NonZeroUsize::new(1).unwrap(),
                            ),
                            max_concurrent: 4,
                        },
                        |_| async { Ok(Arc::new(RootProvider(AtomicUsize::new(0), false))) },
                    )
                }),
            );
            let (child_tx, child_rx) = mpsc::unbounded_channel();
            children.events = child_rx;
            let (calls, mut prompts) = mpsc::unbounded_channel();
            let (commands, input) = mpsc::unbounded_channel();
            let (output, mut events) = mpsc::channel(128);
            let (observed_tx, mut observed) = mpsc::unbounded_channel();
            let drain = tokio::spawn(async move {
                while let Some(event) = events.recv().await {
                    observed_tx.send(event).unwrap();
                }
            });
            let run = tokio::spawn(run_agent_loop(
                input,
                output,
                DeliveryProvider(calls),
                CallSettings::default(),
                session,
                runtime,
                PromptModeRegistry::built_in(),
                "code".into(),
                InstructionSet::default(),
                Arc::new(ToolRegistry::default()),
                ToolLimits::default(),
                None,
                Some(catalog),
                Some(children),
                None,
            ));
            let busy_stream = if scenario.starts_with("busy") {
                commands
                    .send(Command::Enqueue {
                        submission_id: uuid::Uuid::new_v4(),
                        message: UserMessage::new("working"),
                    })
                    .unwrap();
                let (_, stream) =
                    tokio::time::timeout(std::time::Duration::from_secs(2), prompts.recv())
                        .await
                        .unwrap()
                        .unwrap();
                stream
                    .send(ProviderEvent::TextDelta("still working".into()))
                    .unwrap();
                Some(stream)
            } else {
                None
            };
            let child = terminal_child(root, outcome.clone());
            let child_id = child.id();
            let (mut child_runtime, _) =
                SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
            child_runtime.persist(&child).unwrap();
            if scenario == "cancel" {
                commands.send(Command::Cancel).unwrap();
            }
            if scenario == "switch" {
                commands.send(Command::NewSession).unwrap();
            }
            child_tx
                .send(ChildEvent::Finished {
                    delegating_session_id: root,
                    child_session_id: child_id,
                    result: Ok(child.clone()),
                })
                .unwrap();
            next_delivery_event(&mut observed, |event| matches!(event, AgentEvent::SessionEvent { session_id, event, .. } if *session_id == child_id && matches!(**event, AgentEvent::SessionSnapshot(_)))).await;
            if scenario == "switch" {
                next_delivery_event(&mut observed, |event| matches!(event, AgentEvent::SessionSnapshot(session) if session.id() != root)).await;
                assert!(prompts.try_recv().is_err());
                assert!(
                    store
                        .read(root)
                        .unwrap()
                        .session
                        .has_pending_child_results()
                );
                commands
                    .send(Command::Enqueue {
                        submission_id: uuid::Uuid::new_v4(),
                        message: UserMessage::new("new root"),
                    })
                    .unwrap();
                let (prompt, _) =
                    tokio::time::timeout(std::time::Duration::from_secs(2), prompts.recv())
                        .await
                        .unwrap()
                        .unwrap();
                assert!(!prompt.turns().iter().any(|turn| matches!(turn, crate::agent::projection::PromptTurn::User { content } if content.contains("Inspector"))));
                commands.send(Command::Shutdown).unwrap();
                run.await.unwrap().unwrap();
                drain.await.unwrap();
                continue;
            }
            if let Some(stream) = busy_stream {
                if scenario == "busy" {
                    let second = terminal_child(
                        root,
                        RunOutcome::Completed {
                            response: "second answer".into(),
                        },
                    );
                    child_runtime.persist(&second).unwrap();
                    let second_id = second.id();
                    child_tx
                        .send(ChildEvent::Finished {
                            delegating_session_id: root,
                            child_session_id: second_id,
                            result: Ok(second),
                        })
                        .unwrap();
                    commands
                        .send(Command::Enqueue {
                            submission_id: uuid::Uuid::new_v4(),
                            message: UserMessage::new("human steering"),
                        })
                        .unwrap();
                    next_delivery_event(&mut observed, |event| matches!(event, AgentEvent::SessionEvent { session_id, event, .. } if *session_id == second_id && matches!(**event, AgentEvent::SessionSnapshot(_)))).await;
                }
                assert!(prompts.try_recv().is_err());
                stream
                    .send(ProviderEvent::TextDelta(" finished naturally".into()))
                    .unwrap();
                stream
                    .send(ProviderEvent::Done {
                        stop_reason: StopReason::EndTurn,
                    })
                    .unwrap();
            }
            if scenario == "cancel" || matches!(outcome, RunOutcome::Cancelled { .. }) {
                if scenario == "busy_cancel" {
                    next_delivery_event(&mut observed, |event| matches!(event, AgentEvent::SessionSnapshot(session) if session.has_pending_child_results() && !session.has_active_assistant_turn())).await;
                }
                assert!(prompts.try_recv().is_err());
                commands
                    .send(Command::Enqueue {
                        submission_id: uuid::Uuid::new_v4(),
                        message: UserMessage::new("continue"),
                    })
                    .unwrap();
            }
            let (prompt, stream) =
                tokio::time::timeout(std::time::Duration::from_secs(2), prompts.recv())
                    .await
                    .unwrap()
                    .unwrap();
            assert!(prompt.turns().iter().any(|turn| matches!(turn, crate::agent::projection::PromptTurn::User { content } if content.contains("Inspector"))));
            if scenario == "busy" {
                let inputs: Vec<_> = prompt
                    .turns()
                    .iter()
                    .filter_map(|turn| match turn {
                        crate::agent::projection::PromptTurn::User { content } => {
                            Some(content.as_str())
                        }
                        _ => None,
                    })
                    .collect();
                let first = inputs
                    .iter()
                    .position(|text| text.contains("busy answer"))
                    .unwrap();
                let second = inputs
                    .iter()
                    .position(|text| text.contains("second answer"))
                    .unwrap();
                assert!(first < second);
                assert!(inputs.iter().any(|text| text.contains("human steering")));
            }

            assert!(
                store
                    .read(root)
                    .unwrap()
                    .session
                    .has_submitting_child_results()
            );
            commands
                .send(Command::SetModel("delivery-barrier".into()))
                .unwrap();
            next_delivery_event(&mut observed, |event| matches!(event, AgentEvent::SessionSnapshot(session) if session.settings().model == "delivery-barrier" && session.has_submitting_child_results())).await;
            drop(stream); // No first provider event: retain delivery without retrying.
            next_delivery_event(&mut observed, |event| matches!(event, AgentEvent::SessionSnapshot(session) if session.has_pending_child_results() && !session.has_submitting_child_results())).await;
            assert!(prompts.try_recv().is_err());
            assert!(
                store
                    .read(root)
                    .unwrap()
                    .session
                    .has_pending_child_results()
            );
            child_tx
                .send(ChildEvent::Finished {
                    delegating_session_id: root,
                    child_session_id: child_id,
                    result: Ok(child),
                })
                .unwrap();
            next_delivery_event(&mut observed, |event| matches!(event, AgentEvent::SessionEvent { session_id, event, .. } if *session_id == child_id && matches!(**event, AgentEvent::SessionSnapshot(_)))).await;
            assert!(prompts.try_recv().is_err());
            commands
                .send(Command::Enqueue {
                    submission_id: uuid::Uuid::new_v4(),
                    message: UserMessage::new("retry"),
                })
                .unwrap();
            let (_, stream) =
                tokio::time::timeout(std::time::Duration::from_secs(2), prompts.recv())
                    .await
                    .unwrap()
                    .unwrap();
            stream
                .send(ProviderEvent::TextDelta("received".into()))
                .unwrap();
            stream
                .send(ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                })
                .unwrap();
            next_delivery_event(&mut observed, |event| matches!(event, AgentEvent::SessionSnapshot(session) if !session.has_pending_child_results() && !session.has_submitting_child_results() && session.turns().iter().any(|turn| matches!(turn, Turn::DelegatedResult(_))))).await;
            let durable = store.read(root).unwrap().session;
            assert!(
                !durable.has_pending_child_results() && !durable.has_submitting_child_results()
            );
            commands.send(Command::Shutdown).unwrap();
            run.await.unwrap().unwrap();
            drain.await.unwrap();
        }
    }

    /// A child result delivered while the root is mid tool-continuation used to be
    /// spliced into that continuation's own prompt (`select_child_results` ran
    /// unconditionally). It must instead stay hidden until the continuation's turn
    /// finalizes, then arrive as its own, later delivery.
    #[tokio::test]
    async fn deferred_child_result_is_not_spliced_into_a_tool_continuation() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
        let (runtime, session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        let root = session.id();
        let factory_store = store.clone();
        let mut children = RootSubagents::new(
            root,
            "test".into(),
            Box::new(move |id| {
                SubagentCoordinator::start_with(
                    CoordinatorConfig {
                        delegating_session_id: id,
                        store: factory_store.clone(),
                        catalog: Arc::new(AgentCatalog::default()),
                        limits: ToolLimits::default(),
                        admission: crate::tool::SharedAdmission::new(NonZeroUsize::new(1).unwrap()),
                        max_concurrent: 4,
                    },
                    |_| async { Ok(Arc::new(UnusedProvider)) },
                )
            }),
        );
        let (child_tx, child_rx) = mpsc::unbounded_channel();
        children.events = child_rx;

        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let mut registry = ToolRegistry::default();
        registry
            .register(Arc::new(CommitTool {
                definition: crate::tool::ToolDefinition {
                    name: "commit".into(),
                    description: "test".into(),
                    parameters: serde_json::json!({"type":"object"}),
                    eligibility: crate::tool::ToolEligibility::AllModes,
                    scope: crate::tool::ToolScope::AllSessions,
                },
                entered: entered.clone(),
                release: release.clone(),
            }))
            .unwrap();

        let (calls, mut prompts) = mpsc::unbounded_channel();
        let (commands, input) = mpsc::unbounded_channel();
        let (output, mut events) = mpsc::channel(128);
        let drain = tokio::spawn(async move { while events.recv().await.is_some() {} });

        let run = tokio::spawn(run_agent_loop(
            input,
            output,
            DeliveryProvider(calls),
            CallSettings::default(),
            session,
            runtime,
            PromptModeRegistry::built_in(),
            "code".into(),
            InstructionSet::default(),
            Arc::new(registry),
            ToolLimits::default(),
            None,
            Some(Arc::new(AgentCatalog::default())),
            Some(children),
            None,
        ));
        commands
            .send(Command::Enqueue {
                submission_id: uuid::Uuid::new_v4(),
                message: UserMessage::new("start"),
            })
            .unwrap();

        // Call 1: the root calls the commit tool.
        let (_, stream1) = tokio::time::timeout(std::time::Duration::from_secs(2), prompts.recv())
            .await
            .unwrap()
            .unwrap();
        stream1
            .send(ProviderEvent::ToolCallStarted {
                item_id: "commit-item".into(),
                call_id: "commit-call".into(),
                name: "commit".into(),
            })
            .unwrap();
        stream1
            .send(ProviderEvent::ToolCallArgumentsDone {
                item_id: "commit-item".into(),
                arguments: "{}".into(),
            })
            .unwrap();
        stream1
            .send(ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            })
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), entered.notified())
            .await
            .unwrap();

        // Deliver the child result while the commit tool is still executing, i.e.
        // while the root's turn is AwaitingToolResponse, not yet ready to continue.
        let child = terminal_child(
            root,
            RunOutcome::Completed {
                response: "child answer".into(),
            },
        );
        let child_id = child.id();
        let (mut child_runtime, _) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        child_runtime.persist(&child).unwrap();
        child_tx
            .send(ChildEvent::Finished {
                delegating_session_id: root,
                child_session_id: child_id,
                result: Ok(child),
            })
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while !store
                .read(root)
                .unwrap()
                .session
                .has_pending_child_results()
            {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();

        // Let the tool finish: the turn becomes ready for continuation.
        release.notify_one();

        // Call 2: the continuation. The deferred result must not appear in it.
        let (prompt2, stream2) =
            tokio::time::timeout(std::time::Duration::from_secs(2), prompts.recv())
                .await
                .unwrap()
                .unwrap();
        assert!(
            !prompt2
                .turns()
                .iter()
                .any(|turn| matches!(turn, PromptTurn::User { content } if content.contains("child answer"))),
            "the deferred child result leaked into the tool continuation's prompt"
        );
        stream2
            .send(ProviderEvent::TextDelta("reaction text".into()))
            .unwrap();
        stream2
            .send(ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            })
            .unwrap();

        // Call 3: the continuation finalized with no active turn and a pending
        // result, so a fresh call delivers it — appended after the reaction, never
        // spliced into it.
        let (prompt3, _stream3) =
            tokio::time::timeout(std::time::Duration::from_secs(2), prompts.recv())
                .await
                .unwrap()
                .unwrap();
        let reaction_index = prompt3
            .turns()
            .iter()
            .position(|turn| matches!(turn, PromptTurn::Assistant { content } if content.contains("reaction text")))
            .expect("reaction text is projected");
        let result_index = prompt3
            .turns()
            .iter()
            .position(|turn| matches!(turn, PromptTurn::User { content } if content.contains("child answer")))
            .expect("deferred result is now projected");
        assert!(
            reaction_index < result_index,
            "the model's own reaction must be projected before the result it never saw while generating it"
        );

        commands.send(Command::Shutdown).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(3), run)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        drain.await.unwrap();
    }

    #[tokio::test]
    async fn root_runtime_launches_routes_and_drains_owned_children() {
        for action in ["cancel", "new", "switch", "shutdown", "targeted"] {
            let dir = tempfile::tempdir().unwrap();
            let store =
                SessionStore::new(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
            let (runtime, session) =
                SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
            let root = session.id();
            let (mut target_runtime, target) =
                SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
            target_runtime.persist(&target).unwrap();
            let catalog = Arc::new(AgentCatalog::default());
            let limits = ToolLimits {
                concurrent_tools: 1,
                ..ToolLimits::default()
            };
            let admission = crate::tool::SharedAdmission::new(NonZeroUsize::new(1).unwrap());
            let mut blocker = Scheduler::with_shared_admission(admission.clone());
            let release_capacity = Arc::new(tokio::sync::Notify::new());
            if action == "cancel" {
                blocker.admit(ToolInvocation::registered(
                    0,
                    uuid::Uuid::new_v4(),
                    Arc::new(CommitTool {
                        definition: crate::tool::ToolDefinition {
                            name: "commit".into(),
                            description: "test".into(),
                            parameters: serde_json::json!({"type":"object"}),
                            eligibility: crate::tool::ToolEligibility::AllModes,
                            scope: crate::tool::ToolScope::AllSessions,
                        },
                        entered: Arc::new(tokio::sync::Notify::new()),
                        release: release_capacity.clone(),
                    }),
                    serde_json::json!({}),
                ));
                assert!(matches!(
                    blocker.next_event().await,
                    Some(SchedulerEvent::Prepared { .. })
                ));
                let Some(SchedulerEvent::Started { item_id, .. }) = blocker.next_event().await
                else {
                    panic!("capacity holder did not start");
                };
                blocker.acknowledge_started(item_id);
            }
            let (launched, mut launches) = mpsc::unbounded_channel();
            let child_provider = Arc::new(ChildProvider(launched));
            let factory_store = store.clone();
            let factory_catalog = catalog.clone();
            let factory_admission = admission.clone();
            let factory_limits = limits.clone();
            let children = RootSubagents::new(
                root,
                "test".into(),
                Box::new(move |id| {
                    let child_provider = child_provider.clone();
                    SubagentCoordinator::start_with(
                        CoordinatorConfig {
                            delegating_session_id: id,
                            store: factory_store.clone(),
                            catalog: factory_catalog.clone(),
                            limits: factory_limits.clone(),
                            admission: factory_admission.clone(),
                            max_concurrent: 4,
                        },
                        move |_| {
                            let provider = child_provider.clone();
                            async move { Ok(provider) }
                        },
                    )
                }),
            );
            let mut registry = ToolRegistry::default();
            registry
                .register_all(delegation_tools(&catalog, children.binding.clone()))
                .unwrap();
            let (commands, input) = mpsc::unbounded_channel();
            let (output, mut events) = mpsc::channel(128);
            commands
                .send(Command::SetModel("launch-model".into()))
                .unwrap();
            commands
                .send(Command::Enqueue {
                    submission_id: uuid::Uuid::new_v4(),
                    message: UserMessage::new("delegate"),
                })
                .unwrap();
            let run = tokio::spawn(run_agent_loop(
                input,
                output,
                RootProvider(AtomicUsize::new(0), false),
                CallSettings::default(),
                session,
                runtime,
                PromptModeRegistry::built_in(),
                "code".into(),
                InstructionSet::default(),
                Arc::new(registry),
                limits,
                Some(admission),
                Some(catalog),
                Some(children),
                None,
            ));
            if action == "cancel" {
                assert!(
                    tokio::time::timeout(std::time::Duration::from_millis(50), launches.recv())
                        .await
                        .is_err(),
                    "root spawn bypassed shared capacity"
                );
                release_capacity.notify_one();
                assert!(matches!(
                    blocker.next_event().await,
                    Some(SchedulerEvent::Finished { .. })
                ));
            }
            let (child, settings, prompt) =
                tokio::time::timeout(std::time::Duration::from_secs(3), launches.recv())
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(settings.model, "launch-model");
            assert!(
                !prompt
                    .tool_names()
                    .iter()
                    .any(|name| name == "spawn_agent" || name == "stop_agent")
            );
            let saved = store.read_child(root, child).unwrap().session;
            assert_eq!(
                saved.delegation().unwrap().spawn_tool_call_id,
                "actual-spawn-call"
            );
            // Invalid switches and foreign cancellation must not cancel a running owned child.
            commands
                .send(Command::SwitchSession(uuid::Uuid::new_v4()))
                .unwrap();
            commands
                .send(Command::SessionCommand {
                    session_id: uuid::Uuid::new_v4(),
                    command: Box::new(Command::Cancel),
                })
                .unwrap();
            let mut saw_foreign_error = false;
            let mut saw_child = false;
            while !saw_foreign_error || !saw_child {
                let event = tokio::time::timeout(std::time::Duration::from_secs(3), events.recv())
                    .await
                    .unwrap()
                    .unwrap();
                match event {
                    AgentEvent::SessionEvent {
                        root_session_id,
                        session_id,
                        event,
                    } => {
                        assert_eq!(root_session_id, root);
                        if session_id == child && matches!(*event, AgentEvent::SessionSnapshot(_)) {
                            saw_child = true;
                        }
                        if session_id != child && matches!(*event, AgentEvent::Error(_)) {
                            saw_foreign_error = true;
                        }
                    }
                    AgentEvent::SessionSnapshot(ref snapshot) => {
                        assert!(snapshot.delegation().is_none())
                    }
                    _ => {}
                }
            }
            assert!(
                store
                    .read_child(root, child)
                    .unwrap()
                    .session
                    .delegation()
                    .unwrap()
                    .outcome
                    .is_none()
            );
            let command = match action {
                "cancel" => Command::Cancel,
                "new" => Command::NewSession,
                "switch" => Command::SwitchSession(target.id()),
                "shutdown" => Command::Shutdown,
                _ => Command::SessionCommand {
                    session_id: child,
                    command: Box::new(Command::Cancel),
                },
            };
            commands.send(command).unwrap();
            if action != "shutdown" {
                // Synchronize through a root snapshot after cancellation/transition, then shut down.
                if action != "targeted" {
                    loop {
                        let event =
                            tokio::time::timeout(std::time::Duration::from_secs(3), events.recv())
                                .await
                                .unwrap()
                                .unwrap();
                        if let AgentEvent::SessionSnapshot(snapshot) = event
                            && ((action == "cancel"
                                && snapshot.id() == root
                                && !snapshot.is_in_flight())
                                || (action == "new" && snapshot.id() != root)
                                || (action == "switch" && snapshot.id() == target.id()))
                        {
                            break;
                        }
                    }
                }
                commands.send(Command::Shutdown).unwrap();
            }
            let drain = tokio::spawn(async move { while events.recv().await.is_some() {} });
            tokio::time::timeout(std::time::Duration::from_secs(3), run)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            drain.await.unwrap();
            assert!(
                matches!(
                    store
                        .read_child(root, child)
                        .unwrap()
                        .session
                        .delegation()
                        .unwrap()
                        .outcome,
                    Some(RunOutcome::Cancelled { .. })
                ),
                "{action}"
            );
        }
    }

    struct UnusedProvider;
    impl Provider for UnusedProvider {
        async fn stream(
            &self,
            _: uuid::Uuid,
            _: &PromptProjection,
            _: &CallSettings,
        ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
            Box::pin(futures::stream::pending())
        }
    }

    /// `RootSubagents.owner` used to be an `Option`, emptied by `.take()` before
    /// awaiting the previous owner's shutdown; a failing shutdown left it `None`
    /// and a later `.expect("coordinator owner")` panicked. `owner` is now a
    /// plain field swapped in with `mem::replace` before that await, so it is
    /// always usable across any number of session changes, by construction.
    #[tokio::test]
    async fn refresh_swaps_owner_before_awaiting_shutdown_and_stays_usable() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
        let catalog = Arc::new(AgentCatalog::default());
        let limits = ToolLimits::default();
        let admission = crate::tool::SharedAdmission::new(NonZeroUsize::new(4).unwrap());

        let factory_store = store.clone();
        let factory_catalog = catalog.clone();
        let factory_admission = admission.clone();
        let factory_limits = limits.clone();
        let factory: CoordinatorFactory = Box::new(move |id| {
            SubagentCoordinator::start_with(
                CoordinatorConfig {
                    delegating_session_id: id,
                    store: factory_store.clone(),
                    catalog: factory_catalog.clone(),
                    limits: factory_limits.clone(),
                    admission: factory_admission.clone(),
                    max_concurrent: 4,
                },
                |_: String| async move { Ok::<_, AgentError>(Arc::new(UnusedProvider)) },
            )
        });

        let mode = PromptModeRegistry::built_in().get("code").unwrap().clone();
        let context = || LaunchContext {
            provider: "test".into(),
            settings: CallSettings::default(),
            tools: Arc::new(ToolRegistry::default()),
            mode: mode.clone(),
            instructions: InstructionSet::default(),
        };

        let first = Session::new();
        let mut children = RootSubagents::new(first.id(), "test".into(), factory);
        assert_eq!(children.owner.delegating_session_id, first.id());

        // Same session id: no swap.
        children.refresh(&first, context(), None).await.unwrap();
        assert_eq!(children.owner.delegating_session_id, first.id());

        // Repeated session changes each force a swap-then-shutdown-old-owner cycle.
        // None of them may panic, and `owner` must reflect the latest session
        // immediately afterward.
        for _ in 0..3 {
            let next = Session::new();
            children.refresh(&next, context(), None).await.unwrap();
            assert_eq!(children.owner.delegating_session_id, next.id());
        }

        // The final owner is still fully usable for the normal cleanup path.
        children.drain().await.unwrap();
        children.shutdown().await.unwrap();
    }

    /// The launch context used to be rebuilt, and the child binding refreshed,
    /// on every single provider stream event — once per streamed token, not just
    /// on a real change to session/model/mode/tool-calls.
    #[tokio::test]
    async fn launch_context_refresh_is_skipped_when_nothing_relevant_changed() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
        let (runtime, session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        let root = session.id();
        let children = RootSubagents::new(
            root,
            "test".into(),
            Box::new(move |id| {
                SubagentCoordinator::start_with(
                    CoordinatorConfig {
                        delegating_session_id: id,
                        store: store.clone(),
                        catalog: Arc::new(AgentCatalog::default()),
                        limits: ToolLimits::default(),
                        admission: crate::tool::SharedAdmission::new(NonZeroUsize::new(4).unwrap()),
                        max_concurrent: 4,
                    },
                    |_: String| async move { Ok::<_, AgentError>(Arc::new(UnusedProvider)) },
                )
            }),
        );
        let refresh_calls = children.refresh_calls.clone();

        let (calls, mut prompts) = mpsc::unbounded_channel();
        let (commands, input) = mpsc::unbounded_channel();
        let (output, mut events) = mpsc::channel(128);

        let run = tokio::spawn(run_agent_loop(
            input,
            output,
            DeliveryProvider(calls),
            CallSettings::default(),
            session,
            runtime,
            PromptModeRegistry::built_in(),
            "code".into(),
            InstructionSet::default(),
            Arc::new(ToolRegistry::default()),
            ToolLimits::default(),
            None,
            Some(Arc::new(AgentCatalog::default())),
            Some(children),
            None,
        ));
        commands
            .send(Command::Enqueue {
                submission_id: uuid::Uuid::new_v4(),
                message: UserMessage::new("start"),
            })
            .unwrap();

        let (_, stream) = tokio::time::timeout(std::time::Duration::from_secs(2), prompts.recv())
            .await
            .unwrap()
            .unwrap();
        const DELTAS: usize = 20;
        let expected: String = (0..DELTAS).map(|i| format!("chunk {i} ")).collect();
        for i in 0..DELTAS {
            stream
                .send(ProviderEvent::TextDelta(format!("chunk {i} ")))
                .unwrap();
        }
        stream
            .send(ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            })
            .unwrap();

        // `Command::Shutdown` is biased ahead of the active stream in the loop's
        // select!, so sending it before the deltas are actually delivered would
        // preempt them. Wait for the finalized turn with the full text first.
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                if let AgentEvent::SessionSnapshot(session) = events
                    .recv()
                    .await
                    .expect("event stream must not close early")
                    && let Some(Turn::Assistant(turn)) = session.turns().last()
                    && turn.status() == crate::agent::types::TurnStatus::Finalized
                    && turn.response_text() == expected
                {
                    return;
                }
            }
        })
        .await
        .expect("delta delivery must complete within the timeout");

        commands.send(Command::Shutdown).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(3), run)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        while events.try_recv().is_ok() {}

        // 20 deltas plus Done and Shutdown, none of which change session, model,
        // mode or the (empty, no tool calls) generation. A handful of refreshes
        // around startup/shutdown is expected; anywhere near DELTAS would mean
        // the skip isn't working.
        let count = refresh_calls.load(std::sync::atomic::Ordering::SeqCst);
        assert!(
            count < DELTAS,
            "expected the refresh to be skipped for unrelated events, got {count} refreshes"
        );
    }

    struct CommitTool {
        definition: crate::tool::ToolDefinition,
        entered: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
    }
    #[async_trait::async_trait]
    impl crate::tool::Tool for CommitTool {
        fn definition(&self) -> &crate::tool::ToolDefinition {
            &self.definition
        }
        async fn execute(
            &self,
            args: serde_json::Value,
            mut context: crate::tool::ToolContext,
        ) -> Result<crate::tool::ToolOutput, crate::tool::ToolError> {
            context
                .permission(crate::tool::GateRequest::new(args))
                .await?;
            context.cancellation.begin_commit()?;
            self.entered.notify_one();
            self.release.notified().await;
            Ok("committed".into())
        }
    }
    struct ObservedChild(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);
    struct ObservedStream(Arc<tokio::sync::Notify>);
    impl futures::Stream for ObservedStream {
        type Item = ProviderEvent;
        fn poll_next(
            self: Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Option<ProviderEvent>> {
            std::task::Poll::Pending
        }
    }
    impl Drop for ObservedStream {
        fn drop(&mut self) {
            self.0.notify_one();
        }
    }
    impl Provider for ObservedChild {
        async fn stream(
            &self,
            _: uuid::Uuid,
            _: &PromptProjection,
            _: &CallSettings,
        ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
            self.1.notify_one();
            Box::pin(ObservedStream(self.0.clone()))
        }
    }
    #[tokio::test]
    async fn root_cancel_reaches_children_before_root_committing_tool_finishes() {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
        let (runtime, session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        let root = session.id();
        let catalog = Arc::new(AgentCatalog::default());
        let admission = crate::tool::SharedAdmission::new(NonZeroUsize::new(1).unwrap());
        let child_dropped = Arc::new(tokio::sync::Notify::new());
        let child_started = Arc::new(tokio::sync::Notify::new());
        let child_provider = Arc::new(ObservedChild(child_dropped.clone(), child_started.clone()));
        let factory_catalog = catalog.clone();
        let factory_admission = admission.clone();
        let children = RootSubagents::new(
            root,
            "test".into(),
            Box::new(move |id| {
                let provider = child_provider.clone();
                SubagentCoordinator::start_with(
                    CoordinatorConfig {
                        delegating_session_id: id,
                        store: store.clone(),
                        catalog: factory_catalog.clone(),
                        limits: ToolLimits::default(),
                        admission: factory_admission.clone(),
                        max_concurrent: 4,
                    },
                    move |_| {
                        let provider = provider.clone();
                        async move { Ok(provider) }
                    },
                )
            }),
        );
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let mut registry = ToolRegistry::default();
        registry
            .register(Arc::new(CommitTool {
                definition: crate::tool::ToolDefinition {
                    name: "commit".into(),
                    description: "test".into(),
                    parameters: serde_json::json!({"type":"object"}),
                    eligibility: crate::tool::ToolEligibility::AllModes,
                    scope: crate::tool::ToolScope::AllSessions,
                },
                entered: entered.clone(),
                release: release.clone(),
            }))
            .unwrap();
        registry
            .register_all(delegation_tools(&catalog, children.binding.clone()))
            .unwrap();
        let (commands, input) = mpsc::unbounded_channel();
        let (output, mut events) = mpsc::channel(128);
        let drain = tokio::spawn(async move { while events.recv().await.is_some() {} });
        commands
            .send(Command::Enqueue {
                submission_id: uuid::Uuid::new_v4(),
                message: UserMessage::new("delegate"),
            })
            .unwrap();
        let run = tokio::spawn(run_agent_loop(
            input,
            output,
            RootProvider(AtomicUsize::new(0), true),
            CallSettings::default(),
            session,
            runtime,
            PromptModeRegistry::built_in(),
            "code".into(),
            InstructionSet::default(),
            Arc::new(registry),
            ToolLimits::default(),
            Some(admission),
            Some(catalog),
            Some(children),
            None,
        ));
        tokio::time::timeout(std::time::Duration::from_secs(3), entered.notified())
            .await
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(3), child_started.notified())
            .await
            .unwrap();
        commands.send(Command::Cancel).unwrap();
        let cancelled =
            tokio::time::timeout(std::time::Duration::from_secs(1), child_dropped.notified()).await;
        assert!(!run.is_finished());
        release.notify_one();
        commands.send(Command::Shutdown).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(3), run)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        drain.await.unwrap();
        assert!(
            cancelled.is_ok(),
            "child cancellation waited for root commit cleanup"
        );
    }
    #[tokio::test]
    async fn production_forwarder_preserves_activation_and_late_child_ownership() {
        let first = Session::default();
        let second = Session::default();
        let child = uuid::Uuid::new_v4();
        let late = AgentEvent::SessionEvent {
            root_session_id: first.id(),
            session_id: child,
            event: Box::new(AgentEvent::Error(AgentError::Other("child failure".into()))),
        };
        let (tx, rx) = mpsc::channel(8);
        let (output, mut events) = mpsc::channel(8);
        tx.send(AgentEvent::SessionSnapshot(first.clone()))
            .await
            .unwrap();
        tx.send(AgentEvent::ApprovalBatch(None)).await.unwrap();
        tx.send(AgentEvent::SessionSnapshot(second.clone()))
            .await
            .unwrap();
        tx.send(late.clone()).await.unwrap();
        tx.send(AgentEvent::ApprovalBatch(None)).await.unwrap();
        drop(tx);
        forward_root_events(rx, output).await;
        assert_eq!(
            events.recv().await,
            Some(AgentEvent::SessionSnapshot(first.clone()))
        );
        assert!(
            matches!(events.recv().await, Some(AgentEvent::SessionEvent {root_session_id, session_id, ..}) if root_session_id == first.id() && session_id == first.id())
        );
        assert_eq!(
            events.recv().await,
            Some(AgentEvent::SessionSnapshot(second.clone()))
        );
        assert_eq!(events.recv().await, Some(late));
        assert!(
            matches!(events.recv().await, Some(AgentEvent::SessionEvent {root_session_id, session_id, ..}) if root_session_id == second.id() && session_id == second.id())
        );
    }
}
