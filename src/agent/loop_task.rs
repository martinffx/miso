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
            if !events_send_child_snapshot(event_tx, session.id(), record.session).await {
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
mod tests;

#[cfg(test)]
mod child_tests;

#[cfg(test)]
mod root_subagent_tests;
