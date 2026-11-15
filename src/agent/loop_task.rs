use crate::agent::command::submission::{ResolvedSubmission, resolve_submission};
use crate::agent::definitions::AgentCatalog;
use crate::agent::file_reference::parse_file_references_with_catalog;
use crate::agent::materialization::{MaterializationCoordinator, MaterializationOutcome};
use crate::agent::projection::prompt_projection_with_limits;
use crate::agent::protocol::{
    AcceptedSubmission, AgentError, Builtin, Command, Decision, DecisionRejection, ProviderEntry,
    QuestionResponse, SubmissionId, UiPicker,
};
mod root_subagents;
mod scheduler_reducer;
use crate::agent::live_session::LiveSession;
use crate::agent::shell_permissions::{
    LoopRules, PermissionRule, SessionRuleWriter, ShellPermissions, Verdict,
};
use crate::agent::subagents::{ChildEvent, CoordinatorConfig, LaunchContext, SubagentCoordinator};
use crate::agent::tools::subagent::delegation_tools;
use crate::agent::types::{
    ApprovalNote, Approver, CallSettings, ItemId, PromptFailure, PromptKey, Session, SessionKind,
    ToolItemStatus, Turn, UserMessage, UserTurnStatus,
};
use crate::agent::workspace_scope::ReadRoot;
use crate::auth::{CredentialStatus, credential_status};
use crate::config::{
    self, ConfigState, ModelId, ProviderKind, SavedDefaults, Setting, SettingKey, ToolLimits,
};
use crate::instructions::InstructionSet;
use crate::prompt::PromptModeRegistry;
use crate::provider::factory::{ActiveProvider, ProviderPool};
use crate::provider::trait_def::Provider;
use crate::provider::types::ProviderEvent;
#[cfg(test)]
use crate::tool::SchedulerEvent;
use crate::tool::{Scheduler, ToolInvocation, ToolRegistry};
use futures::StreamExt;
use root_subagents::{
    ChildSignal, RootSubagents, drain_children, forward_child_event, route_command,
    signal_child_cancellation,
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
use tokio::task::{JoinError, JoinSet};

/// What the user reads when a provider switch, or `/provider`, arrives during a turn.
const TURN_ACTIVE_REFUSAL: &str = "finish or stop the current turn first";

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
    provider: P,
    initial_settings: CallSettings,
    initial_session: Session,
    live: LiveSession,
    prompt_modes: PromptModeRegistry,
    initial_mode_id: String,
    instruction_set: InstructionSet,
    workspace_root: PathBuf,
    tool_limits: ToolLimits,
) -> Result<(), AgentError> {
    agent_task_with_modes_and_shell(
        command_rx,
        provider,
        initial_settings,
        initial_session,
        live,
        prompt_modes,
        initial_mode_id,
        instruction_set,
        workspace_root,
        crate::project::ClientEnv::capture().shell(),
        tool_limits,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn agent_task_with_modes_and_shell<P: Provider>(
    command_rx: mpsc::UnboundedReceiver<Command>,
    provider: P,
    initial_settings: CallSettings,
    initial_session: Session,
    live: LiveSession,
    prompt_modes: PromptModeRegistry,
    initial_mode_id: String,
    instruction_set: InstructionSet,
    workspace_root: PathBuf,
    shell: PathBuf,
    tool_limits: ToolLimits,
) -> Result<(), AgentError> {
    agent_task_with_skills(
        command_rx,
        provider,
        initial_settings,
        initial_session,
        live,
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
    provider: P,
    initial_settings: CallSettings,
    initial_session: Session,
    live: LiveSession,
    prompt_modes: PromptModeRegistry,
    initial_mode_id: String,
    instruction_set: InstructionSet,
    workspace_root: PathBuf,
    shell: PathBuf,
    tool_limits: ToolLimits,
    skills: Arc<crate::skills::SkillCatalog>,
) -> Result<(), AgentError> {
    let registry = runtime_tools(
        workspace_root,
        shell,
        crate::project::ClientEnv::capture(),
        &tool_limits,
        skills.clone(),
        &[],
        ShellPermissions::prompt_always(),
    )?;
    run_agent_loop(
        command_rx,
        provider,
        initial_settings,
        initial_session,
        live,
        prompt_modes,
        initial_mode_id,
        instruction_set,
        Arc::new(registry),
        tool_limits,
        None,
        None,
        None,
        skills,
        LoopRules::None,
        None,
    )
    .await
    .map(|_| ())
}

pub(crate) fn runtime_tools(
    workspace_root: PathBuf,
    shell: PathBuf,
    env: crate::project::ClientEnv,
    tool_limits: &ToolLimits,
    skills: Arc<crate::skills::SkillCatalog>,
    config_read_roots: &[ReadRoot],
    shell_permissions: ShellPermissions,
) -> Result<ToolRegistry, AgentError> {
    let mut registry = ToolRegistry::default();
    registry
        .register_all(
            crate::tool::file_tools_with_read_roots(
                &workspace_root,
                tool_limits,
                &skills
                    .read_roots()
                    .map(std::path::Path::to_path_buf)
                    .chain(
                        config_read_roots
                            .iter()
                            .map(|root| root.path().to_path_buf()),
                    )
                    .collect::<Vec<_>>(),
            )
            .map_err(|e| AgentError::Config(format!("{e:?}")))?,
        )
        .map_err(|e| AgentError::Config(e.to_string()))?;
    registry
        .register(Arc::new(
            crate::agent::tools::shell::ShellTool::with_permissions(
                workspace_root.clone(),
                shell.clone(),
                env,
                tool_limits,
                shell_permissions,
            ),
        ))
        .map_err(|e| AgentError::Config(e.to_string()))?;
    registry
        .register(Arc::new(crate::tool::SkillTool::new(skills, tool_limits)))
        .map_err(|e| AgentError::Config(e.to_string()))?;
    registry
        .register(Arc::new(crate::agent::tools::todo::TodoTool::default()))
        .map_err(|e| AgentError::Config(e.to_string()))?;
    registry
        .register(Arc::new(crate::agent::tools::question::QuestionTool::new()))
        .map_err(|error| AgentError::Config(error.to_string()))?;
    Ok(registry)
}

#[allow(clippy::too_many_arguments)]
pub async fn agent_task_with_modes_and_tools<P: Provider>(
    command_rx: mpsc::UnboundedReceiver<Command>,
    provider: P,
    initial_settings: CallSettings,
    initial_session: Session,
    live: LiveSession,
    prompt_modes: PromptModeRegistry,
    initial_mode_id: String,
    instruction_set: InstructionSet,
    registry: Arc<ToolRegistry>,
    tool_limits: ToolLimits,
) -> Result<(), AgentError> {
    run_agent_loop(
        command_rx,
        provider,
        initial_settings,
        initial_session,
        live,
        prompt_modes,
        initial_mode_id,
        instruction_set,
        registry,
        tool_limits,
        None,
        None,
        None,
        Arc::default(),
        crate::agent::shell_permissions::LoopRules::None,
        None,
    )
    .await
    .map(|_| ())
}

/// Production root runtime; legacy entry points retain their unscoped event contract.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn agent_task_with_subagents(
    command_rx: mpsc::UnboundedReceiver<Command>,
    provider: Arc<ActiveProvider>,
    providers: ProviderPool,
    auth_path: PathBuf,
    initial_settings: CallSettings,
    initial_session: Session,
    live: LiveSession,
    prompt_modes: PromptModeRegistry,
    initial_mode_id: String,
    instruction_set: InstructionSet,
    registry: Arc<ToolRegistry>,
    tool_limits: ToolLimits,
    catalog: Arc<AgentCatalog>,
    max_children: usize,
    shell_permissions: ShellPermissions,
    rule_writer: SessionRuleWriter,
    skills: Arc<crate::skills::SkillCatalog>,
) -> Result<(), AgentError> {
    let admission = crate::tool::SharedAdmission::new(tool_limits.concurrent_tools);
    let child_shell_rules = shell_permissions.clone();
    let store = live.store().clone();
    let child_catalog = catalog.clone();
    let child_limits = tool_limits.clone();
    let child_admission = admission.clone();
    let child_providers = providers.clone();
    let factory = Box::new(move |delegating_session_id| {
        SubagentCoordinator::new(
            CoordinatorConfig {
                delegating_session_id,
                store: store.clone(),
                catalog: child_catalog.clone(),
                limits: child_limits.clone(),
                admission: child_admission.clone(),
                max_concurrent: max_children,
                shell_rules: child_shell_rules.clone(),
            },
            child_providers.clone(),
        )
    });
    let switch = ProviderSwitch::new(
        {
            let providers = providers.clone();
            move |kind| {
                let providers = providers.clone();
                Box::pin(
                    async move { providers.get(kind.as_str()).await.map_err(AgentError::from) },
                )
            }
        },
        move || {
            let store = match crate::auth::load_auth_store(&auth_path) {
                Ok(store) => store,
                Err(err) => {
                    tracing::warn!(error = %err, "failed to load auth store for provider statuses");
                    Default::default()
                }
            };
            ProviderKind::ALL
                .iter()
                .map(|&kind| {
                    (
                        kind,
                        credential_status(kind, &store, |name| std::env::var(name).ok()),
                    )
                })
                .collect()
        },
    );
    let subagents = RootSubagents::new(initial_session.id(), factory);
    let mut registry = (*registry).clone();
    registry
        .register_all(delegation_tools(&catalog, subagents.binding()))
        .map_err(|error| AgentError::Config(error.to_string()))?;
    run_agent_loop(
        command_rx,
        provider,
        initial_settings,
        initial_session,
        live,
        prompt_modes,
        initial_mode_id,
        instruction_set,
        Arc::new(registry),
        tool_limits,
        Some(admission),
        Some(catalog),
        Some(subagents),
        skills,
        LoopRules::Root {
            reader: shell_permissions,
            writer: rule_writer,
        },
        Some(switch),
    )
    .await
    .map(|_| ())
}

/// Run one fresh delegated assignment, returning only after its terminal outcome is applied to its Session. The child's record is saved by its Live Session, last when that is dropped.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn child_task<P: Provider>(
    command_rx: mpsc::UnboundedReceiver<Command>,
    provider: P,
    session: Session,
    live: LiveSession,
    settings: crate::agent::definitions::ChildSettings,
    limits: ToolLimits,
    admission: crate::tool::SharedAdmission,
    shell_rules: ShellPermissions,
    remember: Option<crate::agent::shell_permissions::RememberSink>,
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
        provider,
        settings.call_settings,
        session,
        live,
        PromptModeRegistry::with_configured(vec![settings.mode]),
        mode_id,
        settings.instructions,
        Arc::new(settings.tools),
        limits,
        Some(admission),
        None,
        None,
        Arc::default(),
        LoopRules::Child(shell_rules, remember),
        None,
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

/// How the root swaps providers at runtime: builds the provider for a kind, and
/// reports each kind's local Credential status. Closures follow the seam of
/// `SubagentCoordinator::start_with`; `None` in the loop means "unavailable".
pub(crate) struct ProviderSwitch<P> {
    resolve: Box<dyn Fn(ProviderKind) -> ProviderFuture<P> + Send + Sync>,
    statuses: Box<ProviderStatuses>,
}

type ProviderStatuses = dyn Fn() -> Vec<(ProviderKind, CredentialStatus)> + Send + Sync;

type ProviderFuture<P> = Pin<Box<dyn std::future::Future<Output = Result<P, AgentError>> + Send>>;

impl<P> ProviderSwitch<P> {
    pub(crate) fn new(
        resolve: impl Fn(ProviderKind) -> ProviderFuture<P> + Send + Sync + 'static,
        statuses: impl Fn() -> Vec<(ProviderKind, CredentialStatus)> + Send + Sync + 'static,
    ) -> Self {
        Self {
            resolve: Box::new(resolve),
            statuses: Box::new(statuses),
        }
    }
}

/// (session id, Model ID, mode id, tool-call count) — the only inputs that
/// actually change `LaunchContext` or the child binding's `tool_call_ids`
/// during the loop. Rebuilding and refreshing on every stream/child event,
/// rather than only when one of these changes, cloned the tool registry,
/// prompt mode and instruction set on every token for no reason.
type LaunchGeneration = (uuid::Uuid, ModelId, String, usize);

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
    /// Config saves running off the loop.
    saves: SaveQueue,
}

/// What a finished config save reports: the key it saved and the new Saved Defaults or the failure.
type SaveOutcome = (SettingKey, Result<SavedDefaults, String>);

/// Config saves run off the loop, one at a time and in the order asked, so each re-reads the file
/// the previous one wrote and completions publish in order.
#[derive(Default)]
struct SaveQueue {
    running: JoinSet<SaveOutcome>,
    waiting: std::collections::VecDeque<(Setting, PathBuf)>,
}

impl SaveQueue {
    fn push(&mut self, setting: Setting, path: PathBuf) {
        if self.running.is_empty() {
            self.spawn(setting, path);
        } else {
            self.waiting.push_back((setting, path));
        }
    }

    fn spawn(&mut self, setting: Setting, path: PathBuf) {
        let key = setting.key();
        self.running.spawn_blocking(move || {
            let outcome = config::save(&path, &setting).map_err(|error| error.to_string());
            (key, outcome)
        });
    }

    fn is_empty(&self) -> bool {
        self.running.is_empty()
    }

    /// The next finished save, which starts the one queued behind it.
    async fn next(&mut self) -> Option<Result<SaveOutcome, JoinError>> {
        let done = self.running.join_next().await;
        if let Some((setting, path)) = self.waiting.pop_front() {
            self.spawn(setting, path);
        }
        done
    }
}

impl WorkState {
    fn new(scheduler: Scheduler, allow_startup_call: bool) -> Self {
        Self {
            scheduler,
            materialization: None,
            allow_startup_call,
            saves: SaveQueue::default(),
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
    prompt_modes: &'a PromptModeRegistry,
    instruction_set: &'a InstructionSet,
    registry: &'a ToolRegistry,
    tool_limits: &'a ToolLimits,
    /// Skill Catalog that resolves Composer submissions (empty for child loops).
    skills: &'a crate::skills::SkillCatalog,
    rules: &'a LoopRules,
    /// Each provider's Credential status; `None` when provider switching is unavailable.
    provider_statuses: Option<&'a ProviderStatuses>,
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

/// Applies a child event to the root's Live Session and, if the child
/// completed or failed, raises the coordinator's Wake signal (a pending Cancel
/// still wins). Shared by every `select!` arm that awaits `next_event()`.
fn forward_and_wake(
    role: &mut LoopRole,
    event: ChildEvent,
    live: &mut LiveSession,
    rules: &LoopRules,
) -> Result<(), AgentError> {
    let wake = forward_child_event(event, live, rules)?;
    if wake && let Some(children) = role.root_subagents_mut() {
        children.raise_wake();
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn run_agent_loop<P: Provider>(
    mut command_rx: mpsc::UnboundedReceiver<Command>,
    mut provider: P,
    initial_settings: CallSettings,
    initial_session: Session,
    mut live: LiveSession,
    prompt_modes: PromptModeRegistry,
    initial_mode_id: String,
    instruction_set: InstructionSet,
    registry: Arc<ToolRegistry>,
    tool_limits: ToolLimits,
    shared_admission: Option<crate::tool::SharedAdmission>,
    agent_catalog: Option<Arc<AgentCatalog>>,
    subagents: Option<RootSubagents>,
    skills: Arc<crate::skills::SkillCatalog>,
    // Read access for every loop, write access for the root only.
    rules: LoopRules,
    provider_switch: Option<ProviderSwitch<P>>,
) -> Result<Session, AgentError> {
    let catalog = agent_catalog.as_deref();
    live.publish(&initial_session);
    // Built once from the session's own kind: a delegated child never receives
    // a `RootSubagents`, so `subagents` only makes sense in the `Root` role;
    // handing one to a delegated session is rejected here, not dropped.
    let mut role = match live.session().kind() {
        SessionKind::Root { .. } => LoopRole::Root(subagents),
        SessionKind::Delegated(_) if subagents.is_some() => {
            return Err(AgentError::Config(
                "a delegated child session cannot own a subagent coordinator".into(),
            ));
        }
        SessionKind::Delegated(_) => LoopRole::Child(ChildRun {
            provider_failure: None,
        }),
    };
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
    live.update(|session| {
        session.replace_settings(initial_settings.clone());
        session.live_mut().set_mode(&initial_mode_id);
    });
    activate_session_rules(&rules, live.session());
    let mut state = LoopState {
        work: WorkState::new(scheduler, has_user_turn_provider_start(live.session())),
        call: CallState::new(),
        mode: ModeState {
            settings: initial_settings,
            active_id: initial_mode_id,
        },
    };
    let env = LoopEnv {
        catalog,
        prompt_modes: &prompt_modes,
        instruction_set: &instruction_set,
        registry: &registry,
        tool_limits: &tool_limits,
        skills: &skills,
        rules: &rules,
        provider_statuses: provider_switch.as_ref().map(|switch| &*switch.statuses),
    };

    let result: Result<(), AgentError> = async {
    prepare_activated_session(env, &mut live, &mut state.work).await?;

    let mut had_awaiting = false;
    let mut rule_watch = RuleWatch::new(env.rules.reader());
    let mut last_launch_generation: Option<LaunchGeneration> = None;
    loop {
        match role.root_subagents().map(RootSubagents::signal) {
            Some(ChildSignal::Cancel) => {
                drain_children(
                    role.root_subagents_mut(),
                    &mut live,
                    env.rules,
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
                live.session().id(),
                // The provider-qualified ID, so a provider change invalidates the context too.
                state.mode.settings.model.clone(),
                state.mode.active_id.clone(),
                call_ids_len,
            );
            if launch_context_stale(last_launch_generation.as_ref(), &generation) {
                let mode = prompt_modes.get(&state.mode.active_id).expect("validated prompt mode").clone();
                let context = LaunchContext {
                    settings: state.mode.settings.clone(),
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
                children.refresh(live.session(), context, tool_call_ids).await?;
                last_launch_generation = Some(generation);
            }
        }
        if matches!(role, LoopRole::Child(_)) && !state.call.is_streaming() && state.work.scheduler.is_idle()
            && !live.session().has_active_assistant_turn() && !state.work.allow_startup_call {
            break;
        }
        let awaiting = !live.session().awaiting_approvals().is_empty();
        if awaiting && !had_awaiting {
            // Approvals cannot be decided while the response streams, so a rule added meanwhile
            // has not reached these calls yet. Apply the current rules as the calls first appear.
            recheck_waiting_approvals(&mut live, &mut state.call, &mut state.work, env.rules);
        }
        had_awaiting = awaiting;
        if state.work.allow_startup_call
            && !state.call.is_streaming()
            && !live.session().is_in_flight()
            && can_start_provider_call(live.session())
        {
            match wait_for_stream_start(
                &mut role,
                env,
                &provider,
                &mut live,
                &mut command_rx,
                &mut state,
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
                    if matches!(role, LoopRole::Child(_)) {
                        live.update(|session| session.live_mut().clear_error());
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
                StartupAction::Shutdown => {
                    shutdown_active_work(
                        &mut live,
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
                    () = live.closed() => {
                        shutdown_active_work(
                            &mut live,
                            &mut state.work,
                        ).await?;
                        return Ok(());
                    }
                    cmd = command_rx.recv() => {
                        let Some(cmd) = cmd else {
                            shutdown_active_work(
                                &mut live,
                                &mut state.work,
                            ).await?;
                            return Ok(());
                        };
                        match process_idle_command(
                &mut role,
                env,
                &mut live,
                cmd,
                &mut state,
                ProviderSlot { provider: &mut provider, switch: provider_switch.as_ref(), command_rx: &mut command_rx },
                        ).await? {
                            IdleAction::Continue => {}
                            IdleAction::Shutdown => {
                                shutdown_active_work(
                                    &mut live,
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
                    forward_and_wake(&mut role, event, &mut live, env.rules)?;
                }
                continue;
            }

                    rules_changed = rule_watch.changed(), if rule_watch.is_active() => {
                        if rules_changed {
                            recheck_waiting_approvals(
                                &mut live,
                                &mut state.call,
                                &mut state.work,
                                env.rules,
                            );
                        }
                    }
                    saved = state.work.saves.next(), if !state.work.saves.is_empty() => {
                        if let Some(joined) = saved {
                            publish_save(&mut live, joined);
                        }
                    }
                    scheduler_event = state.work.scheduler.next_event() => {
                        handle_scheduler_event(&mut live, &mut state.work, scheduler_event)?;
                        // Keyed to the scheduler being idle, not to `has_open_tool_item`: the
                        // scheduler reducer settles calls without access to the call state, so
                        // this is where the deferred interrupt runs after a scheduler result.
                        if state.call.interrupt_pending() && state.work.scheduler.is_idle() {
                            live.update(|session| interrupt_deferred(session, &mut state.work, &mut state.call));
                        }
                    }
                }
                continue;
            }
            let cmd = tokio::select! {
                biased;
                () = live.closed() => {
                    shutdown_active_work(
                        &mut live,
                        &mut state.work,
                    ).await?;
                    return Ok(());
                }
            child_event = role.next_event() => {
                if let Some(event) = child_event {
                    forward_and_wake(&mut role, event, &mut live, env.rules)?;
                }
                continue;
            }
                saved = state.work.saves.next(), if !state.work.saves.is_empty() => {
                    if let Some(joined) = saved {
                        publish_save(&mut live, joined);
                    }
                    continue;
                }
                cmd = command_rx.recv() => cmd,
            };
            let cmd = match cmd {
                Some(cmd) => cmd,
                None => {
                    shutdown_active_work(
                        &mut live,
                        &mut state.work,
                    )
                    .await?;
                    return Ok(());
                }
            };
            match process_idle_command(
                &mut role,
                env,
                &mut live,
                cmd,
                &mut state,
                ProviderSlot { provider: &mut provider, switch: provider_switch.as_ref(), command_rx: &mut command_rx },
            )
            .await?
            {
                IdleAction::Continue => {}
                IdleAction::Shutdown => {
                    shutdown_active_work(
                        &mut live,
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
            () = live.closed() => {
                shutdown_active_work(
                    &mut live,
                    &mut state.work,
                ).await?;
                return Ok(());
            }
            cmd = command_rx.recv() => {
                if cmd.as_ref().is_some_and(|command| matches!(command, Command::Cancel)
                    || matches!(command, Command::SessionCommand { session_id, command } if *session_id == live.session().id() && matches!(**command, Command::Cancel))) {
                    state.call.cancel_stream();
                }
                match process_stream_command(
                    &mut role,
                    env,
                    &mut live,
                    cmd,
                    &mut state,
                ).await? {
                    StreamCommandAction::Continue => {}
                    StreamCommandAction::DropStream => {
                        state.call.drop_all();
                    }
                    StreamCommandAction::Shutdown => {
                        shutdown_active_work(
                            &mut live,
                            &mut state.work,
                        ).await?;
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
                let action = handle_stream_event(&mut live, maybe_event, tools, &mut state.work).await?;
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
                }
            }
            child_event = role.next_event() => {
                if let Some(event) = child_event {
                    forward_and_wake(&mut role, event, &mut live, env.rules)?;
                }
                continue;
            }

            scheduler_event = state.work.scheduler.next_event(), if !state.work.scheduler.is_idle() => {
                handle_scheduler_event(&mut live, &mut state.work, scheduler_event)?;
            }
            saved = state.work.saves.next(), if !state.work.saves.is_empty() => {
                if let Some(joined) = saved {
                    publish_save(&mut live, joined);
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
        &mut live,
        &rules,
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
            &mut live,
            &mut state.work,
        )
        .await;
        let completed = live.session().turns()
            .iter()
            .rev()
            .find_map(|turn| match &**turn {
                Turn::Assistant(turn) => {
                    Some(turn.status() == crate::agent::types::TurnStatus::Finalized)
                }
                _ => None,
            })
            .unwrap_or(false);
        let response = child_response(live.session(), completed);
        let failure = result.as_ref().err().or(drained.as_ref().err());
        let outcome = settle_outcome(
            failure,
            child_run.provider_failure.clone(),
            completed,
            response,
        );
        live.update(|session| {
            session.interrupt_assistant_turn();
            session.settle_delegation(outcome)
        })
        .map_err(|error| AgentError::Other(error.to_string()))?;
        return Ok(());
    }
    result.and(cleanup)
    }.await;
    finished.map(|_| live.session().clone())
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
    let Some(last) = session.turns().iter().rev().find_map(|turn| match &**turn {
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
        .rposition(|item| matches!(&**item, crate::agent::types::Item::Tool(_)))
        .map(|index| {
            turn.items()
                .iter()
                .skip(index + 1)
                .filter_map(|item| match &**item {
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

/// Whether a turn is in progress, as the calling phase knows it. Background
/// children do not count: they never hold the loop's provider.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TurnActivity {
    Idle,
    Running,
}

impl TurnActivity {
    /// Running while a provider stream, tool, approval, question or file-reference
    /// read belongs to the current turn. A drained call phase left behind by a
    /// finished stream is not activity: the open turn and the scheduler say so.
    fn of(session: &Session, work: &WorkState, call: &CallState) -> Self {
        if work.scheduler.is_idle()
            && work.materialization.is_none()
            && !session.has_active_assistant_turn()
            && !call.is_streaming()
        {
            Self::Idle
        } else {
            Self::Running
        }
    }
}

/// What the calling phase does after one raw submission was handled.
enum SubmissionStep {
    /// Accepted or rejected, including relayed pickers and `/quit`; the phase carries on.
    Handled,
    /// `/clear`: the phase replaces the Session, then acknowledges the submission.
    NewSession,
}

/// Resolves one raw Composer submission exactly once. Failures never mutate the
/// Session; ordinary input and Skill requests are enqueued as a User Turn.
/// Pickers and `/quit` are acknowledged here: the UI exits on the `/quit`
/// acknowledgement and the parent then sends `Command::Shutdown`.
async fn handle_submission(
    env: LoopEnv<'_>,
    live: &mut LiveSession,
    work: &mut WorkState,
    submission_id: SubmissionId,
    text: &str,
    activity: TurnActivity,
) -> Result<SubmissionStep, AgentError> {
    let previous = live.session().live();
    if previous.error().is_some()
        || !previous.preparation_failures().is_empty()
        || !previous.prompt_failures().is_empty()
    {
        live.update(|session| session.live_mut().clear_submit_outcome());
    }
    match resolve_submission(text, env.skills) {
        Err(error) => record_submission(live, submission_id, Err(error.into())),
        Ok(ResolvedSubmission::UserInput(message)) => {
            enqueue_user_message(env, live, work, submission_id, message).await?;
        }
        Ok(ResolvedSubmission::Builtin(Builtin::NewSession)) => {
            return Ok(SubmissionStep::NewSession);
        }
        Ok(ResolvedSubmission::Builtin(Builtin::OpenConfig(_))) => {
            let current = live.session().settings().model.provider();
            let entries = env
                .provider_statuses
                .map(|statuses| provider_entries(statuses, current))
                .unwrap_or_default();
            record_submission(
                live,
                submission_id,
                Ok(AcceptedSubmission::Builtin(Builtin::OpenConfig(entries))),
            );
        }
        Ok(ResolvedSubmission::Builtin(Builtin::ChooseProvider)) => {
            let current = live.session().settings().model.provider();
            choose_provider(env, live, submission_id, activity, current);
        }
        Ok(ResolvedSubmission::Builtin(command)) => {
            record_submission(
                live,
                submission_id,
                Ok(AcceptedSubmission::Builtin(command)),
            );
        }
    }
    Ok(SubmissionStep::Handled)
}

/// The providers with their credential status, `current` marked.
fn provider_entries(statuses: &ProviderStatuses, current: ProviderKind) -> Vec<ProviderEntry> {
    statuses()
        .into_iter()
        .map(|(kind, status)| ProviderEntry {
            provider: kind,
            status,
            current: kind == current,
        })
        .collect()
}

/// Answers `/provider`: the Providers picker when idle, otherwise a failure.
fn choose_provider(
    env: LoopEnv<'_>,
    live: &mut LiveSession,
    submission_id: SubmissionId,
    activity: TurnActivity,
    current: ProviderKind,
) {
    let result = match (env.provider_statuses, activity) {
        (None, _) => Err("provider switching is unavailable"),
        (Some(_), TurnActivity::Running) => Err(TURN_ACTIVE_REFUSAL),
        (Some(statuses), TurnActivity::Idle) => Ok(AcceptedSubmission::Builtin(
            Builtin::OpenPicker(UiPicker::Providers(provider_entries(statuses, current))),
        )),
    };
    record_submission(
        live,
        submission_id,
        result.map_err(|message| AgentError::Other(message.into())),
    );
}

/// Records the answer to a submission where the UI reads it.
fn record_submission(
    live: &mut LiveSession,
    submission_id: SubmissionId,
    result: Result<AcceptedSubmission, AgentError>,
) {
    live.update(|session| session.live_mut().set_submission(submission_id, result));
}

/// How `decide_tool_calls` settles the calls it is given.
enum Ruling {
    Approve(Approver),
    Deny(Option<ApprovalNote>),
    /// Approve manually and add the call's own offered rules.
    Remember(Option<ApprovalNote>),
}

impl Ruling {
    /// What the model reads when a call is denied, with the user's note if they gave one.
    fn denial_message(note: Option<&ApprovalNote>) -> String {
        match note {
            Some(note) => format!("denied by user: {}", note.as_str()),
            None => "denied by user".to_owned(),
        }
    }
}

impl Ruling {
    /// A user's decision, as opposed to a permission rule's: only these can be rejected.
    fn is_manual(&self) -> bool {
        !matches!(self, Self::Approve(Approver::Auto))
    }
}

/// Tells the UI that its decision for `tool_item_id` was not applied, in the live state of the
/// Session that owns the call (a child's reaches the UI nested in the root's).
fn reject_decision(live: &mut LiveSession, tool_item_id: ItemId, reason: DecisionRejection) {
    let key = PromptKey {
        session_id: live.session().id(),
        tool_item_id,
    };
    live.update(|session| {
        session
            .live_mut()
            .fail_prompt(key, PromptFailure::Decision(reason));
    });
}

impl From<Decision> for Ruling {
    fn from(decision: Decision) -> Self {
        match decision {
            Decision::Approve { note } => Self::Approve(Approver::Manual { note }),
            Decision::Deny { note } => Self::Deny(note),
            Decision::Remember { note } => Self::Remember(note),
        }
    }
}

/// Approves or denies waiting tool calls in one prepared clone: commit it, release each
/// decision to the scheduler (an approved call starts at once, a denied one never runs). Nothing
/// waits for a save. A manual decision for a call that is not waiting is recorded as a prompt
/// failure and leaves the Session untouched and nothing released; a permission rule's decision
/// is silently skipped.
fn decide_tool_calls(
    live: &mut LiveSession,
    call: &mut CallState,
    work: &mut WorkState,
    ids: &[ItemId],
    ruling: &Ruling,
    rules: &LoopRules,
) {
    let mut waiting = Vec::new();
    for &id in ids {
        match live.session().tool_item_status(id) {
            Some(ToolItemStatus::AwaitingApproval) => waiting.push(id),
            _ if !ruling.is_manual() => {}
            None => reject_decision(live, id, DecisionRejection::NotWaiting),
            Some(_) => reject_decision(live, id, DecisionRejection::AlreadyDecided),
        }
    }
    if waiting.is_empty() {
        return;
    }
    let mut prepared_session = live.session().clone();
    let mut remembered = Vec::new();
    for &tool_item_id in &waiting {
        let result = match ruling {
            Ruling::Approve(by) => prepared_session.approve_provider_tool(tool_item_id, by.clone()),
            Ruling::Deny(note) => prepared_session.settle_provider_tool(
                tool_item_id,
                crate::tool::ToolResult::from_execution(
                    Err(crate::tool::ToolError::denied(Ruling::denial_message(
                        note.as_ref(),
                    ))),
                    false,
                ),
            ),
            Ruling::Remember(note) => {
                // The rules are the call's own offer, so they cannot name a different command
                // than the one the user is looking at. Only the root stores rules: a child asks
                // it to, once its own approval is applied.
                let offer = prepared_session
                    .provider_tool_item(tool_item_id)
                    .and_then(|tool| tool.approval())
                    .and_then(|approval| approval.shell.as_ref())
                    .map(|shell| shell.offer.clone())
                    .unwrap_or_default();
                let stored = if matches!(prepared_session.kind(), SessionKind::Root { .. }) {
                    rules.writer().is_some() && prepared_session.add_shell_rules(&offer).is_ok()
                } else {
                    // A child with no one to tell cannot get its rules stored.
                    rules.remember_sink().is_some()
                };
                if offer.is_empty() || !stored {
                    return reject_decision(live, tool_item_id, DecisionRejection::RulesRefused);
                }
                remembered.extend(offer);
                prepared_session
                    .approve_provider_tool(tool_item_id, Approver::Manual { note: note.clone() })
            }
        };
        if let Err(err) = result {
            return if ruling.is_manual() {
                reject_decision(live, tool_item_id, DecisionRejection::NotWaiting)
            } else {
                send_error(live, map_tool_item_update_error(err))
            };
        }
    }
    let owner = live.session().id();
    live.update(|session| {
        *session = prepared_session;
        for &tool_item_id in &waiting {
            session.live_mut().prune_prompt_failure(PromptKey {
                session_id: owner,
                tool_item_id,
            });
        }
    });
    if matches!(ruling, Ruling::Remember(_))
        && let Some(writer) = rules.writer()
    {
        writer.replace(live.session().shell_rules().clone());
    }
    let approved = !matches!(ruling, Ruling::Deny(_));
    for &tool_item_id in &waiting {
        work.scheduler.release_approval(tool_item_id, approved);
    }
    live.update(|session| after_settle(session, work, call));
    if !remembered.is_empty()
        && let Some(sink) = rules.remember_sink()
    {
        // The coordinator is gone only when this child is being torn down.
        let _ = sink.send(remembered);
    }
}

/// Tells the UI that its reply to question `id` was not applied, in the Session's live state.
fn send_question_failed(
    live: &mut LiveSession,
    id: crate::agent::protocol::QuestionId,
    message: impl Into<String>,
) {
    let error = AgentError::Other(message.into());
    let key = PromptKey {
        session_id: id.session_id,
        tool_item_id: id.tool_item_id,
    };
    live.update(|session| {
        session
            .live_mut()
            .fail_prompt(key, PromptFailure::Question(error));
    });
}

/// Settles the waiting question from the user's reply: validate, commit, continue. A reply for a
/// question that is not waiting, or one that fails validation, is recorded as a prompt failure
/// and leaves the question waiting.
fn answer_question(
    live: &mut LiveSession,
    call: &mut CallState,
    work: &mut WorkState,
    response: QuestionResponse,
) {
    let QuestionResponse { id, reply } = response;
    let waiting = (id.session_id == live.session().id())
        .then(|| live.session().asked_questions())
        .and_then(|asked| asked.into_iter().find(|(item, _)| *item == id.tool_item_id));
    let Some((_, request)) = waiting else {
        return send_question_failed(live, id, "that question is not waiting");
    };
    let result = match request.normalize(reply) {
        Ok(result) => result,
        Err(error) => return send_question_failed(live, id, error.to_string()),
    };
    let mut prepared_session = live.session().clone();
    if prepared_session
        .settle_provider_tool(id.tool_item_id, result.into_tool_result())
        .is_err()
    {
        return send_question_failed(live, id, "that question is not waiting");
    }
    live.update(|session| {
        *session = prepared_session;
        session.live_mut().prune_prompt_failure(PromptKey {
            session_id: id.session_id,
            tool_item_id: id.tool_item_id,
        });
    });
    live.update(|session| after_settle(session, work, call));
}

/// What the loop does once the calls of a response have all settled.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Settled {
    /// A call is still open, or nothing is ready to continue.
    Waiting,
    /// A queued User Turn ended the turn, so the loop may start its call.
    Interrupted,
    /// Every call has a result and the turn can continue.
    Continue,
}

impl Settled {
    /// True when the loop may start its next provider call.
    pub(super) fn allows_startup_call(&self) -> bool {
        *self != Self::Waiting
    }
}

/// The one rule for what follows a settled call, read from Session state alone: a queued User
/// Turn interrupts the turn once no call is open, otherwise the turn continues when its
/// continuation is ready. Every settle path (a scheduler result, a decision, an answer, the end
/// of a response) goes through here.
pub(super) fn settle_turn(session: &mut Session) -> Settled {
    if session.has_open_tool_item() {
        return Settled::Waiting;
    }
    if session.has_ready_user_turn() {
        session.interrupt_assistant_turn();
        Settled::Interrupted
    } else if session.has_assistant_continuation_ready() {
        Settled::Continue
    } else {
        Settled::Waiting
    }
}

/// Runs the interrupt that was deferred until the response's calls settled (a response that
/// overflowed its limits ends its turn once the calls it did admit have results).
fn interrupt_deferred(session: &mut Session, work: &mut WorkState, call: &mut CallState) {
    call.clear_interrupt();
    session.interrupt_assistant_turn();
    work.allow_startup_call = session.has_ready_user_turn();
}

/// Reopens the loop after a call settled by a decision or an answer: runs a deferred interrupt,
/// or continues the turn (see `settle_turn`). Returns whether the Session changed and needs
/// saving.
fn after_settle(session: &mut Session, work: &mut WorkState, call: &mut CallState) {
    if session.has_open_tool_item() {
        return;
    }
    if call.interrupt_pending() {
        interrupt_deferred(session, work, call);
        return;
    }
    work.allow_startup_call |= settle_turn(session).allows_startup_call();
}

/// Wakes when the shell rules this loop reads change. A closed `watch` channel (the writer is
/// gone) makes `changed()` return immediately forever, which would spin a biased `select!`, so
/// the watch disables itself after the first such error.
struct RuleWatch {
    receiver:
        Option<tokio::sync::watch::Receiver<Arc<crate::agent::shell_permissions::ShellRules>>>,
}

impl RuleWatch {
    fn new(reader: Option<&ShellPermissions>) -> Self {
        let receiver = reader.map(|reader| {
            let mut receiver = reader.subscribe();
            // Changes before this loop started are already reflected in what it reads.
            receiver.borrow_and_update();
            receiver
        });
        Self { receiver }
    }

    fn is_active(&self) -> bool {
        self.receiver.is_some()
    }

    /// True when the rules changed; false when the writer is gone, after which this watch is
    /// inactive and pends forever.
    async fn changed(&mut self) -> bool {
        let Some(receiver) = self.receiver.as_mut() else {
            return std::future::pending().await;
        };
        if receiver.changed().await.is_ok() {
            true
        } else {
            self.receiver = None;
            false
        }
    }
}

/// Approves this loop's own waiting shell calls that the current rules now permit, which also
/// starts them. Does nothing while the response still streams (no call is waiting then).
fn recheck_waiting_approvals(
    live: &mut LiveSession,
    call: &mut CallState,
    work: &mut WorkState,
    rules: &LoopRules,
) {
    let Some(reader) = rules.reader() else {
        return;
    };
    let now_permitted: Vec<ItemId> = live
        .session()
        .awaiting_approvals()
        .into_iter()
        .filter(|tool| {
            tool.approval()
                .and_then(|approval| approval.shell.as_ref())
                .is_some_and(|shell| reader.evaluate(&shell.command) == Verdict::Permitted)
        })
        .map(|tool| tool.id())
        .collect();
    if now_permitted.is_empty() {
        return;
    }
    decide_tool_calls(
        live,
        call,
        work,
        &now_permitted,
        &Ruling::Approve(Approver::Auto),
        rules,
    );
}

/// Makes the live rule handle reflect `session`'s stored shell rules. Only the root loop holds a
/// writer, so a child loop (or a legacy loop with no rules) leaves the handle alone.
fn activate_session_rules(rules: &LoopRules, session: &Session) {
    if let Some(writer) = rules.writer() {
        writer.replace(session.shell_rules().clone());
    }
}

/// Switches the model within the current provider for future provider calls.
fn apply_set_model(model: ModelId, mode: &mut ModeState, live: &mut LiveSession) {
    mode.settings.model = model.clone();
    live.update(|session| session.set_model(model));
}

/// `SetModel` in a phase that holds the provider (startup or stream): a model of the current
/// provider applies, another provider is refused.
fn set_model_while_running(model: ModelId, mode: &mut ModeState, live: &mut LiveSession) {
    if model.provider() == mode.settings.model.provider() {
        apply_set_model(model, mode, live);
    } else {
        send_error(live, AgentError::Other(TURN_ACTIVE_REFUSAL.into()));
    }
}

/// What the idle phase needs to swap the root's provider: the live provider, how to resolve a
/// new one (`None` in the legacy entry points) and the command channel to stay responsive on.
struct ProviderSlot<'a, P> {
    provider: &'a mut P,
    switch: Option<&'a ProviderSwitch<P>>,
    command_rx: &'a mut mpsc::UnboundedReceiver<Command>,
}

/// What the idle phase needs besides the provider to stay responsive while a switch resolves.
struct SwitchWait<'a> {
    activity: TurnActivity,
    /// Background children, so their approvals and answers still reach them.
    children: Option<&'a mut RootSubagents>,
    skills: &'a crate::skills::SkillCatalog,
}

/// `SetModel` in the idle phase. A cross-provider switch resolves the new provider while still
/// serving Shutdown and Cancel (either abandons the switch), routing child commands, accepting
/// `/quit` and refusing everything else, then swaps provider, mode settings and Session settings;
/// the background saver stores the new Model ID. A failed resolution reports an error and changes
/// nothing.
async fn set_model_when_idle<P>(
    model: ModelId,
    mut wait: SwitchWait<'_>,
    slot: ProviderSlot<'_, P>,
    mode: &mut ModeState,
    live: &mut LiveSession,
) -> IdleAction {
    if model.provider() == mode.settings.model.provider() {
        apply_set_model(model, mode, live);
        return IdleAction::Continue;
    }
    if wait.activity == TurnActivity::Running {
        send_error(live, AgentError::Other(TURN_ACTIVE_REFUSAL.into()));
        return IdleAction::Continue;
    }
    let kind = model.provider();
    let Some(switch) = slot.switch else {
        send_error(
            live,
            AgentError::Other("provider switching is unavailable".into()),
        );
        return IdleAction::Continue;
    };
    let mut resolving = (switch.resolve)(kind);
    let resolved = loop {
        tokio::select! {
            biased;
            _ = live.closed() => return IdleAction::Shutdown,
            cmd = slot.command_rx.recv() => {
                let Some(cmd) = cmd else { return IdleAction::Shutdown };
                let Some(cmd) = route_command(
                    wait.children.as_deref_mut(),
                    live.session().id(),
                    cmd,
                    live,
                )
                .await
                else {
                    continue;
                };
                match cmd {
                    Command::Shutdown => return IdleAction::Shutdown,
                    Command::Cancel => return IdleAction::Continue,
                    other => answer_while_switching(other, wait.skills, live),
                }
            }
            resolved = &mut resolving => break resolved,
        }
    };
    match resolved {
        Ok(new_provider) => {
            tracing::info!(from = %mode.settings.model, to = %model, "switched provider");
            *slot.provider = new_provider;
            apply_set_model(model, mode, live);
        }
        Err(error) => {
            tracing::warn!(provider = kind.as_str(), %error, "provider switch failed");
            let message = format!(
                "could not switch to {}: credentials unavailable",
                kind.as_str()
            );
            send_error(live, AgentError::Other(message));
        }
    }
    IdleAction::Continue
}

/// Answers a root command that arrived while a provider switch resolves: `/quit` is accepted
/// (the UI then sends Shutdown) and everything else is refused in the form its sender expects,
/// so a decision or answer is offered again rather than left marked as sent.
fn answer_while_switching(
    command: Command,
    skills: &crate::skills::SkillCatalog,
    live: &mut LiveSession,
) {
    let error = AgentError::Other("a provider switch is in progress".into());
    match command {
        Command::SubmitComposer {
            submission_id,
            text,
        } => match resolve_submission(&text, skills) {
            Ok(ResolvedSubmission::Builtin(Builtin::Exit)) => record_submission(
                live,
                submission_id,
                Ok(AcceptedSubmission::Builtin(Builtin::Exit)),
            ),
            _ => record_submission(live, submission_id, Err(error)),
        },
        Command::ToolApproval { tool_item_id, .. } => {
            reject_decision(live, tool_item_id, DecisionRejection::NotWaiting);
        }
        Command::QuestionResponse(response) => {
            send_question_failed(live, response.id, error.to_string());
        }
        _ => send_error(live, error),
    }
}

/// Switches the prompt mode for future provider calls; an unknown mode is reported as an error.
fn apply_set_mode(
    mode_id: String,
    mode: &mut ModeState,
    prompt_modes: &PromptModeRegistry,
    live: &mut LiveSession,
) {
    match set_active_mode(prompt_modes, &mut mode.active_id, mode_id) {
        Ok(mode_id) => publish_mode(live, mode_id),
        Err(err) => send_error(live, err),
    }
}

enum SessionRuleChange {
    Add(Vec<PermissionRule>),
    Remove(PermissionRule),
}

/// Applies a shell rule change to the root Session: clone, transition, then swap and publish,
/// the same order as a tool approval. A refused change reports an error and leaves both the
/// Session and the live rules as they were.
fn apply_session_rule_change(rules: &LoopRules, live: &mut LiveSession, change: SessionRuleChange) {
    let Some(writer) = rules.writer() else {
        return send_error(
            live,
            AgentError::Other("shell permission rules are not available here".to_string()),
        );
    };
    let mut prepared = live.session().clone();
    let changed = match change {
        SessionRuleChange::Add(added) => prepared
            .add_shell_rules(&added)
            .map(|()| prepared.shell_rules() != live.session().shell_rules()),
        SessionRuleChange::Remove(rule) => prepared.remove_shell_rule(&rule),
    };
    match changed {
        Err(error) => {
            return send_error(live, AgentError::Other(error.to_string()));
        }
        Ok(false) => return,
        Ok(true) => {}
    }
    live.update(|session| *session = prepared);
    writer.replace(live.session().shell_rules().clone());
}

fn child_command_allowed(session: &Session, command: &Command) -> bool {
    matches!(session.kind(), SessionKind::Root { .. })
        || matches!(
            command,
            Command::Cancel
                | Command::Shutdown
                | Command::ToolApproval { .. }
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
async fn prepare_activated_session(
    env: LoopEnv<'_>,
    live: &mut LiveSession,
    work: &mut WorkState,
) -> Result<(), AgentError> {
    let LoopEnv { catalog, .. } = env;
    if matches!(live.session().kind(), SessionKind::Root { .. })
        && !live.session().turns().is_empty()
    {
        for record in live
            .store()
            .children(live.session().id())
            .map_err(|error| AgentError::Other(error.to_string()))?
        {
            live.update(|session| session.live_mut().put_child(record.session));
        }
    }
    work.allow_startup_call = has_user_turn_provider_start(live.session());
    let Some(turn_id) = live.session().pending_user_turn_id() else {
        return Ok(());
    };
    live.update(|session| session.reopen_accumulation(turn_id));
    let needs_preparation = live.session().turns().iter().any(|turn| match &**turn {
        Turn::User(user) if user.id() == turn_id => user.items().iter().any(|item| {
            item.skill_request().is_some()
                || !parse_file_references_with_catalog(item.text(), catalog).is_empty()
        }),
        _ => false,
    });
    prepare_user_turn(env, live, work, turn_id, needs_preparation)
}

fn append_pending_user_turn(
    catalog: Option<&AgentCatalog>,
    session: &mut Session,
    message: UserMessage,
) -> Result<crate::agent::types::TurnId, AgentError> {
    let turn_id = if let Some(turn_id) = session.open_accumulation_turn_id() {
        let invalidates_ready = (message.skill_request.is_some() || !parse_file_references_with_catalog(&message.content, catalog).is_empty())
            && session.turns().iter().any(|turn| {
                matches!(&**turn, Turn::User(user) if user.id() == turn_id && user.status() == UserTurnStatus::Ready)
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
    live: &mut LiveSession,
    work: &mut WorkState,
    submission_id: SubmissionId,
    message: UserMessage,
) -> Result<(), AgentError> {
    let LoopEnv { catalog, .. } = env;
    if !crate::input_limits::input_fits(&message.content) {
        record_submission(
            live,
            submission_id,
            Err(AgentError::Other(
                crate::input_limits::INPUT_LIMIT_ERROR.into(),
            )),
        );
        return Ok(());
    }
    let mut candidate = live.session().clone();
    let turn_id = append_pending_user_turn(catalog, &mut candidate, message)?;
    live.update(|session| *session = candidate);
    record_submission(live, submission_id, Ok(AcceptedSubmission::UserTurn));

    let needs_preparation = live
        .session()
        .turns()
        .iter()
        .find_map(|turn| match &**turn {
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
    prepare_user_turn(env, live, work, turn_id, needs_preparation)
}

fn prepare_user_turn(
    env: LoopEnv<'_>,
    live: &mut LiveSession,
    work: &mut WorkState,
    turn_id: crate::agent::types::TurnId,
    needs_preparation: bool,
) -> Result<(), AgentError> {
    let LoopEnv {
        catalog,
        registry,
        tool_limits,
        ..
    } = env;
    let status = live
        .session()
        .turns()
        .iter()
        .find_map(|turn| match &**turn {
            Turn::User(user) if user.id() == turn_id => Some(user.status()),
            Turn::User(_) | Turn::Assistant(_) | Turn::DelegatedResult(_) | Turn::Summary(_) => {
                None
            }
        })
        .ok_or_else(|| AgentError::Other("preparing user turn is missing".to_string()))?;
    if !needs_preparation {
        if status == UserTurnStatus::Pending {
            live.update(|session| session.mark_user_turn_ready(turn_id))
                .map_err(map_user_turn_update_error)?;
        }
        work.allow_startup_call = has_user_turn_provider_start(live.session());
        return Ok(());
    }
    if work
        .materialization
        .as_ref()
        .is_none_or(|coordinator| coordinator.turn_id() != turn_id)
    {
        work.materialization = Some(MaterializationCoordinator::new(turn_id));
    }
    let turn = live
        .session()
        .turns()
        .iter()
        .find_map(|turn| match &**turn {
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
    match update.outcome {
        Some(MaterializationOutcome::Ready(snapshots)) if snapshots.is_empty() => {
            if matches!(
                status,
                UserTurnStatus::Pending | UserTurnStatus::Materializing
            ) {
                live.update(|session| session.mark_user_turn_ready(turn_id))
                    .map_err(map_user_turn_update_error)?;
            }
        }
        Some(MaterializationOutcome::Ready(snapshots)) => {
            if matches!(status, UserTurnStatus::Pending | UserTurnStatus::Ready) {
                live.update(|session| session.start_user_turn_materialization(turn_id))
                    .map_err(map_user_turn_update_error)?;
            }
            live.update(|session| {
                apply_materialization_outcome(
                    session,
                    &mut work.materialization,
                    turn_id,
                    MaterializationOutcome::Ready(snapshots),
                )
            })?;
        }
        Some(MaterializationOutcome::Rejected(failures)) => {
            if matches!(status, UserTurnStatus::Pending | UserTurnStatus::Ready) {
                live.update(|session| session.start_user_turn_materialization(turn_id))
                    .map_err(map_user_turn_update_error)?;
            }
            live.update(|session| {
                apply_materialization_outcome(
                    session,
                    &mut work.materialization,
                    turn_id,
                    MaterializationOutcome::Rejected(failures),
                )
            })?;
        }
        Some(MaterializationOutcome::Cancelled) | None => {
            if matches!(status, UserTurnStatus::Pending | UserTurnStatus::Ready) {
                live.update(|session| session.start_user_turn_materialization(turn_id))
                    .map_err(map_user_turn_update_error)?;
            }
        }
    }
    work.allow_startup_call = has_user_turn_provider_start(live.session());
    Ok(())
}

fn revert_submitting_user_turns(session: &mut Session) -> Result<(), AgentError> {
    session
        .revert_submitting_user_turns_to_ready(&session.submitting_user_turn_ids())
        .map_err(map_user_turn_update_error)
}

async fn wait_for_stream_start<P: Provider>(
    role: &mut LoopRole,
    env: LoopEnv<'_>,
    provider: &P,
    live: &mut LiveSession,
    command_rx: &mut mpsc::UnboundedReceiver<Command>,
    state: &mut LoopState,
) -> Result<StartupAction, AgentError> {
    let LoopEnv {
        prompt_modes,
        instruction_set,
        registry,
        tool_limits,
        ..
    } = env;
    let LoopState { work, mode, .. } = state;
    let continuation_start = live.session().has_assistant_continuation_ready();

    if !continuation_start && !live.session().has_submitting_user_turn() {
        live.update(|session| session.select_ready_user_turns());
    }
    // A continuation reopens the earlier turn awaiting a tool response and streams
    // the model's reaction into it. Selecting a pending child result here would let
    // it jump ahead of that reaction in every later prompt, so leave the signal
    // alone (a pending Wake stays set): `can_start_provider_call` still starts a
    // fresh call for it once the continuation's turn finalizes.
    if !continuation_start {
        live.update(|session| session.select_child_results(session.has_submitting_user_turn()));
        if let Some(children) = role.root_subagents_mut() {
            children.clear_wake();
        }
    }
    let startup_mode = prompt_modes
        .get(&mode.active_id)
        .ok_or_else(|| AgentError::Config(format!("unsupported mode '{}'", mode.active_id)))?;
    let startup_prompt = prompt_projection_with_limits(
        startup_mode,
        instruction_set,
        live.session(),
        registry,
        tool_limits,
    );
    let startup_settings = mode.settings.clone();
    let mut startup =
        Box::pin(provider.stream(live.session().id(), &startup_prompt, &startup_settings));

    loop {
        tokio::select! {
            biased;
            () = live.closed() => return Ok(StartupAction::Shutdown),
            cmd = command_rx.recv() => {
                let cmd = match cmd {
                    Some(command) => match route_command(role.root_subagents_mut(), live.session().id(), command, live).await {
                        Some(command) => Some(command), None => continue,
                    },
                    None => None,
                };
                if cmd.as_ref().is_some_and(|cmd| !child_command_allowed(live.session(), cmd)) {
                    continue;
                }
                match cmd {
                    Some(Command::SessionCommand { .. }) => continue,
                    Some(Command::QuestionResponse(response)) => {
                        send_question_failed(live, response.id, "that question is not waiting");
                    }
                    Some(Command::SubmitComposer { submission_id, text }) => {
                        match handle_submission(env, live, work, submission_id, &text, TurnActivity::Running).await? {
                            SubmissionStep::Handled => {}
                            SubmissionStep::NewSession => {
                                drop(startup);
                                let fresh = FreshSession {
                                    requester: submission_id,
                                    recovery: FreshSessionRecovery::StartupGap { continuation_start },
                                };
                                begin_fresh_session(role, live, work, mode, env.rules, fresh).await?;
                                return Ok(StartupAction::Aborted);
                            }
                        }
                    }
                    Some(Command::AcknowledgeRestoration { session_id, turn_ids }) => {
                        acknowledge_restorations(live, session_id, &turn_ids);
                    }
                    Some(Command::ToolApproval { tool_item_id, .. }) => {
                        reject_decision(live, tool_item_id, DecisionRejection::NotWaiting);
                    }
                    Some(Command::ToolResponse { .. }) => {
                        send_error(
                            live,
                            AgentError::Other(
                                "tool responses require a paused assistant turn".to_string(),
                            ),
                        );
                    }
                    Some(Command::Cancel) => {
                        live.update(|session| session.revert_child_results());
                        drop(startup);
                        restore_cancelled_materialization(live, &mut work.materialization)?;
                        cancel_and_drain_scheduler(
                            live,
                            work,
                        )
                        .await?;
                        if continuation_start {
                            live.update(|session| session.interrupt_assistant_turn());
                            work.allow_startup_call = live.session().has_ready_user_turn();
                        } else {
                            if live.session().has_submitting_user_turn() {
                                live.update(revert_submitting_user_turns)?;
                            }
                            work.allow_startup_call = false;
                        }
                        return Ok(StartupAction::Aborted);
                    }
                    Some(Command::Shutdown) => return Ok(StartupAction::Shutdown),
                    Some(Command::AddSessionShellRules(added)) => {
                        apply_session_rule_change(env.rules, live, SessionRuleChange::Add(added));
                    }
                    Some(Command::RemoveSessionShellRule(rule)) => {
                        apply_session_rule_change(env.rules, live, SessionRuleChange::Remove(rule));
                    }
                    Some(Command::SetModel(model)) => {
                        set_model_while_running(model, mode, live);
                    }
                    Some(Command::SetMode(mode_id)) => {
                        apply_set_mode(mode_id, mode, prompt_modes, live);
                    }
                    Some(Command::SetSetting(setting)) => {
                        apply_setting_while_running(setting, mode, prompt_modes, live, &mut work.saves);
                    }
                    None => return Ok(StartupAction::Shutdown),
                }
            }
            child_event = role.next_event() => {
                if let Some(event) = child_event {
                    forward_and_wake(role, event, live, env.rules)?;
                }
            }
            stream = &mut startup => {
                if continuation_start {
                    let _ = live.update(|session| session.resume_assistant_continuation());
                }
                return Ok(StartupAction::Started {
                    stream,
                    tool_names: startup_prompt.tool_names(),
                    continuation_start,
                });
            }
            scheduler_event = work.scheduler.next_event(), if !work.scheduler.is_idle() => {
                handle_scheduler_event(live, work, scheduler_event)?;
            }
            saved = work.saves.next(), if !work.saves.is_empty() => {
                if let Some(joined) = saved {
                    publish_save(live, joined);
                }
            }
        }
    }
}

/// How `/clear` recovers the in-flight user turn in each loop phase.
enum FreshSessionRecovery {
    /// The startup call is pending; the caller already dropped the provider future.
    StartupGap {
        continuation_start: bool,
    },
    Idle,
    Stream,
}

/// The `/clear` submission and the phase it arrived in.
struct FreshSession {
    requester: SubmissionId,
    recovery: FreshSessionRecovery,
}

/// Replaces the Session for `/clear`: cancels and drains work, recovers the old Session (its
/// final state is saved as the switch happens), then starts the new one and acknowledges the requester under the new root.
async fn begin_fresh_session(
    role: &mut LoopRole,
    live: &mut LiveSession,
    work: &mut WorkState,
    mode: &ModeState,
    rules: &LoopRules,
    fresh: FreshSession,
) -> Result<(), AgentError> {
    let FreshSession {
        requester,
        recovery,
    } = fresh;
    live.update(|session| session.revert_child_results());
    signal_child_cancellation(role.root_subagents_mut())?;
    cancel_and_drain_scheduler(live, work).await?;
    match recovery {
        FreshSessionRecovery::StartupGap {
            continuation_start: false,
        } => live.update(recover_startup_gap_user_turn)?,
        FreshSessionRecovery::Stream
            if live.session().has_submitting_user_turn()
                && !live.session().has_active_assistant_turn() =>
        {
            live.update(recover_startup_gap_user_turn)?
        }
        FreshSessionRecovery::StartupGap { .. }
        | FreshSessionRecovery::Idle
        | FreshSessionRecovery::Stream => live.update(|session| session.interrupt_assistant_turn()),
    }
    drain_children(role.root_subagents_mut(), live, rules).await?;
    live.begin_new_session(mode.settings.clone());
    activate_session_rules(rules, live.session());
    work.allow_startup_call = false;
    record_submission(
        live,
        requester,
        Ok(AcceptedSubmission::Builtin(Builtin::NewSession)),
    );
    Ok(())
}

enum IdleAction {
    Continue,
    Shutdown,
}

async fn process_idle_command<P>(
    role: &mut LoopRole,
    env: LoopEnv<'_>,
    live: &mut LiveSession,
    cmd: Command,
    state: &mut LoopState,
    slot: ProviderSlot<'_, P>,
) -> Result<IdleAction, AgentError> {
    let LoopEnv { prompt_modes, .. } = env;
    let LoopState { work, call, mode } = state;
    let Some(cmd) = route_command(role.root_subagents_mut(), live.session().id(), cmd, live).await
    else {
        return Ok(IdleAction::Continue);
    };
    if !child_command_allowed(live.session(), &cmd) {
        return Ok(IdleAction::Continue);
    }
    match cmd {
        Command::SessionCommand { .. } => Ok(IdleAction::Continue),
        Command::QuestionResponse(response) => {
            answer_question(live, call, work, response);
            Ok(IdleAction::Continue)
        }
        Command::AcknowledgeRestoration {
            session_id,
            turn_ids,
        } => {
            acknowledge_restorations(live, session_id, &turn_ids);
            Ok(IdleAction::Continue)
        }
        Command::SubmitComposer {
            submission_id,
            text,
        } => {
            let activity = TurnActivity::of(live.session(), work, call);
            match handle_submission(env, live, work, submission_id, &text, activity).await? {
                SubmissionStep::Handled => {}
                SubmissionStep::NewSession => {
                    let fresh = FreshSession {
                        requester: submission_id,
                        recovery: FreshSessionRecovery::Idle,
                    };
                    begin_fresh_session(role, live, work, mode, env.rules, fresh).await?;
                }
            }
            Ok(IdleAction::Continue)
        }
        Command::ToolResponse {
            tool_item_id,
            response,
        } => {
            if let Err(err) =
                live.update(|session| session.complete_tool_item(tool_item_id, response))
            {
                send_error(live, map_tool_item_update_error(err));
                return Ok(IdleAction::Continue);
            }

            work.allow_startup_call |= live.update(settle_turn).allows_startup_call();

            Ok(IdleAction::Continue)
        }
        Command::ToolApproval {
            tool_item_id,
            decision,
        } => {
            decide_tool_calls(
                live,
                call,
                work,
                &[tool_item_id],
                &decision.into(),
                env.rules,
            );
            Ok(IdleAction::Continue)
        }
        Command::Cancel => {
            live.update(|session| session.revert_child_results());
            let had_materialization =
                restore_cancelled_materialization(live, &mut work.materialization)?;
            if live.session().has_active_assistant_turn() || had_materialization {
                cancel_and_drain_scheduler(live, work).await?;
                live.update(|session| session.interrupt_assistant_turn());
                work.allow_startup_call = live.session().has_ready_user_turn();
            }
            Ok(IdleAction::Continue)
        }
        Command::Shutdown => Ok(IdleAction::Shutdown),
        Command::AddSessionShellRules(added) => {
            apply_session_rule_change(env.rules, live, SessionRuleChange::Add(added));
            Ok(IdleAction::Continue)
        }
        Command::RemoveSessionShellRule(rule) => {
            apply_session_rule_change(env.rules, live, SessionRuleChange::Remove(rule));
            Ok(IdleAction::Continue)
        }
        Command::SetModel(model) => {
            let wait = SwitchWait {
                activity: TurnActivity::of(live.session(), work, call),
                children: role.root_subagents_mut(),
                skills: env.skills,
            };
            Ok(set_model_when_idle(model, wait, slot, mode, live).await)
        }
        Command::SetMode(mode_id) => {
            apply_set_mode(mode_id, mode, prompt_modes, live);
            Ok(IdleAction::Continue)
        }
        Command::SetSetting(setting) => {
            let wait = SwitchWait {
                activity: TurnActivity::of(live.session(), work, call),
                children: role.root_subagents_mut(),
                skills: env.skills,
            };
            Ok(apply_setting_when_idle(
                setting,
                wait,
                slot,
                (mode, prompt_modes),
                live,
                &mut work.saves,
            )
            .await)
        }
    }
}

enum StreamCommandAction {
    Continue,
    DropStream,
    Shutdown,
}

async fn process_stream_command(
    role: &mut LoopRole,
    env: LoopEnv<'_>,
    live: &mut LiveSession,
    cmd: Option<Command>,
    state: &mut LoopState,
) -> Result<StreamCommandAction, AgentError> {
    let LoopEnv { prompt_modes, .. } = env;
    let LoopState { work, mode, .. } = state;
    let cmd = match cmd {
        Some(command) => {
            match route_command(
                role.root_subagents_mut(),
                live.session().id(),
                command,
                live,
            )
            .await
            {
                Some(command) => Some(command),
                None => return Ok(StreamCommandAction::Continue),
            }
        }
        None => None,
    };
    if cmd
        .as_ref()
        .is_some_and(|cmd| !child_command_allowed(live.session(), cmd))
    {
        return Ok(StreamCommandAction::Continue);
    }
    match cmd {
        Some(Command::SessionCommand { .. }) => Ok(StreamCommandAction::Continue),
        Some(Command::AcknowledgeRestoration {
            session_id,
            turn_ids,
        }) => {
            acknowledge_restorations(live, session_id, &turn_ids);
            Ok(StreamCommandAction::Continue)
        }
        Some(Command::SubmitComposer {
            submission_id,
            text,
        }) => {
            match handle_submission(env, live, work, submission_id, &text, TurnActivity::Running)
                .await?
            {
                SubmissionStep::Handled => {}
                SubmissionStep::NewSession => {
                    let fresh = FreshSession {
                        requester: submission_id,
                        recovery: FreshSessionRecovery::Stream,
                    };
                    begin_fresh_session(role, live, work, mode, env.rules, fresh).await?;
                    return Ok(StreamCommandAction::DropStream);
                }
            }
            Ok(StreamCommandAction::Continue)
        }
        Some(Command::QuestionResponse(response)) => {
            // A question is only offered once the response is complete.
            send_question_failed(live, response.id, "that question is not waiting");
            Ok(StreamCommandAction::Continue)
        }
        Some(Command::ToolApproval { tool_item_id, .. }) => {
            reject_decision(live, tool_item_id, DecisionRejection::NotWaiting);
            Ok(StreamCommandAction::Continue)
        }
        Some(Command::ToolResponse { .. }) => {
            send_error(
                live,
                AgentError::Other("tool responses require a paused assistant turn".to_string()),
            );
            Ok(StreamCommandAction::Continue)
        }
        Some(Command::Cancel) => {
            live.update(|session| session.revert_child_results());
            restore_cancelled_materialization(live, &mut work.materialization)?;
            cancel_and_drain_scheduler(live, work).await?;
            if live.session().has_submitting_user_turn()
                && !live.session().has_active_assistant_turn()
            {
                live.update(recover_startup_gap_user_turn)?;
                work.allow_startup_call = false;
            } else {
                live.update(|session| session.interrupt_assistant_turn());
                work.allow_startup_call = live.session().has_ready_user_turn();
            }
            Ok(StreamCommandAction::DropStream)
        }
        Some(Command::Shutdown) | None => Ok(StreamCommandAction::Shutdown),
        Some(Command::AddSessionShellRules(added)) => {
            apply_session_rule_change(env.rules, live, SessionRuleChange::Add(added));
            Ok(StreamCommandAction::Continue)
        }
        Some(Command::RemoveSessionShellRule(rule)) => {
            apply_session_rule_change(env.rules, live, SessionRuleChange::Remove(rule));
            Ok(StreamCommandAction::Continue)
        }
        Some(Command::SetModel(model)) => {
            set_model_while_running(model, mode, live);
            Ok(StreamCommandAction::Continue)
        }
        Some(Command::SetMode(mode_id)) => {
            apply_set_mode(mode_id, mode, prompt_modes, live);
            Ok(StreamCommandAction::Continue)
        }
        Some(Command::SetSetting(setting)) => {
            apply_setting_while_running(setting, mode, prompt_modes, live, &mut work.saves);
            Ok(StreamCommandAction::Continue)
        }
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
}

fn restore_cancelled_materialization(
    live: &mut LiveSession,
    materialization: &mut Option<MaterializationCoordinator>,
) -> Result<bool, AgentError> {
    let Some(coordinator) = materialization.take() else {
        return Ok(false);
    };
    let turn_id = coordinator.turn_id();
    if !live.session().turns().iter().any(|turn| {
        matches!(&**turn, Turn::User(user)
        if user.id() == turn_id && user.status() == UserTurnStatus::Materializing)
    }) {
        return Ok(false);
    }
    live.update(|session| session.reject_user_turn(turn_id))
        .map_err(map_user_turn_update_error)?;
    Ok(true)
}

async fn handle_stream_event(
    live: &mut LiveSession,
    maybe_event: Option<ProviderEvent>,
    tool_calls: &mut ToolCallAssembly,
    work: &mut WorkState,
) -> Result<StreamEventAction, AgentError> {
    if live.session().has_submitting_child_results()
        && matches!(&maybe_event, Some(event) if !matches!(event, ProviderEvent::Error(_)))
    {
        live.update(accept_submitting_turn_on_first_provider_event)?;
    }
    let rejected_children = live.session().has_submitting_child_results()
        && matches!(&maybe_event, None | Some(ProviderEvent::Error(_)));
    if rejected_children {
        live.update(|session| session.revert_child_results());
    }
    let mut interrupt_after_tools_settle = false;
    match maybe_event {
        Some(ProviderEvent::TextDelta(delta)) => {
            live.update(|session| {
                accept_submitting_turn_on_first_provider_event(session)?;
                session.append_response_text(&delta);
                Ok::<(), AgentError>(())
            })?;
            Ok(StreamEventAction::Continue)
        }
        Some(ProviderEvent::ReasoningSummaryDelta { provider_id, delta }) => {
            live.update(|session| {
                accept_submitting_turn_on_first_provider_event(session)?;
                session.append_reasoning_summary_delta(provider_id, &delta);
                Ok::<(), AgentError>(())
            })?;
            Ok(StreamEventAction::Continue)
        }
        Some(ProviderEvent::ReasoningStarted { provider_id }) => {
            live.update(|session| {
                accept_submitting_turn_on_first_provider_event(session)?;
                session.start_reasoning_item(provider_id);
                Ok::<(), AgentError>(())
            })?;
            Ok(StreamEventAction::Continue)
        }
        Some(ProviderEvent::ReasoningDone(reasoning)) => {
            live.update(|session| {
                accept_submitting_turn_on_first_provider_event(session)?;
                session.complete_reasoning_item(
                    reasoning.provider_id,
                    reasoning.summaries,
                    reasoning.content,
                    reasoning.encrypted_content,
                );
                Ok::<(), AgentError>(())
            })?;
            Ok(StreamEventAction::Continue)
        }
        Some(ProviderEvent::ReasoningTextDelta { .. }) => {
            // Provider-only event support is intentionally ahead of Agent persistence and rendering.
            live.update(accept_submitting_turn_on_first_provider_event)?;
            Ok(StreamEventAction::Continue)
        }
        Some(ProviderEvent::ToolCallStarted {
            item_id,
            call_id,
            name,
        }) => {
            let assembled = live.update(|session| {
                accept_submitting_turn_on_first_provider_event(session)?;
                Ok::<_, AgentError>(tool_calls.start(session, item_id, call_id, name))
            })?;
            if let Err(error) = assembled {
                send_error(live, AgentError::Other(error));
            }
            Ok(StreamEventAction::Continue)
        }
        Some(ProviderEvent::ToolCallArgumentsDelta { item_id, delta }) => {
            let assembled = live.update(|session| {
                accept_submitting_turn_on_first_provider_event(session)?;
                Ok::<_, AgentError>(tool_calls.append_delta(session, &item_id, delta))
            })?;
            if let Err(error) = assembled {
                send_error(live, AgentError::Other(error));
            }
            for invocation in tool_calls.take_admissible() {
                work.scheduler.admit(invocation);
            }
            Ok(StreamEventAction::Continue)
        }
        Some(ProviderEvent::ToolCallArgumentsDone { item_id, arguments }) => {
            let assembled = live.update(|session| {
                accept_submitting_turn_on_first_provider_event(session)?;
                Ok::<_, AgentError>(tool_calls.complete(session, &item_id, arguments))
            })?;
            if let Err(error) = assembled {
                send_error(live, AgentError::Other(error));
            }
            for invocation in tool_calls.take_admissible() {
                work.scheduler.admit(invocation);
            }
            Ok(StreamEventAction::Continue)
        }
        Some(ProviderEvent::Done { stop_reason }) => {
            let had_tool_calls = tool_calls.has_calls();
            let overflowed = tool_calls.overflowed();
            live.update(|session| {
                accept_submitting_turn_on_first_provider_event(session)?;
                tool_calls.fail_incomplete(session);
                Ok::<(), AgentError>(())
            })?;
            for invocation in tool_calls.take_admissible() {
                work.scheduler.admit(invocation);
            }
            if overflowed {
                let _ = live.update(|session| session.await_tool_response());
                // The turn ends once its executable calls settle; a question that is still
                // waiting is withdrawn rather than offered.
                live.update(|session| session.withdraw_asked_questions());
                if live.session().has_open_tool_item() {
                    interrupt_after_tools_settle = true;
                    work.allow_startup_call = false;
                } else {
                    live.update(|session| session.interrupt_assistant_turn());
                    work.allow_startup_call = live.session().has_ready_user_turn();
                }
            } else if live.session().has_open_tool_item() || had_tool_calls {
                let _ = live.update(|session| session.await_tool_response());
                work.allow_startup_call |= live.update(settle_turn).allows_startup_call();
            } else {
                live.update(|session| session.finalize_assistant_turn())
                    .map_err(map_assistant_turn_update_error)?;
                work.allow_startup_call = live.session().has_ready_user_turn();
            }
            let _ = stop_reason;
            Ok(StreamEventAction::DropStream {
                interrupt_after_tools_settle,
            })
        }
        Some(ProviderEvent::Error(err)) => {
            live.update(|session| tool_calls.fail_incomplete(session));
            if (live.session().has_submitting_user_turn() || rejected_children)
                && !live.session().is_in_flight()
            {
                if live.session().has_submitting_user_turn() {
                    live.update(revert_submitting_user_turns)?;
                }
                work.allow_startup_call = false;
                send_error(live, AgentError::Provider(err));
                return Ok(StreamEventAction::DropStream {
                    interrupt_after_tools_settle: false,
                });
            }
            cancel_and_drain_provider_tools(live, work).await?;
            live.update(|session| session.interrupt_assistant_turn());
            work.allow_startup_call = live.session().has_ready_user_turn();
            send_error(live, AgentError::Provider(err));
            Ok(StreamEventAction::DropStream {
                interrupt_after_tools_settle: false,
            })
        }
        None => {
            live.update(|session| tool_calls.fail_incomplete(session));
            if (live.session().has_submitting_user_turn() || rejected_children)
                && !live.session().is_in_flight()
            {
                if live.session().has_submitting_user_turn() {
                    live.update(revert_submitting_user_turns)?;
                }
                work.allow_startup_call = false;
                return Ok(StreamEventAction::DropStream {
                    interrupt_after_tools_settle: false,
                });
            }
            cancel_and_drain_provider_tools(live, work).await?;
            live.update(|session| session.interrupt_assistant_turn());
            work.allow_startup_call = live.session().has_ready_user_turn();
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
    overflowed: bool,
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
            overflowed: false,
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
        if session
            .provider_tool_item(id)
            .is_some_and(|tool| tool.kind() == crate::agent::types::ToolKind::Question)
        {
            // A question never runs: a valid request waits in the session for the user's
            // answer, an invalid one fails the call.
            // A call that cannot be recorded would never be offered or scheduled and would hang
            // the turn, so the failure is a protocol error rather than silence.
            let recorded = match crate::agent::question::parse_request(&arguments) {
                Ok(_) => session.ask_provider_question(id),
                Err(error) => session.settle_provider_tool(
                    id,
                    crate::tool::ToolResult::from_execution(Err(error), false),
                ),
            };
            recorded.map_err(|_| {
                format!("provider protocol error: invalid question call '{item_id}'")
            })?;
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
            }
        }
        Ok(())
    }
    fn take_admissible(&mut self) -> Vec<ToolInvocation> {
        std::mem::take(&mut self.ready)
    }
    fn fail_incomplete(&mut self, session: &mut Session) {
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
    live: &mut LiveSession,
    work: &mut WorkState,
) -> Result<(), AgentError> {
    live.update(|session| session.revert_child_results());
    cancel_and_drain_scheduler(live, work).await?;
    if live.session().has_submitting_user_turn() && !live.session().has_active_assistant_turn() {
        live.update(recover_startup_gap_user_turn)?;
    } else {
        live.update(|session| session.interrupt_assistant_turn());
    }
    Ok(())
}

fn acknowledge_restorations(
    live: &mut LiveSession,
    session_id: uuid::Uuid,
    turn_ids: &[crate::agent::types::TurnId],
) {
    let acknowledged = live.acknowledge_restorations(session_id, turn_ids);
    if let Err(err) = acknowledged {
        // The stored copy keeps the restoration for redelivery if the acknowledgment cannot be written.
        send_error(
            live,
            AgentError::Other(format!("restoration acknowledgment failed: {err}")),
        );
    }
}

/// Records the active mode where the UI reads it.
fn publish_mode(live: &mut LiveSession, mode_id: String) {
    live.update(|session| session.live_mut().set_mode(&mode_id));
}

/// `SetSetting` in a phase that holds the provider (startup or stream): applies the change live,
/// then, only if it applied, starts the save off the loop.
fn apply_setting_while_running(
    setting: Setting,
    mode: &mut ModeState,
    prompt_modes: &PromptModeRegistry,
    live: &mut LiveSession,
    saves: &mut SaveQueue,
) {
    let Some(state) = unlocked_config(&setting, live) else {
        return;
    };
    match &setting {
        Setting::Model(model) => set_model_while_running(model.clone(), mode, live),
        other => apply_live_setting(other, mode, prompt_modes, live),
    }
    if setting_applied(&setting, mode) {
        start_save(setting, &state, saves);
    }
}

/// `SetSetting` in the idle phase: as `apply_setting_while_running`, but a Model may switch
/// provider like `SetModel` does. A Cancel or Shutdown during the switch saves nothing.
async fn apply_setting_when_idle<P>(
    setting: Setting,
    wait: SwitchWait<'_>,
    slot: ProviderSlot<'_, P>,
    (mode, prompt_modes): (&mut ModeState, &PromptModeRegistry),
    live: &mut LiveSession,
    saves: &mut SaveQueue,
) -> IdleAction {
    let Some(state) = unlocked_config(&setting, live) else {
        return IdleAction::Continue;
    };
    match &setting {
        Setting::Model(model) => {
            if let IdleAction::Shutdown =
                set_model_when_idle(model.clone(), wait, slot, mode, live).await
            {
                return IdleAction::Shutdown;
            }
        }
        other => apply_live_setting(other, mode, prompt_modes, live),
    }
    if setting_applied(&setting, mode) {
        start_save(setting, &state, saves);
    }
    IdleAction::Continue
}

/// Whether the live change a `SetSetting` asked for took effect, read back from the mode state.
fn setting_applied(setting: &Setting, mode: &ModeState) -> bool {
    match setting {
        Setting::Model(model) => mode.settings.model == *model,
        Setting::Mode(mode_id) => mode.active_id == *mode_id,
        Setting::ReasoningEffort(_)
        | Setting::Theme(_)
        | Setting::LogLevel(_)
        | Setting::MaxConcurrentAgents(_)
        | Setting::GitTimeout(_)
        | Setting::ToolLimit(..)
        | Setting::ShellRules(_)
        | Setting::ReadRoots(_) => true,
    }
}

/// Applies the settings that take effect without the provider: the mode and the reasoning
/// effort. Settings that only need saving apply trivially; a Model is handled per phase.
fn apply_live_setting(
    setting: &Setting,
    mode: &mut ModeState,
    prompt_modes: &PromptModeRegistry,
    live: &mut LiveSession,
) {
    match setting {
        Setting::Mode(mode_id) => apply_set_mode(mode_id.clone(), mode, prompt_modes, live),
        Setting::ReasoningEffort(effort) => {
            mode.settings.reasoning_effort = *effort;
            live.update(|session| session.set_reasoning_effort(*effort));
        }
        Setting::Theme(_)
        | Setting::LogLevel(_)
        | Setting::MaxConcurrentAgents(_)
        | Setting::GitTimeout(_)
        | Setting::ToolLimit(..)
        | Setting::ShellRules(_)
        | Setting::ReadRoots(_)
        | Setting::Model(_) => {}
    }
}

/// The published config, unless none is loaded or an environment variable locks the key; both
/// report an error and leave the file alone. Only the root holds a config; children never reach
/// here (`child_command_allowed`).
fn unlocked_config(setting: &Setting, live: &mut LiveSession) -> Option<Arc<ConfigState>> {
    let key = setting.key();
    let Some(state) = live.session().live().config().cloned() else {
        send_error(live, AgentError::Config("no config is loaded".into()));
        return None;
    };
    if let Some(lock) = state.env_locks.get(&key) {
        send_error(
            live,
            AgentError::Config(format!("{key} is set by {} and cannot be saved", lock.var)),
        );
        return None;
    }
    Some(state)
}

/// Queues the save of one applied setting to `miso.toml` off the loop; `publish_save` reports the
/// outcome when the write finishes. Saving the model also drops the legacy top-level provider key.
fn start_save(setting: Setting, state: &ConfigState, saves: &mut SaveQueue) {
    saves.push(setting, state.path.to_path_buf());
}

/// Publishes a finished save: the new Saved Defaults with `save_error` cleared, or the failure as
/// `save_error`. Applied to the config published now, since other settings may have moved it.
fn publish_save(live: &mut LiveSession, joined: Result<SaveOutcome, JoinError>) {
    let (key, outcome) = match joined {
        Ok(done) => done,
        Err(error) => {
            tracing::warn!(%error, "config save task failed");
            return;
        }
    };
    let Some(state) = live.session().live().config().cloned() else {
        return;
    };
    let mut next = (*state).clone();
    match outcome {
        Ok(saved) => {
            next.saved = Arc::new(saved);
            next.save_error = None;
        }
        Err(message) => next.save_error = Some(Arc::new((key, message))),
    }
    live.update(|session| session.live_mut().set_config(Arc::new(next)));
}

/// Records an error in the Session's live state, where the UI (root) or the root (child) reads it.
fn send_error(live: &mut LiveSession, err: AgentError) {
    live.update(|session| session.live_mut().set_error(err));
}

#[cfg(test)]
mod harness;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod child_tests;

#[cfg(test)]
mod config_tests;

#[cfg(test)]
mod provider_switch_tests;

#[cfg(test)]
mod root_subagent_tests;

#[cfg(test)]
mod rule_tests;

#[cfg(test)]
mod submission_tests;
