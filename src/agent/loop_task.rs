use crate::agent::command::submission::{BuiltinCommand, ResolvedSubmission, resolve_submission};
use crate::agent::definitions::AgentCatalog;
use crate::agent::file_reference::parse_file_references_with_catalog;
use crate::agent::materialization::{MaterializationCoordinator, MaterializationOutcome};
use crate::agent::projection::prompt_projection_with_limits;
use crate::agent::protocol::{
    AcceptedSubmission, AgentError, AgentEvent, ApprovalBatch, ApprovalCall, ApprovalDecision,
    Command, SubmissionId,
};
use crate::agent::question::{QuestionClient, QuestionMessage, QuestionService};
mod root_subagents;
mod scheduler_reducer;
use crate::agent::session_runtime::SessionRuntime;
use crate::agent::shell::resolved_shell;
use crate::agent::subagents::{ChildEvent, CoordinatorConfig, LaunchContext, SubagentCoordinator};
use crate::agent::tools::subagent::delegation_tools;
use crate::agent::types::{
    CallSettings, ItemId, Session, SessionKind, ToolItemStatus, Turn, UserMessage, UserTurnStatus,
};
use crate::config::ToolLimits;
use crate::instructions::InstructionSet;
use crate::prompt::PromptModeRegistry;
use crate::provider::factory::ProviderPool;
use crate::provider::trait_def::Provider;
use crate::provider::types::ProviderEvent;
#[cfg(test)]
use crate::tool::SchedulerEvent;
use crate::tool::{Scheduler, ToolInvocation, ToolRegistry};
use futures::StreamExt;
use root_subagents::{
    ChildSignal, RootSubagents, cancel_children, drain_children, events_send_child_snapshot,
    forward_child_event, route_command, signal_child_cancellation,
};
use scheduler_reducer::{
    apply_materialization_outcome, cancel_and_drain_provider_tools, cancel_and_drain_scheduler,
    handle_scheduler_event,
};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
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
    let (registry, question_requests) =
        runtime_tools(workspace_root, shell, &tool_limits, skills.clone())?;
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
        Arc::new(registry),
        tool_limits,
        None,
        None,
        None,
        Some(question_requests),
        skills,
    )
    .await
    .map(|_| ())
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
        Arc::default(),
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
        Arc::default(),
    )
    .await
    .map(|_| ())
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
    skills: Arc<crate::skills::SkillCatalog>,
) -> Result<(), AgentError> {
    let admission = crate::tool::SharedAdmission::new(tool_limits.concurrent_tools);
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
        .register_all(delegation_tools(&catalog, subagents.binding()))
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
        skills,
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
        .is_none_or(|metadata| metadata.is_settled())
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
        Arc::default(),
    )
    .await
}

/// Accessor for the next child event, usable directly as a `tokio::select!` arm.
///
/// Re-reads `self` on every call rather than capturing a receiver up front, so it
/// stays correct across `RootSubagents::refresh` swapping in a new receiver (and
/// across tests that overwrite `.events` directly). When there are no children,
/// the returned future never resolves, so the arm is naturally excluded from a
/// `select!` without an `if subagents.is_some()` guard.
trait NextChildEvent {
    fn next_event(&mut self) -> impl std::future::Future<Output = Option<ChildEvent>> + '_;
}

impl NextChildEvent for Option<RootSubagents> {
    async fn next_event(&mut self) -> Option<ChildEvent> {
        match self {
            Some(children) => children.recv_event().await,
            None => std::future::pending().await,
        }
    }
}

impl NextChildEvent for LoopRole {
    async fn next_event(&mut self) -> Option<ChildEvent> {
        match self {
            LoopRole::Root(subagents) => subagents.next_event().await,
            LoopRole::Child(_) => std::future::pending().await,
        }
    }
}

/// Which side of a delegation a running loop is playing, built once at loop
/// entry from `session.kind()` (see `SessionKind`) instead of re-derived from
/// `session.delegation().is_some()`/`.is_none()` at every call site: treating
/// a root loop as a child's (or vice versa) is then a compile error rather
/// than a state that can drift out of sync with the session it is driving.
enum LoopRole {
    /// An interactive, user-facing loop. `None` when it has no subagent
    /// coordinator wired in (the legacy/simple entry points); `Some` for the
    /// production root runtime that can spawn and own children.
    Root(Option<RootSubagents>),
    /// A delegated child loop, carrying out one assignment on a root's behalf.
    Child(ChildRun),
}

/// Per-run state that only makes sense for a delegated child loop.
struct ChildRun {
    /// The first provider-stream failure observed this run (stream error, an
    /// unterminated stream, or a tool-call-limit overflow). Recorded here
    /// rather than surfaced immediately so it can still lose to a later loop
    /// or drain error at settlement, which is what actually happened.
    provider_failure: Option<String>,
}

/// (session id, model, mode id, tool-call count) — the only inputs that
/// actually change `LaunchContext` or the child binding's `tool_call_ids`
/// during the loop. Rebuilding and refreshing on every stream/child event,
/// rather than only when one of these changes, cloned the tool registry,
/// prompt mode and instruction set on every token for no reason.
type LaunchGeneration = (uuid::Uuid, String, String, usize);

/// Whether the child launch context needs rebuilding and refreshing: true the
/// first time (`previous` is `None`) and whenever any generation input
/// changed since the last refresh, false otherwise.
fn launch_context_stale(previous: Option<&LaunchGeneration>, current: &LaunchGeneration) -> bool {
    previous != Some(current)
}

impl LoopRole {
    fn root_subagents(&self) -> Option<&RootSubagents> {
        match self {
            LoopRole::Root(subagents) => subagents.as_ref(),
            LoopRole::Child(_) => None,
        }
    }

    fn root_subagents_mut(&mut self) -> Option<&mut RootSubagents> {
        match self {
            LoopRole::Root(subagents) => subagents.as_mut(),
            LoopRole::Child(_) => None,
        }
    }
}

/// The tool/materialization machinery a loop drives, plus the flag saying
/// whether the next provider call may start. These three always travel
/// together (every settle/cancel/shutdown path touches all of them), so they
/// are one value helpers take as `&mut WorkState` instead of three loose
/// `&mut` parameters.
struct WorkState {
    scheduler: Scheduler,
    materialization: Option<MaterializationCoordinator>,
    allow_startup_call: bool,
}

impl WorkState {
    fn new(scheduler: Scheduler, allow_startup_call: bool) -> Self {
        Self {
            scheduler,
            materialization: None,
            allow_startup_call,
        }
    }
}

/// The provider-call phase of a loop. Which of stream and tool-call assembly
/// exist is encoded in the variant, so a live stream can never lack an
/// assembly to feed its tool-call events into, and the "interrupt once the
/// tools settle" flag only exists while tools are draining.
enum CallPhase {
    /// No stream, and no tool calls left over from a previous one.
    Idle,
    /// A provider stream is being consumed; `tools` assembles its tool calls.
    Streaming {
        stream: Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>,
        tools: ToolCallAssembly,
    },
    /// The stream ended (or was cancelled) but its tool calls may still await
    /// approval or execution.
    DrainingTools {
        tools: ToolCallAssembly,
        interrupt_after_tools_settle: bool,
    },
}

struct CallState {
    phase: CallPhase,
    /// Tool calls seen so far in the current turn, carried across the
    /// continuation streams of a turn to enforce the per-turn call limit.
    calls_this_turn: usize,
}

impl CallState {
    fn new() -> Self {
        Self {
            phase: CallPhase::Idle,
            calls_this_turn: 0,
        }
    }

    fn is_streaming(&self) -> bool {
        matches!(self.phase, CallPhase::Streaming { .. })
    }

    fn tools(&self) -> Option<&ToolCallAssembly> {
        match &self.phase {
            CallPhase::Idle => None,
            CallPhase::Streaming { tools, .. } | CallPhase::DrainingTools { tools, .. } => {
                Some(tools)
            }
        }
    }

    fn tools_mut(&mut self) -> Option<&mut ToolCallAssembly> {
        match &mut self.phase {
            CallPhase::Idle => None,
            CallPhase::Streaming { tools, .. } | CallPhase::DrainingTools { tools, .. } => {
                Some(tools)
            }
        }
    }

    fn start_stream(
        &mut self,
        stream: Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>,
        tools: ToolCallAssembly,
    ) {
        self.phase = CallPhase::Streaming { stream, tools };
    }

    /// The stream finished: keep its assembly for tools still settling and
    /// remember how many calls the turn has seen.
    fn end_stream(&mut self, interrupt_after_tools_settle: bool) {
        self.stop_stream(interrupt_after_tools_settle);
        if let CallPhase::DrainingTools { tools, .. } = &self.phase {
            self.calls_this_turn = tools.calls_seen();
        }
    }

    /// The stream was cancelled: it is dropped but its assembly stays for
    /// whatever tools are still open.
    fn cancel_stream(&mut self) {
        self.stop_stream(false);
    }

    fn stop_stream(&mut self, interrupt_after_tools_settle: bool) {
        self.phase = match std::mem::replace(&mut self.phase, CallPhase::Idle) {
            CallPhase::Streaming { tools, .. } => CallPhase::DrainingTools {
                tools,
                interrupt_after_tools_settle,
            },
            other => other,
        };
    }

    /// Drop the stream, the assembly and any pending interrupt.
    fn drop_all(&mut self) {
        self.phase = CallPhase::Idle;
    }

    fn interrupt_pending(&self) -> bool {
        matches!(
            self.phase,
            CallPhase::DrainingTools {
                interrupt_after_tools_settle: true,
                ..
            }
        )
    }

    fn clear_interrupt(&mut self) {
        if let CallPhase::DrainingTools {
            interrupt_after_tools_settle,
            ..
        } = &mut self.phase
        {
            *interrupt_after_tools_settle = false;
        }
    }
}

/// Read-only per-run configuration threaded through the command helpers:
/// everything they consult but never mutate. All references, so it is `Copy`
/// and helpers take it by value.
#[derive(Clone, Copy)]
struct LoopEnv<'a> {
    catalog: Option<&'a AgentCatalog>,
    event_tx: &'a mpsc::Sender<AgentEvent>,
    prompt_modes: &'a PromptModeRegistry,
    instruction_set: &'a InstructionSet,
    registry: &'a ToolRegistry,
    tool_limits: &'a ToolLimits,
    /// Startup Skill Catalog shared with the UI and `SkillTool`.
    skills: &'a crate::skills::SkillCatalog,
}

/// The model settings and prompt mode the next provider call will use; both
/// change together in response to user commands.
struct ModeState {
    settings: CallSettings,
    active_id: String,
}

/// Everything a loop mutates while driving provider calls and tools: the
/// tool/materialization machinery, the call phase and the active mode.
struct LoopState {
    work: WorkState,
    call: CallState,
    mode: ModeState,
}

/// Forwards a child event to the parent's event channel and, if the child
/// completed or failed, raises the coordinator's Wake signal (a pending Cancel
/// still wins). Shared by every `select!` arm that awaits `next_event()`.
async fn forward_and_wake(
    role: &mut LoopRole,
    event: ChildEvent,
    events: &mpsc::Sender<AgentEvent>,
    session: &mut Session,
    runtime: &mut SessionRuntime,
) -> Result<(), AgentError> {
    let wake = forward_child_event(event, events, session, runtime).await?;
    if wake && let Some(children) = role.root_subagents_mut() {
        children.raise_wake();
    }
    Ok(())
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
    subagents: Option<RootSubagents>,
    question_requests: Option<mpsc::Receiver<QuestionMessage>>,
    skills: Arc<crate::skills::SkillCatalog>,
) -> Result<Session, AgentError> {
    let catalog = agent_catalog.as_deref();
    let mut owned_session = initial_session;
    let session = &mut owned_session;
    // Built once from the session's own kind: a delegated child never receives
    // a `RootSubagents`, so `subagents` only makes sense in the `Root` role;
    // handing one to a delegated session is rejected here, not dropped.
    let mut role = match session.kind() {
        SessionKind::Root => LoopRole::Root(subagents),
        SessionKind::Delegated(_) if subagents.is_some() => {
            return Err(AgentError::Config(
                "a delegated child session cannot own a subagent coordinator".into(),
            ));
        }
        SessionKind::Delegated(_) => LoopRole::Child(ChildRun {
            provider_failure: None,
        }),
    };
    let mut owned_questions = QuestionService::new(question_requests);
    let questions = &mut owned_questions;
    let finished = async {
    if prompt_modes.get(&initial_mode_id).is_none() {
        return Err(AgentError::Config(format!(
            "unsupported mode '{initial_mode_id}'"
        )));
    }
    let scheduler = shared_admission.map_or_else(
        || Scheduler::with_limits(tool_limits.concurrent_tools, &tool_limits),
        |admission| Scheduler::with_shared_admission_and_limits(admission, &tool_limits),
    );
    session.replace_settings(initial_settings.clone());
    let mut state = LoopState {
        work: WorkState::new(scheduler, has_user_turn_provider_start(session)),
        call: CallState::new(),
        mode: ModeState {
            settings: initial_settings,
            active_id: initial_mode_id,
        },
    };
    let env = LoopEnv {
        catalog,
        event_tx: &event_tx,
        prompt_modes: &prompt_modes,
        instruction_set: &instruction_set,
        registry: &registry,
        tool_limits: &tool_limits,
        skills: &skills,
    };

    let result: Result<(), AgentError> = async {
    if (!session.turns().is_empty() || !session.pending_restorations().is_empty())
        && !send_snapshot(&event_tx, session).await
    {
        shutdown_active_work(
            session,
            &mut session_runtime,
            &event_tx,
            &mut state.work,
        )
        .await?;
        return Ok(());
    }
    if !send_restored_user_turns(&event_tx, session).await {
        return Ok(());
    }
    if !prepare_activated_session(
        env,
        session,
        &mut session_runtime,
        &mut state.work,
    )
    .await?
    {
        shutdown_active_work(
            session,
            &mut session_runtime,
            &event_tx,
            &mut state.work,
        )
        .await?;
        return Ok(());
    }

    let mut displayed_batch = None;
    let mut last_launch_generation: Option<LaunchGeneration> = None;
    loop {
        match role.root_subagents().map(RootSubagents::signal) {
            Some(ChildSignal::Cancel) => {
                drain_children(
                    role.root_subagents_mut(),
                    session,
                    &mut session_runtime,
                    &event_tx,
                )
                .await?;
            }
            Some(ChildSignal::Wake) => {
                state.work.allow_startup_call = true;
            }
            Some(ChildSignal::Idle) | None => {}
        }
        if let Some(children) = role.root_subagents_mut() {
            let call_ids_len = state.call.tools().map_or(0, |calls| calls.call_ids.len());
            let generation = (
                session.id(),
                state.mode.settings.model.clone(),
                state.mode.active_id.clone(),
                call_ids_len,
            );
            if launch_context_stale(last_launch_generation.as_ref(), &generation) {
                let mode = prompt_modes.get(&state.mode.active_id).expect("validated prompt mode").clone();
                let context = LaunchContext {
                    provider: children.provider().to_owned(), settings: state.mode.settings.clone(),
                    tools: Arc::new(registry.for_child(mode.id(), None)), mode,
                    instructions: instruction_set.clone(),
                };
                let tool_call_ids = state
                    .call
                    .tools()
                    .map(|calls| {
                        calls
                            .call_ids
                            .iter()
                            .map(|(call_id, item)| (*item, call_id.clone()))
                            .collect()
                    })
                    .unwrap_or_default();
                children.refresh(session, context, tool_call_ids).await?;
                last_launch_generation = Some(generation);
            }
        }
        if matches!(role, LoopRole::Child(_)) && !state.call.is_streaming() && state.work.scheduler.is_idle()
            && !session.has_active_assistant_turn() && !state.work.allow_startup_call {
            break;
        }
        questions.reconcile(session);
        while questions.has_events() {
            let Ok(permit) = event_tx.try_reserve() else {
                break;
            };
            questions.deliver(permit);
        }
        let batch = state.call.tools().and_then(|calls| calls.approval_batch(session));
        if batch != displayed_batch {
            if !send_approval_batch(&event_tx, batch.clone()).await {
                shutdown_active_work(
                    session,
                    &mut session_runtime,
                    &event_tx,
                    &mut state.work,
                )
                .await?;
                return Ok(());
            }
            displayed_batch = batch;
        }
        if state.work.allow_startup_call
            && !questions.has_events()
            && displayed_batch.is_none()
            && !state.call.is_streaming()
            && !session.is_in_flight()
            && can_start_provider_call(session)
        {
            match wait_for_stream_start(
                &mut role,
                env,
                &provider,
                session,
                &mut session_runtime,
                &mut command_rx,
                &mut state,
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
                        state.call.calls_this_turn = 0;
                    }
                    let tools = ToolCallAssembly::new(
                        registry.clone(),
                        tool_names,
                        tool_limits.clone(),
                        state.call.calls_this_turn,
                    );
                    state.call.start_stream(stream, tools);
                }
                StartupAction::Aborted => {}
                StartupAction::Exit(submission_id) => {
                    let shutdown = shutdown_active_work(
                        session,
                        &mut session_runtime,
                        &event_tx,
                        &mut state.work,
                    )
                    .await;
                    acknowledge_exit(&event_tx, submission_id, shutdown).await?;
                    return Ok(());
                }
                StartupAction::Shutdown => {
                    shutdown_active_work(
                        session,
                        &mut session_runtime,
                        &event_tx,
                        &mut state.work,
                    )
                    .await?;
                    return Ok(());
                }
            }
            continue;
        }

        let CallPhase::Streaming { stream, tools } = &mut state.call.phase else {
            if !state.work.scheduler.is_idle() {
                tokio::select! {
                    biased;
                    _ = event_tx.closed() => {
                        shutdown_active_work(
                            session,
                            &mut session_runtime,
                            &event_tx,
                            &mut state.work,
                        ).await?;
                        return Ok(());
                    }
                    cmd = command_rx.recv() => {
                        let Some(cmd) = cmd else {
                            shutdown_active_work(
                                session,
                                &mut session_runtime,
                                &event_tx,
                                &mut state.work,
                            ).await?;
                            return Ok(());
                        };
                        if let Command::QuestionResponse(response) = cmd {
                            questions.respond(response);
                            continue;
                        }
                        match process_idle_command(
                &mut role,
                env,
                session,
                &mut session_runtime,
                cmd,
                &mut state,
                        ).await? {
                            IdleAction::Continue => {}
                            IdleAction::Exit(submission_id) => {
                                let shutdown = shutdown_active_work(
                                    session,
                                    &mut session_runtime,
                                    &event_tx,
                                    &mut state.work,
                                ).await;
                                acknowledge_exit(&event_tx, submission_id, shutdown).await?;
                                break;
                            },
                            IdleAction::Shutdown => {
                                shutdown_active_work(
                                    session,
                                    &mut session_runtime,
                                    &event_tx,
                                    &mut state.work,
                                ).await?;
                                break;
                            },
                        }
                        if state.work.scheduler.is_idle() {
                            state.call.clear_interrupt();
                        }
                    }
            child_event = role.next_event() => {
                if let Some(event) = child_event {
                    forward_and_wake(&mut role, event, &event_tx, session, &mut session_runtime).await?;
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
                    scheduler_event = state.work.scheduler.next_event() => {
                        if !handle_scheduler_event(
                            session,
                            &mut session_runtime,
                            &event_tx,
                            &mut state.work,
                            scheduler_event,
                            true,
                        ).await? {
                            cancel_and_drain_scheduler(
                                session,
                                &mut session_runtime,
                                &event_tx,
                                &mut state.work,
                            ).await?;
                            shutdown_without_stream(
                                session,
                                &mut session_runtime,
                                &event_tx,
                            ).await?;
                            return Ok(());
                        }
                        if state.call.interrupt_pending() && state.work.scheduler.is_idle() {
                            session.interrupt_assistant_turn();
                            state.work.allow_startup_call = session.has_ready_user_turn();
                            state.call.clear_interrupt();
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
                        &mut state.work,
                    ).await?;
                    return Ok(());
                }
            child_event = role.next_event() => {
                if let Some(event) = child_event {
                    forward_and_wake(&mut role, event, &event_tx, session, &mut session_runtime).await?;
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
                        &mut state.work,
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
                &mut role,
                env,
                session,
                &mut session_runtime,
                cmd,
                &mut state,
            )
            .await?
            {
                IdleAction::Continue => {}
                IdleAction::Exit(submission_id) => {
                    let shutdown = shutdown_active_work(
                        session,
                        &mut session_runtime,
                        &event_tx,
                        &mut state.work,
                    )
                    .await;
                    acknowledge_exit(&event_tx, submission_id, shutdown).await?;
                    break;
                }
                IdleAction::Shutdown => {
                    shutdown_active_work(
                        session,
                        &mut session_runtime,
                        &event_tx,
                        &mut state.work,
                    )
                    .await?;
                    break;
                }
            }
            if state.work.scheduler.is_idle() {
                state.call.clear_interrupt();
            }
            continue;
        };

        tokio::select! {
            biased;
            _ = event_tx.closed() => {
                shutdown_active_work(
                    session,
                    &mut session_runtime,
                    &event_tx,
                    &mut state.work,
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
                    state.call.cancel_stream();
                }
                match process_stream_command(
                    &mut role,
                    env,
                    session,
                    &mut session_runtime,
                    cmd,
                    &mut state,
                ).await? {
                    StreamCommandAction::Continue => {}
                    StreamCommandAction::DropStream => {
                        state.call.drop_all();
                    }
                    StreamCommandAction::Exit(submission_id) => {
                        let shutdown = shutdown_active_work(
                            session,
                            &mut session_runtime,
                            &event_tx,
                            &mut state.work,
                        ).await;
                        if shutdown.is_ok() {
                            let _ = send_snapshot(&event_tx, session).await;
                        }
                        acknowledge_exit(&event_tx, submission_id, shutdown).await?;
                        return Ok(());
                    },
                    StreamCommandAction::Shutdown { emit_snapshot } => {
                        shutdown_active_work(
                            session,
                            &mut session_runtime,
                            &event_tx,
                            &mut state.work,
                        ).await?;
                        if emit_snapshot {
                            let _ = send_snapshot(&event_tx, session).await;
                        }
                        return Ok(());
                    },
                }
            }
            maybe_event = stream.next() => {
                if let LoopRole::Child(child_run) = &mut role {
                    match &maybe_event {
                        Some(ProviderEvent::Error(error)) => { child_run.provider_failure.get_or_insert_with(|| error.to_string()); },
                        None => { child_run.provider_failure.get_or_insert_with(|| "provider stream ended without a terminal event".into()); },
                        _ => {},
                    }
                }
                let action = handle_stream_event(session, &mut session_runtime, maybe_event, &event_tx, tools, &mut state.work).await?;
                if let LoopRole::Child(child_run) = &mut role
                    && tools.overflowed()
                    && child_run.provider_failure.is_none()
                {
                    child_run.provider_failure = Some(TOOL_CALL_LIMIT_ERROR.into());
                }
                match action {
                    StreamEventAction::Continue => {}
                    StreamEventAction::DropStream {
                        interrupt_after_tools_settle,
                    } => {
                        state.call.end_stream(interrupt_after_tools_settle);
                    }
                    StreamEventAction::Shutdown => {
                        shutdown_active_work(
                            session,
                            &mut session_runtime,
                            &event_tx,
                            &mut state.work,
                        ).await?;
                        break;
                    },
                }
            }
            child_event = role.next_event() => {
                if let Some(event) = child_event {
                    forward_and_wake(&mut role, event, &event_tx, session, &mut session_runtime).await?;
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
            scheduler_event = state.work.scheduler.next_event(), if !state.work.scheduler.is_idle() => {
                if !handle_scheduler_event(
                    session,
                    &mut session_runtime,
                    &event_tx,
                    &mut state.work,
                    scheduler_event,
                    true,
                ).await? {
                    shutdown_active_work(
                        session,
                        &mut session_runtime,
                        &event_tx,
                        &mut state.work,
                    ).await?;
                    return Ok(());
                }
            }
        }
    }

    Ok(())
    }.await;

    // Both cleanup steps must run even if one fails, and neither may replace `result`:
    // the loop's own outcome is what the caller (and delegated-settlement below) needs.
    let drain_result = drain_children(
        role.root_subagents_mut(),
        session,
        &mut session_runtime,
        &event_tx,
    )
    .await;
    let shutdown_result = match &mut role {
        LoopRole::Root(subagents) => match subagents.take() {
            Some(children) => children.shutdown().await,
            None => Ok(()),
        },
        LoopRole::Child(_) => Ok(()),
    };
    let cleanup = drain_result.and(shutdown_result);

    if let LoopRole::Child(child_run) = &role {
        // Even error exits must allow already-committing tools to finish before settlement.
        let drained = cancel_and_drain_scheduler(
            session,
            &mut session_runtime,
            &event_tx,
            &mut state.work,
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
        let outcome = settle_outcome(
            failure,
            child_run.provider_failure.clone(),
            completed,
            response,
        );
        session.interrupt_assistant_turn();
        session
            .settle_delegation(outcome)
            .map_err(|error| AgentError::Other(error.to_string()))?;
        persist_required(&mut session_runtime, session, &event_tx).await?;
        let _ = send_snapshot(&event_tx, session).await;
        return Ok(());
    }
    result.and(cleanup)
    }.await;
    questions.finish(session, &finished, &event_tx).await;
    finished.map(|_| owned_session)
}

/// Precedence for a delegated child's settled outcome, pure and independent
/// of the loop so it can be exercised directly instead of only through a full
/// run: a loop error (from the loop's own `result`) or a drain error (from
/// draining the scheduler during shutdown) always wins, since they describe
/// what actually happened; next a recorded provider failure (stream error,
/// unterminated stream, or tool-call-limit overflow); then `completed`
/// selects `Completed` vs `Cancelled`.
fn settle_outcome(
    failure: Option<&AgentError>,
    provider_failure: Option<String>,
    completed: bool,
    response: String,
) -> crate::agent::types::RunOutcome {
    if let Some(error) = failure {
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
    }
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
                    crate::agent::types::Item::Response(response) => Some(response.text()),
                    _ => None,
                })
                .collect::<String>()
        });
    match after_last_tool {
        Some(text) if !text.trim().is_empty() => text,
        _ => turn.response_text(),
    }
}

/// What the calling phase does after one raw submission was handled.
enum SubmissionStep {
    /// Accepted or rejected; nothing further for the phase to do.
    Done,
    /// The UI event channel closed; the phase should shut down.
    Closed,
    /// The submission resolved to a built-in the phase must execute.
    Builtin(BuiltinCommand),
}

/// Resolves one raw Composer submission exactly once. Failures never mutate the
/// Session; ordinary input and Skill requests take the durable enqueue path.
async fn handle_submission(
    env: LoopEnv<'_>,
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    work: &mut WorkState,
    submission_id: SubmissionId,
    text: &str,
) -> Result<SubmissionStep, AgentError> {
    match resolve_submission(text, env.skills) {
        Err(error) => {
            let sent = env
                .event_tx
                .send(AgentEvent::SubmissionFailed {
                    submission_id,
                    error: error.into(),
                })
                .await
                .is_ok();
            Ok(if sent {
                SubmissionStep::Done
            } else {
                SubmissionStep::Closed
            })
        }
        Ok(ResolvedSubmission::UserInput(message)) => {
            let open =
                enqueue_user_message(env, session, session_runtime, work, submission_id, message)
                    .await?;
            Ok(if open {
                SubmissionStep::Done
            } else {
                SubmissionStep::Closed
            })
        }
        Ok(ResolvedSubmission::Builtin(command)) => Ok(SubmissionStep::Builtin(command)),
    }
}

/// Who asked for a new Session, and so who is owed an acknowledgement once the
/// fresh Session's snapshot has been sent.
#[derive(Clone, Copy)]
enum Requester {
    /// The `NewSession` command: nothing to acknowledge.
    Command,
    /// A `/clear` submission awaiting `Accepted(Builtin(NewSession))`.
    Submission(SubmissionId),
}

/// Sends a built-in's acceptance. Returns false when the UI event channel is closed.
async fn send_builtin_accepted(
    event_tx: &mpsc::Sender<AgentEvent>,
    submission_id: SubmissionId,
    command: BuiltinCommand,
) -> bool {
    event_tx
        .send(AgentEvent::SubmissionAccepted {
            submission_id,
            accepted: AcceptedSubmission::Builtin(command),
        })
        .await
        .is_ok()
}

/// Acknowledges a `/clear` after the new Session's snapshot. False if the channel closed.
async fn acknowledge_new_session(
    event_tx: &mpsc::Sender<AgentEvent>,
    requester: Requester,
) -> bool {
    match requester {
        Requester::Command => true,
        Requester::Submission(id) => {
            send_builtin_accepted(event_tx, id, BuiltinCommand::NewSession).await
        }
    }
}

/// Reports the outcome of shutdown work for a `/quit` submission: accepted once
/// shutdown (including final persistence) succeeded, failed otherwise.
async fn acknowledge_exit(
    event_tx: &mpsc::Sender<AgentEvent>,
    submission_id: SubmissionId,
    shutdown: Result<(), AgentError>,
) -> Result<(), AgentError> {
    match shutdown {
        Ok(()) => {
            let _ = send_builtin_accepted(event_tx, submission_id, BuiltinCommand::Exit).await;
            Ok(())
        }
        Err(error) => {
            let _ = event_tx
                .send(AgentEvent::SubmissionFailed {
                    submission_id,
                    error: error.clone(),
                })
                .await;
            Err(error)
        }
    }
}

/// Runs a resolved built-in in whichever phase received it. Pickers are only
/// relayed; `/clear` and `/quit` return for the phase to execute.
enum BuiltinStep {
    /// Handled here (picker acknowledged); the phase carries on.
    Done,
    /// The UI event channel closed.
    Closed,
    NewSession,
    Exit,
}

async fn run_builtin(
    event_tx: &mpsc::Sender<AgentEvent>,
    submission_id: SubmissionId,
    command: BuiltinCommand,
) -> BuiltinStep {
    match command {
        BuiltinCommand::OpenPicker(_) => {
            if send_builtin_accepted(event_tx, submission_id, command).await {
                BuiltinStep::Done
            } else {
                BuiltinStep::Closed
            }
        }
        BuiltinCommand::NewSession => BuiltinStep::NewSession,
        BuiltinCommand::Exit => BuiltinStep::Exit,
    }
}

fn child_command_allowed(session: &Session, command: &Command) -> bool {
    matches!(session.kind(), SessionKind::Root)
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
    /// `/quit`: shut down, then acknowledge the submission.
    Exit(SubmissionId),
}

// Recovered Pending input has never been submitted, so it can still accumulate
// input while preparation runs. Ready snapshots from earlier submissions stay closed.
async fn prepare_activated_session(
    env: LoopEnv<'_>,
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    work: &mut WorkState,
) -> Result<bool, AgentError> {
    let LoopEnv {
        catalog, event_tx, ..
    } = env;
    if matches!(session.kind(), SessionKind::Root) && !session.turns().is_empty() {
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
    work.allow_startup_call = has_user_turn_provider_start(session);
    let Some(turn_id) = session.pending_user_turn_id() else {
        return Ok(true);
    };
    session.reopen_accumulation(turn_id);
    let needs_preparation = session.turns().iter().any(|turn| match turn {
        Turn::User(user) if user.id() == turn_id => user.items().iter().any(|item| {
            item.skill_request().is_some()
                || !parse_file_references_with_catalog(item.text(), catalog).is_empty()
        }),
        _ => false,
    });
    let rejection = prepare_user_turn(
        env,
        session,
        session_runtime,
        work,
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
                matches!(turn, Turn::User(user) if user.id() == turn_id && user.status() == UserTurnStatus::Ready)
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
        session
            .create_pending_user_turn(message)
            .map_err(map_user_turn_update_error)?
    };
    Ok(turn_id)
}

async fn enqueue_user_message(
    env: LoopEnv<'_>,
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    work: &mut WorkState,
    submission_id: SubmissionId,
    message: UserMessage,
) -> Result<bool, AgentError> {
    let LoopEnv {
        catalog, event_tx, ..
    } = env;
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
        .send(AgentEvent::SubmissionAccepted {
            submission_id,
            accepted: AcceptedSubmission::UserTurn,
        })
        .await
        .is_err()
    {
        return Ok(false);
    }

    let needs_preparation = session
        .turns()
        .iter()
        .find_map(|turn| match turn {
            Turn::User(user) if user.id() == turn_id => {
                Some(user.items().last().is_some_and(|item| {
                    item.skill_request().is_some()
                        || !parse_file_references_with_catalog(item.text(), catalog).is_empty()
                }))
            }
            Turn::User(_) | Turn::Assistant(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => {
                None
            }
        })
        .ok_or_else(|| AgentError::Other("enqueued user turn is missing".to_string()))?;
    let rejection = prepare_user_turn(
        env,
        session,
        session_runtime,
        work,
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

async fn prepare_user_turn(
    env: LoopEnv<'_>,
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    work: &mut WorkState,
    turn_id: crate::agent::types::TurnId,
    needs_preparation: bool,
) -> Result<Option<AgentEvent>, AgentError> {
    let LoopEnv {
        catalog,
        event_tx,
        registry,
        tool_limits,
        ..
    } = env;
    let status = session
        .turns()
        .iter()
        .find_map(|turn| match turn {
            Turn::User(user) if user.id() == turn_id => Some(user.status()),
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
        work.allow_startup_call = has_user_turn_provider_start(session);
        return Ok(None);
    }
    if work
        .materialization
        .as_ref()
        .is_none_or(|coordinator| coordinator.turn_id() != turn_id)
    {
        work.materialization = Some(MaterializationCoordinator::new(turn_id));
    }
    let turn = session
        .turns()
        .iter()
        .find_map(|turn| match turn {
            Turn::User(user) if user.id() == turn_id => Some(user),
            Turn::User(_) | Turn::Assistant(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => {
                None
            }
        })
        .ok_or_else(|| AgentError::Other("materializing user turn is missing".to_string()))?;
    let update = work
        .materialization
        .as_mut()
        .expect("materialization coordinator was initialized")
        .prepare_with_catalog(turn, registry, tool_limits, catalog);
    for invocation in update.invocations {
        work.scheduler.admit_user_materialization(invocation);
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
                &mut work.materialization,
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
                &mut work.materialization,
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
    work.allow_startup_call = has_user_turn_provider_start(session);
    Ok(rejection)
}

fn revert_submitting_user_turns(session: &mut Session) -> Result<(), AgentError> {
    session
        .revert_submitting_user_turns_to_ready(&session.submitting_user_turn_ids())
        .map_err(map_user_turn_update_error)
}

#[allow(clippy::too_many_arguments)]
async fn wait_for_stream_start<P: Provider>(
    role: &mut LoopRole,
    env: LoopEnv<'_>,
    provider: &P,
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    command_rx: &mut mpsc::UnboundedReceiver<Command>,
    state: &mut LoopState,
    questions: &mut QuestionService,
) -> Result<StartupAction, AgentError> {
    let LoopEnv {
        event_tx,
        prompt_modes,
        instruction_set,
        registry,
        tool_limits,
        ..
    } = env;
    let LoopState { work, mode, .. } = state;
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
    // it jump ahead of that reaction in every later prompt, so leave the signal
    // alone (a pending Wake stays set): `can_start_provider_call` still starts a
    // fresh call for it once the continuation's turn finalizes.
    if !continuation_start {
        session.select_child_results(session.has_submitting_user_turn());
        if let Some(children) = role.root_subagents_mut() {
            children.clear_wake();
        }
    }
    persist_required(session_runtime, session, event_tx).await?;
    if !send_snapshot(event_tx, session).await {
        return Ok(StartupAction::Shutdown);
    }
    let startup_mode = prompt_modes
        .get(&mode.active_id)
        .ok_or_else(|| AgentError::Config(format!("unsupported mode '{}'", mode.active_id)))?;
    let startup_prompt = prompt_projection_with_limits(
        startup_mode,
        instruction_set,
        session,
        registry,
        tool_limits,
    );
    let startup_settings = mode.settings.clone();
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
                    Some(command) => match route_command(role.root_subagents_mut(), session.id(), command, event_tx).await {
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
                    Some(Command::SubmitComposer { submission_id, text }) => {
                        match handle_submission(env, session, session_runtime, work, submission_id, &text).await? {
                            SubmissionStep::Done => {}
                            SubmissionStep::Closed => return Ok(StartupAction::Shutdown),
                            SubmissionStep::Builtin(command) => {
                                match run_builtin(event_tx, submission_id, command).await {
                                    BuiltinStep::Done => {}
                                    BuiltinStep::Closed => return Ok(StartupAction::Shutdown),
                                    BuiltinStep::NewSession => {
                                        drop(startup);
                                        return startup_new_session(
                                            role, session, session_runtime, event_tx, work, mode,
                                            continuation_start, Requester::Submission(submission_id),
                                        ).await;
                                    }
                                    BuiltinStep::Exit => {
                                        drop(startup);
                                        cancel_children(role.root_subagents_mut(), event_tx).await;
                                        return Ok(StartupAction::Exit(submission_id));
                                    }
                                }
                            }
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
                        restore_cancelled_materialization(session, session_runtime, event_tx, &mut work.materialization).await?;
                        cancel_and_drain_scheduler(
                            session,
                            session_runtime,
                            event_tx,
                            work,
                        )
                        .await?;
                        if continuation_start {
                            session.interrupt_assistant_turn();
                            work.allow_startup_call = session.has_ready_user_turn();
                        } else {
                            if session.has_submitting_user_turn() {
                                revert_submitting_user_turns(session)?;
                            }
                            work.allow_startup_call = false;
                        }
                        persist_boundary(session_runtime, session, event_tx).await;
                        if !send_snapshot(event_tx, session).await {
                            return Ok(StartupAction::Shutdown);
                        }
                        return Ok(StartupAction::Aborted);
                    }
                    Some(Command::Shutdown) => return Ok(StartupAction::Shutdown),
                    Some(Command::NewSession) => {
                        drop(startup);
                        return startup_new_session(
                            role, session, session_runtime, event_tx, work, mode,
                            continuation_start, Requester::Command,
                        ).await;
                    }
                    Some(Command::SetModel(model)) => {
                        mode.settings.model = model.clone();
                        session.set_model(model);
                        if !send_snapshot(event_tx, session).await {
                            return Ok(StartupAction::Shutdown);
                        }
                    }
                    Some(Command::SetMode(mode_id)) => {
                        match set_active_mode(prompt_modes, &mut mode.active_id, mode_id) {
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
                    None => return Ok(StartupAction::Shutdown),
                }
            }
            child_event = role.next_event() => {
                if let Some(event) = child_event {
                    forward_and_wake(role, event, event_tx, session, session_runtime).await?;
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
            scheduler_event = work.scheduler.next_event(), if !work.scheduler.is_idle() => {
                if !handle_scheduler_event(
                    session, session_runtime, event_tx, work, scheduler_event, true,
                ).await? {
                    return Ok(StartupAction::Shutdown);
                }
            }
        }
    }
}

/// Replaces the Session while the startup call is pending. The caller has already
/// dropped the pending provider future.
#[allow(clippy::too_many_arguments)]
async fn startup_new_session(
    role: &mut LoopRole,
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    event_tx: &mpsc::Sender<AgentEvent>,
    work: &mut WorkState,
    mode: &ModeState,
    continuation_start: bool,
    requester: Requester,
) -> Result<StartupAction, AgentError> {
    session.revert_child_results();
    signal_child_cancellation(role.root_subagents_mut())?;
    cancel_and_drain_scheduler(session, session_runtime, event_tx, work).await?;
    if continuation_start {
        session.interrupt_assistant_turn();
    } else {
        recover_startup_gap_user_turn(session)?;
    }
    if !session.turns().is_empty() {
        persist_required(session_runtime, session, event_tx).await?;
    }
    drain_children(
        role.root_subagents_mut(),
        session,
        session_runtime,
        event_tx,
    )
    .await?;
    *session = session_runtime.begin_new_session(mode.settings.clone());
    work.allow_startup_call = false;
    if !send_snapshot(event_tx, session).await
        || !acknowledge_new_session(event_tx, requester).await
    {
        return Ok(StartupAction::Shutdown);
    }
    Ok(StartupAction::Aborted)
}

enum IdleAction {
    Continue,
    Shutdown,
    /// `/quit`: shut down, then acknowledge the submission.
    Exit(SubmissionId),
}

async fn process_idle_command(
    role: &mut LoopRole,
    env: LoopEnv<'_>,
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    cmd: Command,
    state: &mut LoopState,
) -> Result<IdleAction, AgentError> {
    let LoopEnv {
        event_tx,
        prompt_modes,
        ..
    } = env;
    let LoopState { work, call, mode } = state;
    let Some(cmd) = route_command(role.root_subagents_mut(), session.id(), cmd, event_tx).await
    else {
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
        Command::SubmitComposer {
            submission_id,
            text,
        } => {
            match handle_submission(env, session, session_runtime, work, submission_id, &text)
                .await?
            {
                SubmissionStep::Done => {}
                SubmissionStep::Closed => return Ok(IdleAction::Shutdown),
                SubmissionStep::Builtin(command) => {
                    match run_builtin(event_tx, submission_id, command).await {
                        BuiltinStep::Done => {}
                        BuiltinStep::Closed => return Ok(IdleAction::Shutdown),
                        BuiltinStep::NewSession => {
                            return idle_new_session(
                                role,
                                session,
                                session_runtime,
                                event_tx,
                                work,
                                mode,
                                Requester::Submission(submission_id),
                            )
                            .await;
                        }
                        BuiltinStep::Exit => {
                            cancel_children(role.root_subagents_mut(), event_tx).await;
                            return Ok(IdleAction::Exit(submission_id));
                        }
                    }
                }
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
                work.allow_startup_call = true;
            } else if session.has_assistant_continuation_ready() {
                work.allow_startup_call = true;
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
                call.tools().and_then(|calls| calls.approval_batch(session)),
            )
            .await
            {
                return Ok(IdleAction::Shutdown);
            }
            Ok(IdleAction::Continue)
        }
        Command::ExecuteApprovedTools => {
            let Some(tool_calls) = call.tools_mut() else {
                if !send_error(event_tx, AgentError::Other("no approval batch".to_string())).await {
                    return Ok(IdleAction::Shutdown);
                }
                return Ok(IdleAction::Continue);
            };
            match tool_calls.execute_approved(session, &mut work.scheduler) {
                Ok(()) => {
                    if !send_approval_batch(event_tx, None).await {
                        return Ok(IdleAction::Shutdown);
                    }
                    for invocation in tool_calls.take_admissible() {
                        work.scheduler.admit(invocation);
                    }
                    persist_boundary(session_runtime, session, event_tx).await;
                    if session.has_ready_user_turn() && !session.has_open_tool_item() {
                        session.interrupt_assistant_turn();
                        work.allow_startup_call = true;
                    } else if session.has_assistant_continuation_ready() {
                        work.allow_startup_call = true;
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
                &mut work.materialization,
            )
            .await?;
            if session.has_active_assistant_turn() || had_materialization {
                cancel_and_drain_scheduler(session, session_runtime, event_tx, work).await?;
                session.interrupt_assistant_turn();
                work.allow_startup_call = session.has_ready_user_turn();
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
            idle_new_session(
                role,
                session,
                session_runtime,
                event_tx,
                work,
                mode,
                Requester::Command,
            )
            .await
        }
        Command::SetModel(model) => {
            mode.settings.model = model.clone();
            session.set_model(model);
            if !send_snapshot(event_tx, session).await {
                return Ok(IdleAction::Shutdown);
            }
            Ok(IdleAction::Continue)
        }
        Command::SetMode(mode_id) => {
            match set_active_mode(prompt_modes, &mut mode.active_id, mode_id) {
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
    }
}

async fn idle_new_session(
    role: &mut LoopRole,
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    event_tx: &mpsc::Sender<AgentEvent>,
    work: &mut WorkState,
    mode: &ModeState,
    requester: Requester,
) -> Result<IdleAction, AgentError> {
    session.revert_child_results();
    signal_child_cancellation(role.root_subagents_mut())?;
    cancel_and_drain_scheduler(session, session_runtime, event_tx, work).await?;
    session.interrupt_assistant_turn();
    if !session.turns().is_empty() {
        persist_required(session_runtime, session, event_tx).await?;
    }
    drain_children(
        role.root_subagents_mut(),
        session,
        session_runtime,
        event_tx,
    )
    .await?;
    *session = session_runtime.begin_new_session(mode.settings.clone());
    work.allow_startup_call = false;
    if !send_approval_batch(event_tx, None).await
        || !send_snapshot(event_tx, session).await
        || !acknowledge_new_session(event_tx, requester).await
    {
        return Ok(IdleAction::Shutdown);
    }
    Ok(IdleAction::Continue)
}

enum StreamCommandAction {
    Continue,
    DropStream,
    Shutdown {
        emit_snapshot: bool,
    },
    /// `/quit`: shut down, then acknowledge the submission.
    Exit(SubmissionId),
}

async fn process_stream_command(
    role: &mut LoopRole,
    env: LoopEnv<'_>,
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    cmd: Option<Command>,
    state: &mut LoopState,
) -> Result<StreamCommandAction, AgentError> {
    let LoopEnv {
        event_tx,
        prompt_modes,
        ..
    } = env;
    let LoopState { work, mode, .. } = state;
    let cmd = match cmd {
        Some(command) => {
            match route_command(role.root_subagents_mut(), session.id(), command, event_tx).await {
                Some(command) => Some(command),
                None => return Ok(StreamCommandAction::Continue),
            }
        }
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
        Some(Command::SubmitComposer {
            submission_id,
            text,
        }) => {
            let closed = Ok(StreamCommandAction::Shutdown {
                emit_snapshot: false,
            });
            match handle_submission(env, session, session_runtime, work, submission_id, &text)
                .await?
            {
                SubmissionStep::Done => {}
                SubmissionStep::Closed => return closed,
                SubmissionStep::Builtin(command) => {
                    match run_builtin(event_tx, submission_id, command).await {
                        BuiltinStep::Done => {}
                        BuiltinStep::Closed => return closed,
                        BuiltinStep::NewSession => {
                            return stream_new_session(
                                role,
                                session,
                                session_runtime,
                                event_tx,
                                work,
                                mode,
                                Requester::Submission(submission_id),
                            )
                            .await;
                        }
                        BuiltinStep::Exit => {
                            cancel_children(role.root_subagents_mut(), event_tx).await;
                            return Ok(StreamCommandAction::Exit(submission_id));
                        }
                    }
                }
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
            restore_cancelled_materialization(
                session,
                session_runtime,
                event_tx,
                &mut work.materialization,
            )
            .await?;
            cancel_and_drain_scheduler(session, session_runtime, event_tx, work).await?;
            if session.has_submitting_user_turn() && !session.has_active_assistant_turn() {
                recover_startup_gap_user_turn(session)?;
                work.allow_startup_call = false;
            } else {
                session.interrupt_assistant_turn();
                work.allow_startup_call = session.has_ready_user_turn();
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
            stream_new_session(
                role,
                session,
                session_runtime,
                event_tx,
                work,
                mode,
                Requester::Command,
            )
            .await
        }
        Some(Command::SetModel(model)) => {
            mode.settings.model = model.clone();
            session.set_model(model);
            if !send_snapshot(event_tx, session).await {
                return Ok(StreamCommandAction::Shutdown {
                    emit_snapshot: false,
                });
            }
            Ok(StreamCommandAction::Continue)
        }
        Some(Command::SetMode(mode_id)) => {
            match set_active_mode(prompt_modes, &mut mode.active_id, mode_id) {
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
        None => Ok(StreamCommandAction::Shutdown {
            emit_snapshot: true,
        }),
    }
}

async fn stream_new_session(
    role: &mut LoopRole,
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    event_tx: &mpsc::Sender<AgentEvent>,
    work: &mut WorkState,
    mode: &ModeState,
    requester: Requester,
) -> Result<StreamCommandAction, AgentError> {
    session.revert_child_results();
    signal_child_cancellation(role.root_subagents_mut())?;
    cancel_and_drain_scheduler(session, session_runtime, event_tx, work).await?;
    if session.has_submitting_user_turn() && !session.has_active_assistant_turn() {
        recover_startup_gap_user_turn(session)?;
    } else {
        session.interrupt_assistant_turn();
    }
    persist_required(session_runtime, session, event_tx).await?;
    drain_children(
        role.root_subagents_mut(),
        session,
        session_runtime,
        event_tx,
    )
    .await?;
    *session = session_runtime.begin_new_session(mode.settings.clone());
    work.allow_startup_call = false;
    if !send_snapshot(event_tx, session).await
        || !acknowledge_new_session(event_tx, requester).await
    {
        return Ok(StreamCommandAction::Shutdown {
            emit_snapshot: false,
        });
    }
    Ok(StreamCommandAction::DropStream)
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

fn map_assistant_turn_update_error(
    err: crate::agent::types::AssistantTurnUpdateError,
) -> AgentError {
    AgentError::Other(format!("assistant turn update failed: {err:?}"))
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
    /// The provider stream is over. `interrupt_after_tools_settle` asks the
    /// loop to interrupt the assistant turn once the tools still running from
    /// it have settled (set when the call limit overflowed with tools open).
    DropStream {
        interrupt_after_tools_settle: bool,
    },
    Shutdown,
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
        if user.id() == turn_id && user.status() == UserTurnStatus::Materializing)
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

async fn handle_stream_event(
    session: &mut Session,
    session_runtime: &mut SessionRuntime,
    maybe_event: Option<ProviderEvent>,
    event_tx: &mpsc::Sender<AgentEvent>,
    tool_calls: &mut ToolCallAssembly,
    work: &mut WorkState,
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
    let mut interrupt_after_tools_settle = false;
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
                work.scheduler.admit(invocation);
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
                work.scheduler.admit(invocation);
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
                work.scheduler.admit(invocation);
            }
            if overflowed {
                let _ = session.await_tool_response();
                if session.has_open_tool_item() {
                    interrupt_after_tools_settle = true;
                    work.allow_startup_call = false;
                } else {
                    session.interrupt_assistant_turn();
                    work.allow_startup_call = session.has_ready_user_turn();
                }
            } else if session.has_open_tool_item() || had_tool_calls {
                let _ = session.await_tool_response();
                if session.has_ready_user_turn() && !session.has_open_tool_item() {
                    session.interrupt_assistant_turn();
                    work.allow_startup_call = true;
                } else if session.has_assistant_continuation_ready() {
                    work.allow_startup_call = true;
                }
            } else {
                session
                    .finalize_assistant_turn()
                    .map_err(map_assistant_turn_update_error)?;
                work.allow_startup_call = session.has_ready_user_turn();
            }
            persist_boundary(session_runtime, session, event_tx).await;
            let _ = stop_reason;
            if !send_snapshot(event_tx, session).await {
                return Ok(StreamEventAction::Shutdown);
            }
            if !send_approval_batch(event_tx, tool_calls.approval_batch(session)).await {
                return Ok(StreamEventAction::Shutdown);
            }
            Ok(StreamEventAction::DropStream {
                interrupt_after_tools_settle,
            })
        }
        Some(ProviderEvent::Error(err)) => {
            tool_calls.fail_incomplete(session);
            if (session.has_submitting_user_turn() || rejected_children) && !session.is_in_flight()
            {
                if session.has_submitting_user_turn() {
                    revert_submitting_user_turns(session)?;
                }
                work.allow_startup_call = false;
                persist_required(session_runtime, session, event_tx).await?;
                if !send_snapshot(event_tx, session).await {
                    return Ok(StreamEventAction::Shutdown);
                }
                if !send_error(event_tx, AgentError::Provider(err)).await {
                    return Ok(StreamEventAction::Shutdown);
                }
                return Ok(StreamEventAction::DropStream {
                    interrupt_after_tools_settle: false,
                });
            }
            cancel_and_drain_provider_tools(session, session_runtime, event_tx, work).await?;
            session.interrupt_assistant_turn();
            work.allow_startup_call = session.has_ready_user_turn();
            persist_boundary(session_runtime, session, event_tx).await;
            if !send_snapshot(event_tx, session).await {
                return Ok(StreamEventAction::Shutdown);
            }
            if !send_error(event_tx, AgentError::Provider(err)).await {
                return Ok(StreamEventAction::Shutdown);
            }
            Ok(StreamEventAction::DropStream {
                interrupt_after_tools_settle: false,
            })
        }
        None => {
            tool_calls.fail_incomplete(session);
            if (session.has_submitting_user_turn() || rejected_children) && !session.is_in_flight()
            {
                if session.has_submitting_user_turn() {
                    revert_submitting_user_turns(session)?;
                }
                work.allow_startup_call = false;
                persist_required(session_runtime, session, event_tx).await?;
                if !send_snapshot(event_tx, session).await {
                    return Ok(StreamEventAction::Shutdown);
                }
                return Ok(StreamEventAction::DropStream {
                    interrupt_after_tools_settle: false,
                });
            }
            cancel_and_drain_provider_tools(session, session_runtime, event_tx, work).await?;
            session.interrupt_assistant_turn();
            work.allow_startup_call = session.has_ready_user_turn();
            persist_boundary(session_runtime, session, event_tx).await;
            if !send_snapshot(event_tx, session).await {
                return Ok(StreamEventAction::Shutdown);
            }
            Ok(StreamEventAction::DropStream {
                interrupt_after_tools_settle: false,
            })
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
        if self.calls_seen >= self.limits.calls_per_turn.get() {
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
        if arguments.len().saturating_add(delta.len()) > self.limits.arguments_bytes.get() {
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
        if arguments.len() > self.limits.arguments_bytes.get() {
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
                    tool.status() == ToolItemStatus::Pending && tool.canonical_arguments().is_none()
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
        session
            .start_assistant_turn()
            .map_err(map_assistant_turn_update_error)?;
    }
    if session.has_submitting_user_turn()
        && (!session.has_active_assistant_turn() || accepted_child_results)
    {
        session
            .mark_submitting_user_turns_done(&session.submitting_user_turn_ids())
            .map_err(map_user_turn_update_error)?;
        if !session.has_active_assistant_turn() {
            session
                .start_assistant_turn()
                .map_err(map_assistant_turn_update_error)?;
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
        .is_some_and(|metadata| !metadata.is_settled())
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
    work: &mut WorkState,
) -> Result<(), AgentError> {
    session.revert_child_results();
    cancel_and_drain_scheduler(session, session_runtime, event_tx, work).await?;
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
mod harness;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod child_tests;

#[cfg(test)]
mod root_subagent_tests;

#[cfg(test)]
mod submission_tests;
