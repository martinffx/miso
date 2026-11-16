use crate::agent::definitions::AgentCatalog;
use crate::agent::projection::prompt_projection_with_limits;
use crate::agent::protocol::{AcceptedSubmission, AgentError, Builtin, Command, SubmissionId};
mod active_choice;
mod child_run;
mod config_saves;
mod prompt_decisions;
mod provider_call;
mod root_subagents;
mod rule_watch;
mod submission;
mod tool_call_assembly;
mod work;
use crate::agent::live_session::LiveSession;
use crate::agent::shell_permissions::{
    LoopRules, PermissionRule, SessionRuleWriter, ShellPermissions,
};
use crate::agent::subagents::{ChildEvent, CoordinatorConfig, SubagentCoordinator};
use crate::agent::tools::subagent::delegation_tools;
use crate::agent::types::{CallSettings, Session, SessionKind};
use crate::config::ToolLimits;
use crate::instructions::InstructionSet;
use crate::prompt::PromptModeRegistry;
use crate::provider::factory::{ActiveProvider, ProviderPool};
use crate::provider::trait_def::Provider;
use crate::tool::{Scheduler, ToolRegistry};
use active_choice::{ActiveChoice, Change, ProviderSwitch, SwitchWait};
use child_run::ChildRun;
pub(crate) use child_run::child_task;
use config_saves::SaveQueue;
use prompt_decisions::{answer, decide, recheck, refuse_reply};
use provider_call::{CallEvent, CallStage, ProviderCall};
use root_subagents::{
    ChildSignal, RootSubagents, cancel_children, drain_children, forward_child_event, route_command,
};
use rule_watch::RuleWatch;
use std::path::PathBuf;
use std::sync::Arc;
use submission::{
    SubmissionStep, TurnActivity, handle_submission, prepare_activated_session, record_submission,
};
use tokio::sync::mpsc;
use work::{StopPhase, StopPoint, Work, settle_turn};

/// Everything one agent loop needs to run. Tests build it with `LoopConfig::new` and override
/// fields; production builds the root's through `agent_task_with_subagents` and a child's
/// through `child_task`.
pub struct LoopConfig<P> {
    pub commands: mpsc::UnboundedReceiver<Command>,
    pub provider: P,
    pub settings: CallSettings,
    pub session: Session,
    pub live: LiveSession,
    pub prompt_modes: PromptModeRegistry,
    pub mode_id: String,
    pub instructions: InstructionSet,
    pub registry: Arc<ToolRegistry>,
    pub limits: ToolLimits,
    pub skills: Arc<crate::skills::SkillCatalog>,
    pub wiring: LoopWiring<P>,
}

/// What distinguishes a root loop or a child loop from a bare one: its place in the delegation
/// tree and its shell rules. Opaque outside the loop; `Default` is a loop with no children.
pub struct LoopWiring<P> {
    admission: Option<crate::tool::SharedAdmission>,
    catalog: Option<Arc<AgentCatalog>>,
    subagents: Option<RootSubagents>,
    /// Read access for every loop, write access for the root only.
    rules: LoopRules,
    provider_switch: Option<ProviderSwitch<P>>,
}

impl<P> Default for LoopWiring<P> {
    fn default() -> Self {
        Self {
            admission: None,
            catalog: None,
            subagents: None,
            rules: LoopRules::None,
            provider_switch: None,
        }
    }
}

impl<P> LoopConfig<P> {
    /// The built-in `code` mode, default settings, instructions, limits and skills, and no
    /// children.
    pub fn new(
        commands: mpsc::UnboundedReceiver<Command>,
        provider: P,
        session: Session,
        live: LiveSession,
        registry: Arc<ToolRegistry>,
    ) -> Self {
        Self {
            commands,
            provider,
            settings: CallSettings::default(),
            session,
            live,
            prompt_modes: PromptModeRegistry::built_in(),
            mode_id: "code".to_string(),
            instructions: InstructionSet::default(),
            registry,
            limits: ToolLimits::default(),
            skills: Arc::default(),
            wiring: LoopWiring::default(),
        }
    }
}

/// Production root runtime.
pub(crate) async fn agent_task_with_subagents(
    config: LoopConfig<Arc<ActiveProvider>>,
    providers: ProviderPool,
    auth_path: PathBuf,
    catalog: Arc<AgentCatalog>,
    max_children: usize,
    shell_permissions: ShellPermissions,
    rule_writer: SessionRuleWriter,
) -> Result<(), AgentError> {
    let admission = crate::tool::SharedAdmission::new(config.limits.concurrent_tools);
    let child_shell_rules = shell_permissions.clone();
    let store = config.live.store().clone();
    let child_catalog = catalog.clone();
    let child_limits = config.limits.clone();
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
    let switch = ProviderSwitch::from_pool(providers, auth_path);
    let subagents = RootSubagents::new(config.session.id(), factory);
    let mut registry = (*config.registry).clone();
    registry
        .register_all(delegation_tools(&catalog, subagents.binding()))
        .map_err(|error| AgentError::Config(error.to_string()))?;
    run_agent_loop(LoopConfig {
        registry: Arc::new(registry),
        wiring: LoopWiring {
            admission: Some(admission),
            catalog: Some(catalog),
            subagents: Some(subagents),
            rules: LoopRules::Root {
                reader: shell_permissions,
                writer: rule_writer,
            },
            provider_switch: Some(switch),
        },
        // The root builds its own wiring above; the caller's is replaced.
        ..config
    })
    .await
    .map(|_| ())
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

    /// The next child event, usable directly as a `tokio::select!` arm.
    ///
    /// Re-reads `self` on every call rather than capturing a receiver up front, so it stays
    /// correct across `RootSubagents::refresh` swapping in a new receiver (and across tests that
    /// overwrite `.events` directly). With no children the future never resolves, so the arm is
    /// naturally excluded from a `select!` without an `if` guard.
    async fn next_child_event(&mut self) -> Option<ChildEvent> {
        match self {
            LoopRole::Root(Some(children)) => children.recv_event().await,
            LoopRole::Root(None) | LoopRole::Child(_) => std::future::pending().await,
        }
    }
}

/// Read-only per-run configuration threaded through the command helpers:
/// everything they consult but never mutate. All references, so it is `Copy`
/// and helpers take it by value.
#[derive(Clone, Copy)]
struct LoopEnv<'a> {
    catalog: Option<&'a AgentCatalog>,
    instruction_set: &'a InstructionSet,
    registry: &'a Arc<ToolRegistry>,
    tool_limits: &'a ToolLimits,
    /// Skill Catalog that resolves Composer submissions (empty for child loops).
    skills: &'a crate::skills::SkillCatalog,
    rules: &'a LoopRules,
}

/// Everything a loop mutates while driving provider calls and tools: the
/// tool/materialization machinery, the call phase, the Active Choice and the config saves running
/// off the loop.
struct LoopState<P> {
    work: Work,
    saves: SaveQueue,
    call: ProviderCall,
    choice: ActiveChoice<P>,
}

/// Applies a child event to the root's Live Session and, if the child
/// completed or failed, raises the coordinator's Wake signal (a pending Cancel
/// still wins). Shared by every `select!` arm that awaits `next_child_event()`.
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

/// The agent loop: a long-lived async task that owns one session.
///
/// Spawned once when the session starts. It owns the session as a stack local and runs until
/// the command channel closes, using `tokio::select!` to process commands and stream events
/// concurrently, so cancellation can be handled mid-stream.
pub async fn run_agent_loop<P: Provider + Send + 'static>(
    config: LoopConfig<P>,
) -> Result<Session, AgentError> {
    let LoopConfig {
        commands: mut command_rx,
        provider,
        settings: initial_settings,
        session: initial_session,
        mut live,
        prompt_modes,
        mode_id: initial_mode_id,
        instructions: instruction_set,
        registry,
        limits: tool_limits,
        skills,
        wiring:
            LoopWiring {
                admission: shared_admission,
                catalog: agent_catalog,
                subagents,
                rules,
                provider_switch,
            },
    } = config;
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
        SessionKind::Delegated(_) => LoopRole::Child(ChildRun::default()),
    };
    let finished = async {
    let choice = ActiveChoice::new(
        provider,
        initial_settings,
        prompt_modes,
        &initial_mode_id,
        provider_switch,
    )?;
    let scheduler = shared_admission.map_or_else(
        || Scheduler::with_limits(tool_limits.concurrent_tools, &tool_limits),
        |admission| Scheduler::with_shared_admission_and_limits(admission, &tool_limits),
    );
    live.update(|session| {
        session.replace_settings(choice.settings().clone());
        session.live_mut().set_mode(choice.mode().id());
    });
    activate_session_rules(&rules, live.session());
    let mut state = LoopState {
        work: Work::new(scheduler, live.session()),
        saves: SaveQueue::default(),
        call: ProviderCall::new(),
        choice,
    };
    let env = LoopEnv {
        catalog,
        instruction_set: &instruction_set,
        registry: &registry,
        tool_limits: &tool_limits,
        skills: &skills,
        rules: &rules,
    };

    let result: Result<(), AgentError> = async {
    prepare_activated_session(env, &mut live, &mut state.work).await?;

    let mut had_awaiting = false;
    let mut rule_watch = RuleWatch::new(env.rules.reader());
    loop {
        // While the provider opens its stream the loop only serves events: the signals, the
        // launch refresh and the startup gate below were decided before it began.
        if !matches!(state.call.stage(), CallStage::Starting { .. }) {
            match role.root_subagents().map(RootSubagents::signal) {
                Some(ChildSignal::Cancel) => {
                    drain_children(role.root_subagents_mut(), &mut live, env.rules).await?;
                }
                Some(ChildSignal::Wake) => state.work.wake(),
                Some(ChildSignal::Idle) | None => {}
            }
            if let Some(children) = role.root_subagents_mut() {
                children
                    .refresh_if_stale(
                        live.session(),
                        (state.choice.settings(), state.choice.mode()),
                        &state.call,
                        env,
                    )
                    .await?;
            }
            if matches!(role, LoopRole::Child(_)) && !state.call.is_streaming() && state.work.is_idle()
                && !live.session().has_active_assistant_turn() && !state.work.start_requested() {
                break;
            }
            let awaiting = !live.session().awaiting_approvals().is_empty();
            if awaiting && !had_awaiting {
                // Approvals cannot be decided while the response streams, so a rule added meanwhile
                // has not reached these calls yet. Apply the current rules as the calls first appear.
                if let Some(applied) = recheck(&mut live, env.rules) {
                    applied.settle(&mut live, &mut state.work, &mut state.call);
                }
            }
            had_awaiting = awaiting;
            if state.call.stage() == CallStage::Idle
                && state.work.may_start(live.session())
                && !live.session().is_in_flight()
            {
                request_stream(&mut role, env, &mut live, &mut state);
            }
        }

        let stage = state.call.stage();
        let next = tokio::select! {
            biased;
            () = live.closed() => Next::Shutdown,
            cmd = command_rx.recv() => {
                if stage == CallStage::Streaming && cmd.as_ref().is_some_and(|cmd| cmd.is_cancel(live.session().id())) {
                    state.call.cancel();
                }
                let phase = match stage {
                    CallStage::Idle => Phase::Idle(&mut command_rx),
                    CallStage::Streaming => Phase::Stream,
                    CallStage::Starting { continuation_start } => {
                        Phase::StartupGap { continuation_start }
                    }
                };
                let next = dispatch_command(&mut role, env, &mut live, cmd, &mut state, phase).await?;
                if stage == CallStage::Idle && state.work.is_idle() {
                    state.call.clear_interrupt();
                }
                next
            }
            event = state.call.next() => {
                match event {
                    CallEvent::Started { continuation_start } => {
                        if continuation_start {
                            let _ = live.update(|session| session.resume_assistant_continuation());
                        }
                        if matches!(role, LoopRole::Child(_)) {
                            live.update(|session| session.live_mut().clear_error());
                        }
                    }
                    CallEvent::Event(maybe_event) => {
                        let outcome = state.call.apply(&mut live, maybe_event).await?;
                        if let LoopRole::Child(child_run) = &mut role {
                            child_run.observe(&outcome);
                        }
                        state.work.settle_call(&mut live, outcome).await?;
                    }
                }
                Next::Continue
            }
            child_event = role.next_child_event() => {
                if let Some(event) = child_event {
                    forward_and_wake(&mut role, event, &mut live, env.rules)?;
                }
                Next::Continue
            }
            rules_changed = rule_watch.changed(),
                if stage == CallStage::Idle && !state.work.is_idle() && rule_watch.is_active() => {
                if rules_changed
                    && let Some(applied) = recheck(&mut live, env.rules)
                {
                    applied.settle(&mut live, &mut state.work, &mut state.call);
                }
                Next::Continue
            }
            scheduler_event = state.work.next_event(), if !state.work.is_idle() => {
                state.work.reduce(&mut live, scheduler_event)?;
                // Keyed to the scheduler being idle, not to `has_open_tool_item`: the
                // scheduler reducer settles calls without access to the call state, so
                // this is where the deferred interrupt runs after a scheduler result.
                if state.call.interrupt_pending() && state.work.is_idle() {
                    live.update(|session| state.work.interrupt(session, &mut state.call));
                }
                Next::Continue
            }
            saved = state.saves.next(), if !state.saves.is_empty() => {
                if let Some(joined) = saved {
                    config_saves::publish(&mut live, joined);
                }
                Next::Continue
            }
        };
        match next {
            Next::Continue => {}
            Next::Abandon => {
                // A startup was already dropped by the command that ended it.
                if stage == CallStage::Streaming {
                    state.call.abandon();
                }
            }
            Next::Shutdown => {
                state.call.drop_startup();
                state.work.stop(&mut live, StopPoint::Shutdown).await?;
                break;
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
        return child_run.finish(&mut live, &mut state.work, &result).await;
    }
    result.and(cleanup)
    }.await;
    finished.map(|_| live.session().clone())
}

/// Makes the live rule handle reflect `session`'s stored shell rules. Only the root loop holds a
/// writer, so a child loop (or a legacy loop with no rules) leaves the handle alone.
fn activate_session_rules(rules: &LoopRules, session: &Session) {
    if let Some(writer) = rules.writer() {
        writer.replace(session.shell_rules().clone());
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

fn revert_submitting_user_turns(session: &mut Session) -> Result<(), AgentError> {
    session
        .revert_submitting_user_turns_to_ready(&session.submitting_user_turn_ids())
        .map_err(AgentError::from)
}

/// Asks the provider for the next stream: selects the turns and child results the call will
/// carry, projects the prompt and puts the call in its `Starting` phase.
fn request_stream<P: Provider + Send + 'static>(
    role: &mut LoopRole,
    env: LoopEnv<'_>,
    live: &mut LiveSession,
    state: &mut LoopState<P>,
) {
    let LoopEnv {
        instruction_set,
        registry,
        tool_limits,
        ..
    } = env;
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
    let startup_prompt = prompt_projection_with_limits(
        state.choice.mode(),
        instruction_set,
        live.session(),
        registry,
        tool_limits,
    );
    let tool_names = startup_prompt.tool_names();
    let session_id = live.session().id();
    let settings = state.choice.settings().clone();
    let provider = state.choice.provider();
    // The startup owns its provider handle so the call can hold it. Locking costs nothing: the
    // provider is only replaced while no call is open, and a dropped startup releases it.
    let startup = Box::pin(async move {
        let provider = provider.lock_owned().await;
        provider
            .stream(session_id, &startup_prompt, &settings)
            .await
    });
    state.call.start(
        startup,
        registry.clone(),
        tool_names,
        tool_limits.clone(),
        continuation_start,
    );
}

/// The `/clear` submission and the phase it arrived in.
struct FreshSession {
    requester: SubmissionId,
    phase: StopPhase,
}

/// Replaces the Session for `/clear`: cancels and drains work, recovers the old Session (its
/// final state is saved as the switch happens), then starts the new one and acknowledges the requester under the new root.
async fn begin_fresh_session(
    role: &mut LoopRole,
    live: &mut LiveSession,
    work: &mut Work,
    settings: &CallSettings,
    rules: &LoopRules,
    fresh: FreshSession,
) -> Result<(), AgentError> {
    let FreshSession { requester, phase } = fresh;
    cancel_children(role.root_subagents_mut(), live);
    work.stop(live, StopPoint::NewSession(phase)).await?;
    drain_children(role.root_subagents_mut(), live, rules).await?;
    live.begin_new_session(settings.clone());
    activate_session_rules(rules, live.session());
    record_submission(
        live,
        requester,
        Ok(AcceptedSubmission::Builtin(Builtin::NewSession)),
    );
    Ok(())
}

/// What the loop does after a command.
enum Next {
    Continue,
    /// Stream and startup gap: the provider call was cancelled or replaced, so the caller
    /// drops it.
    Abandon,
    Shutdown,
}

/// The loop phase a command arrives in. Most commands behave the same in every phase; the
/// arms of `dispatch_command` branch on the phase where they differ.
enum Phase<'a> {
    /// No provider call is open; the command channel lets a Model change stay responsive while
    /// it swaps the provider.
    Idle(&'a mut mpsc::UnboundedReceiver<Command>),
    /// A provider stream is open.
    Stream,
    /// The provider call is starting; the caller drops it on `Next::Abandon`.
    StartupGap { continuation_start: bool },
}

impl Phase<'_> {
    /// The phase a stop happens in.
    fn stop_phase(&self) -> StopPhase {
        match *self {
            Phase::Idle(_) => StopPhase::Idle,
            Phase::Stream => StopPhase::Stream,
            Phase::StartupGap { continuation_start } => {
                StopPhase::StartupGap { continuation_start }
            }
        }
    }
}

/// What a Model change needs to resolve a provider switch: only the idle phase can switch.
fn switch_wait<'a>(
    phase: Phase<'a>,
    role: &'a mut LoopRole,
    skills: &'a crate::skills::SkillCatalog,
    live: &LiveSession,
    work: &Work,
    call: &ProviderCall,
) -> Option<SwitchWait<'a>> {
    match phase {
        Phase::Idle(commands) => Some(SwitchWait::new(
            TurnActivity::of(live.session(), work, call),
            commands,
            role.root_subagents_mut(),
            skills,
        )),
        Phase::Stream | Phase::StartupGap { .. } => None,
    }
}

/// The one command dispatcher. `None` means the command channel closed. `route_command` runs
/// before `child_command_allowed`.
async fn dispatch_command<P>(
    role: &mut LoopRole,
    env: LoopEnv<'_>,
    live: &mut LiveSession,
    cmd: Option<Command>,
    state: &mut LoopState<P>,
    phase: Phase<'_>,
) -> Result<Next, AgentError> {
    let LoopState {
        work,
        call,
        choice,
        saves,
    } = state;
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
                Some(command) => command,
                None => return Ok(Next::Continue),
            }
        }
        None => return Ok(Next::Shutdown),
    };
    if !child_command_allowed(live.session(), &cmd) {
        return Ok(Next::Continue);
    }
    let idle = matches!(phase, Phase::Idle(_));
    // Replies are only taken while idle: a question is offered, and a paused turn waits, once
    // the response is complete.
    if !idle
        && matches!(
            cmd,
            Command::QuestionResponse(_)
                | Command::ToolResponse { .. }
                | Command::ToolApproval { .. }
        )
    {
        let reason = match cmd {
            Command::ToolResponse { .. } => "tool responses require a paused assistant turn",
            _ => "that question is not waiting",
        };
        refuse_reply(live, cmd, reason);
        return Ok(Next::Continue);
    }
    match cmd {
        Command::SessionCommand { .. } => {}
        Command::AcknowledgeRestoration {
            session_id,
            turn_ids,
        } => acknowledge_restorations(live, session_id, &turn_ids),
        Command::QuestionResponse(response) => {
            if let Some(applied) = answer(live, response) {
                applied.settle(live, work, call);
            }
        }
        Command::SubmitComposer {
            submission_id,
            text,
        } => {
            let activity = match &phase {
                Phase::Idle(_) => TurnActivity::of(live.session(), work, call),
                Phase::Stream | Phase::StartupGap { .. } => TurnActivity::Running,
            };
            let stop_phase = phase.stop_phase();
            match handle_submission(env, choice, live, work, submission_id, &text, activity).await?
            {
                SubmissionStep::Handled => {}
                SubmissionStep::NewSession => {
                    let fresh = FreshSession {
                        requester: submission_id,
                        phase: stop_phase,
                    };
                    call.drop_startup();
                    begin_fresh_session(role, live, work, choice.settings(), env.rules, fresh)
                        .await?;
                    if !idle {
                        return Ok(Next::Abandon);
                    }
                }
            }
        }
        Command::ToolResponse {
            tool_item_id,
            response,
        } => {
            if let Err(err) =
                live.update(|session| session.complete_tool_item(tool_item_id, response))
            {
                send_error(live, AgentError::from(err));
            } else {
                work.settle(live);
            }
        }
        Command::ToolApproval {
            tool_item_id,
            decision,
        } => {
            if let Some(applied) = decide(live, &[tool_item_id], decision, env.rules) {
                applied.settle(live, work, call);
            }
        }
        Command::Cancel => {
            let point = StopPoint::Cancel(phase.stop_phase());
            call.drop_startup();
            work.stop(live, point).await?;
            if !idle {
                return Ok(Next::Abandon);
            }
        }
        Command::Shutdown => return Ok(Next::Shutdown),
        Command::AddSessionShellRules(added) => {
            apply_session_rule_change(env.rules, live, SessionRuleChange::Add(added));
        }
        Command::RemoveSessionShellRule(rule) => {
            apply_session_rule_change(env.rules, live, SessionRuleChange::Remove(rule));
        }
        Command::SetModel(model) => {
            let wait = switch_wait(phase, role, env.skills, live, work, call);
            if choice.set_model(model, wait, live).await == Change::Shutdown {
                return Ok(Next::Shutdown);
            }
        }
        Command::SetMode(mode_id) => {
            choice.set_mode(&mode_id, live);
        }
        Command::SetSetting(setting) => {
            let Some(request) = config_saves::request(setting, live) else {
                return Ok(Next::Continue);
            };
            let wait = switch_wait(phase, role, env.skills, live, work, call);
            match choice.apply_setting(request.setting(), wait, live).await {
                Change::Applied => saves.commit(request),
                Change::Unchanged => {}
                Change::Shutdown => return Ok(Next::Shutdown),
            }
        }
    }
    Ok(Next::Continue)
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
