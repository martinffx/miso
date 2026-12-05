use crate::agent::definitions::AgentCatalog;
use crate::agent::projection::prompt_projection_with_limits;
use crate::agent::protocol::{Action, AgentError, Command, Outcome};
mod active_choice;
mod assistant_turns;
mod child_run;
mod config_saves;
mod prompt_decisions;
mod provider_call;
mod root_subagents;
mod rule_watch;
mod submission;
mod tool_call_assembly;
mod work;
use crate::agent::config_owner::ConfigFollow;
use crate::agent::live_session::LiveSession;
use crate::agent::shell_permissions::{
    LoopRules, PermissionRule, SessionRuleWriter, ShellPermissions,
};
use crate::agent::subagents::{ChildEvent, ChildHandoff, CoordinatorConfig, SubagentCoordinator};
use crate::agent::tools::subagent::delegation_tools;
use crate::agent::types::event::{Rejection, SessionDraft};
use crate::agent::types::{CallSettings, LiveChange, Session, SessionKind};
use crate::config::ToolLimits;
use crate::instructions::InstructionSet;
use crate::prompt::PromptModeRegistry;
use crate::provider::factory::{ActiveProvider, ProviderPool};
use crate::provider::trait_def::Provider;
use crate::tool::{Scheduler, ToolRegistry};
use active_choice::{ActiveChoice, Change, ProviderSwitch, SwitchWait};
use child_run::ChildRun;
#[cfg(test)]
pub(crate) use child_run::child_task;
pub(crate) use child_run::child_task_with_handoff;
use config_saves::SaveQueue;
use prompt_decisions::{answer, decide, recheck, refuse_reply};
use provider_call::{CallEvent, CallStage, ProviderCall};
use root_subagents::{
    ChildSignal, RootSubagents, Routed, answer_drained, cancel_children, cancels_stream,
    drain_children, forward_child_event, route_command,
};
use rule_watch::RuleWatch;
use std::path::PathBuf;
use std::sync::Arc;
use submission::{SubmissionStep, handle_submission, prepare_activated_session};
use tokio::sync::mpsc;
use work::{StopPoint, Work};

/// Everything one agent loop needs to run. Tests build it with `LoopConfig::new` and override
/// fields; production builds the root's through `agent_task_with_subagents` and a child's
/// through `child_task`.
pub struct LoopConfig<P> {
    pub commands: mpsc::UnboundedReceiver<Command>,
    pub provider: P,
    pub settings: CallSettings,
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
    /// A child loop's handoff to its coordinator: the servicing flag it clears and the reply
    /// index it shares. None for a root loop or a bare loop.
    handoff: Option<ChildHandoff>,
    /// The config owner a root saves through and follows. None for a child or a bare loop.
    pub(crate) config: Option<ConfigFollow>,
}

impl<P> Default for LoopWiring<P> {
    fn default() -> Self {
        Self {
            admission: None,
            catalog: None,
            subagents: None,
            rules: LoopRules::None,
            provider_switch: None,
            handoff: None,
            config: None,
        }
    }
}

impl<P> LoopConfig<P> {
    /// The built-in `code` mode, default settings, instructions, limits and skills, and no
    /// children.
    pub fn new(
        commands: mpsc::UnboundedReceiver<Command>,
        provider: P,
        live: LiveSession,
        registry: Arc<ToolRegistry>,
    ) -> Self {
        Self {
            commands,
            provider,
            settings: CallSettings::default(),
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
    #[cfg(feature = "daemon")]
    let child_feeds = config.live.feed_handle().children();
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
            #[cfg(feature = "daemon")]
            child_feeds.clone(),
        )
    });
    let switch = ProviderSwitch::from_pool(providers, auth_path);
    let subagents = RootSubagents::new(config.live.session().id(), factory);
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
            handoff: None,
            config: config.wiring.config,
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
    /// coordinator wired in (a loop with no children); `Some` for the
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
    /// call `replace_events`). With no children the future never resolves, so the arm is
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
/// still wins). Called from the `select!` arm that awaits `next_child_event()`.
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
pub async fn run_agent_loop<P: Provider + Send + Sync + 'static>(
    config: LoopConfig<P>,
) -> Result<Session, AgentError> {
    let LoopConfig {
        commands: mut command_rx,
        provider,
        settings: initial_settings,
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
                handoff,
                config: config_follow,
            },
    } = config;
    let catalog = agent_catalog.as_deref();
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
    live.change(|draft| {
        draft.replace_settings(choice.settings().clone());
        draft.emit(LiveChange::Mode(choice.mode().id().to_string()));
    });
    activate_session_rules(&rules, live.session());
    let mut state = LoopState {
        work: Work::new(scheduler, live.session()),
        saves: SaveQueue::new(config_follow),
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

    // A child writes each reply it settles into the index its coordinator already holds, so a
    // retry through the root is answered for the child's whole life, before and after exit.
    if let Some(handoff) = &handoff {
        live.share_replies(handoff.replies.clone());
    }

    let result = drive_loop(&mut role, env, &mut live, &mut state, &mut command_rx).await;
    // Settle the request the loop was serving when it stopped, so its id is answered rather than
    // left hanging (a Cancel during teardown included).
    live.finish_request();
    // The loop no longer polls its command channel: a command sent from here on must be refused
    // rather than queued for a task that will never read it. A same-id retry is still answered
    // from the shared index the child wrote; anything else is `NotWaiting`.
    if let Some(handoff) = &handoff {
        handoff
            .servicing
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }
    command_rx.close();
    // Drain with the blocking `recv`, not `try_recv`: after `close()`, a concurrent `send` may
    // have reserved a permit but not pushed its value yet, and `try_recv` would report the queue
    // empty and drop a request the sender was told was queued. `recv` returns every value already
    // committed to the channel before it reports the end.
    while let Some(command) = command_rx.recv().await {
        answer_drained(command, &live, handoff.as_ref());
    }

    // Both cleanup steps must run even if one fails, and neither may replace `result`:
    // the loop's own outcome is what the caller (and delegated-settlement below) needs.
    let drain_result = drain_children(role.root_subagents_mut(), &mut live, &rules).await;
    let shutdown_result = match &mut role {
        LoopRole::Root(subagents) => match subagents.take() {
            Some(children) => children.shutdown().await,
            None => Ok(()),
        },
        LoopRole::Child(_) => Ok(()),
    };
    let cleanup = drain_result.and(shutdown_result);

    let finished = match &role {
        LoopRole::Child(child_run) => child_run.finish(&mut live, &mut state.work, &result).await,
        LoopRole::Root(_) => result.and(cleanup),
    };
    let session = finished.map(|()| live.session().clone());
    live.close().await;
    session
}

/// The loop itself: serves commands, the provider call, children, rules, the scheduler and config
/// saves until the command channel closes, a Shutdown arrives or a child has nothing left to do.
async fn drive_loop<P: Provider + Send + Sync + 'static>(
    role: &mut LoopRole,
    env: LoopEnv<'_>,
    live: &mut LiveSession,
    state: &mut LoopState<P>,
    command_rx: &mut mpsc::UnboundedReceiver<Command>,
) -> Result<(), AgentError> {
    prepare_activated_session(env, live, &mut state.work).await?;

    let mut had_awaiting = false;
    let mut rule_watch = RuleWatch::new(env.rules.reader());
    // The writer's background failure, once. A batch is acknowledged on enqueue, so a failure
    // after that has no commit to observe it: the watcher wakes the loop to report it.
    let mut write_failures = live.failure_watcher();
    loop {
        live.finish_request();
        // While the provider opens its stream the loop only serves events: the signals, the
        // launch refresh and the start latch below were decided before it began.
        if !matches!(state.call.stage(), CallStage::Starting { .. }) {
            match role.root_subagents().map(RootSubagents::signal) {
                Some(ChildSignal::Cancel) => {
                    drain_children(role.root_subagents_mut(), live, env.rules).await?;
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
            if matches!(role, LoopRole::Child(_))
                && state.call.stage() != CallStage::Streaming
                && state.work.is_idle()
                && !live.session().has_active_assistant_turn()
                && !state.work.start_latched()
            {
                break;
            }
            let awaiting = !live.session().awaiting_approvals().is_empty();
            if awaiting && !had_awaiting {
                // Approvals cannot be decided while the response streams, so a rule added meanwhile
                // has not reached these calls yet. Apply the current rules as the calls first appear.
                if let Some(applied) = recheck(live, env.rules) {
                    applied.settle(live, &mut state.work, &mut state.call);
                }
            }
            had_awaiting = awaiting;
            if state.call.stage() == CallStage::Idle
                && state.work.may_start(live.session())
                && !live.session().is_in_flight()
            {
                request_stream(role, env, live, state);
            }
        }

        let stage = state.call.stage();
        let next = tokio::select! {
            biased;
            () = live.closed() => Next::Shutdown,
            changed = write_failures.changed() => {
                if changed.is_ok() {
                    let failure = write_failures.borrow_and_update().clone();
                    if let Some((generation, session_id, message)) = failure {
                        live.report_background_write_failure(generation, session_id, &message);
                    }
                }
                Next::Continue
            }
            cmd = command_rx.recv() => {
                if stage == CallStage::Streaming
                    && cmd.as_ref().is_some_and(|cmd| cancels_stream(cmd, live))
                {
                    state.call.cancel();
                }
                let next = dispatch_command(role, env, live, cmd, state, stage, command_rx).await?;
                if stage == CallStage::Idle {
                    state.work.after_idle_command(&mut state.call);
                }
                next
            }
            event = state.call.next() => {
                match event {
                    CallEvent::Started { continuation_start } => {
                        if continuation_start {
                            let _ = live.change(assistant_turns::resume);
                        }
                        if matches!(role, LoopRole::Child(_)) {
                            live.change(|draft| draft.emit(LiveChange::Error(None)));
                        }
                    }
                    CallEvent::Event(maybe_event) => {
                        let outcome = state.call.apply(live, maybe_event)?;
                        if let LoopRole::Child(child_run) = &mut *role {
                            child_run.observe(&outcome);
                        }
                        state.work.apply_call_outcome(live, outcome).await?;
                    }
                }
                Next::Continue
            }
            child_event = role.next_child_event() => {
                if let Some(event) = child_event {
                    forward_and_wake(role, event, live, env.rules)?;
                }
                Next::Continue
            }
            rules_changed = rule_watch.changed(),
                if stage == CallStage::Idle && !state.work.is_idle() && rule_watch.is_active() => {
                if rules_changed
                    && let Some(applied) = recheck(live, env.rules)
                {
                    applied.settle(live, &mut state.work, &mut state.call);
                }
                Next::Continue
            }
            scheduler_event = state.work.next_event(), if !state.work.is_idle() => {
                state.work.reduce(live, scheduler_event)?;
                state.work.after_scheduler_event(live, &mut state.call);
                Next::Continue
            }
            saved = state.saves.next(), if state.saves.listening() => {
                if let Some(config) = saved {
                    config_saves::publish(live, config);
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
                state.work.stop(live, StopPoint::Shutdown).await?;
                break;
            }
        }
    }

    Ok(())
}

/// Makes the live rule handle reflect `session`'s stored shell rules. Only the root loop holds a
/// writer, so a child loop (or a loop with no rules) leaves the handle alone.
fn activate_session_rules(rules: &LoopRules, session: &Session) {
    if let Some(writer) = rules.writer() {
        writer.replace(session.shell_rules().clone());
    }
}

enum SessionRuleChange {
    Add(Vec<PermissionRule>),
    Remove(PermissionRule),
}

/// Applies a shell rule change to the root Session: draft, decide, then commit and publish,
/// the same order as a tool approval. A refused change reports an error and leaves both the
/// Session and the live rules as they were.
fn apply_session_rule_change(rules: &LoopRules, live: &mut LiveSession, change: SessionRuleChange) {
    let Some(writer) = rules.writer() else {
        send_error(
            live,
            AgentError::Other("shell permission rules are not available here".to_string()),
        );
        return live.record_rejection(Rejection::RulesRefused);
    };
    let mut prepared = live.draft();
    let changed = match change {
        SessionRuleChange::Add(added) => prepared
            .apply_decider(|s| s.add_shell_rules(&added))
            .map(|()| true),
        SessionRuleChange::Remove(rule) => prepared.apply_decider(|s| s.remove_shell_rule(&rule)),
    };
    match changed {
        Err(error) => {
            send_error(live, AgentError::Other(error.request_message()));
            return live.record_rejection(Rejection::RulesRefused);
        }
        Ok(false) => return,
        Ok(true) => {}
    }
    if prepared.events().is_empty() {
        return;
    }
    live.commit_or_report(prepared);
    writer.replace(live.session().shell_rules().clone());
}

fn child_action_allowed(session: &Session, action: &Action) -> bool {
    matches!(session.kind(), SessionKind::Root { .. })
        || matches!(
            action,
            Action::Cancel { .. } | Action::ToolApproval { .. } | Action::ToolResponse { .. }
        )
}

/// Asks the provider for the next stream: selects the turns and child results the call will
/// carry, projects the prompt and puts the call in its `Starting` phase.
fn request_stream<P: Provider + Send + Sync + 'static>(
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
        live.change(|draft| draft.apply_certain_decider(Session::select_ready_user_turns));
    }
    // A continuation reopens the earlier turn awaiting a tool response and streams
    // the model's reaction into it. Selecting a pending child result here would let
    // it jump ahead of that reaction in every later prompt, so leave the signal
    // alone (a pending Wake stays set): `can_start_provider_call` still starts a
    // fresh call for it once the continuation's turn finalizes.
    if !continuation_start {
        live.change(|draft| {
            draft.apply_certain_decider(|s| s.select_child_results(s.has_submitting_user_turn()))
        });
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
    // The startup owns its provider handle so the call can hold it; the choice swaps in a new
    // handle only while no call is open.
    let startup = Box::pin(async move {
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

/// Replaces the Session for `/clear` arriving in `stage`: cancels and drains work, recovers the
/// old Session (its final state is saved as the switch happens), then starts the new one and
/// replies to `requester` once the new Session is published.
async fn begin_fresh_session(
    role: &mut LoopRole,
    live: &mut LiveSession,
    work: &mut Work,
    settings: &CallSettings,
    rules: &LoopRules,
    stage: CallStage,
) -> Result<(), AgentError> {
    // The /clear request is put aside so the Interrupted turn and the children's writes reach
    // the log now, not when the request settles.
    let suspended = live.suspend_request();
    cancel_children(role.root_subagents_mut(), live);
    work.stop(live, StopPoint::NewSession(stage)).await?;
    drain_children(role.root_subagents_mut(), live, rules).await?;
    live.resume_request(suspended);
    // Beginning the new Session settles the request, so its outcome is recorded first.
    live.record_outcome(Outcome::NewSession { session_id: None });
    live.begin_new_session(settings.clone()).await;
    activate_session_rules(rules, live.session());
    Ok(())
}

/// Records the restorations a Cancel queued (those past the first `before`) as its reply's outcome.
fn record_restored(live: &mut LiveSession, before: usize) {
    let turn_ids: Vec<crate::agent::types::TurnId> = live
        .session()
        .pending_restorations()
        .iter()
        .skip(before)
        .map(|turn| turn.turn_id)
        .collect();
    if !turn_ids.is_empty() {
        live.record_outcome(Outcome::Restored { turn_ids });
    }
}

/// What the loop does after a command.
enum Next {
    Continue,
    /// A provider stream was cancelled or replaced, so the caller abandons it. A startup is
    /// already dropped by the command (`drop_startup`).
    Abandon,
    Shutdown,
}

/// What a Model change needs to resolve a provider switch: only an idle stage with no active
/// turn can switch.
fn switch_wait<'a>(
    stage: CallStage,
    commands: &'a mut mpsc::UnboundedReceiver<Command>,
    role: &'a mut LoopRole,
    skills: &'a crate::skills::SkillCatalog,
    live: &LiveSession,
    work: &Work,
    call: &ProviderCall,
) -> Option<SwitchWait<'a>> {
    (stage == CallStage::Idle && TurnActivity::of(live.session(), work, call) == TurnActivity::Idle)
        .then(|| SwitchWait::new(commands, role.root_subagents_mut(), skills))
}

/// The one command dispatcher, given the `stage` of the Provider Call the command arrives in
/// and the command channel (a Model change serves it while it swaps the provider). `None` means
/// the command channel closed. `route_command` runs before `child_action_allowed`.
async fn dispatch_command<P>(
    role: &mut LoopRole,
    env: LoopEnv<'_>,
    live: &mut LiveSession,
    cmd: Option<Command>,
    state: &mut LoopState<P>,
    stage: CallStage,
    command_rx: &mut mpsc::UnboundedReceiver<Command>,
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
                Some(Routed::Action(action)) => action,
                Some(Routed::Shutdown) => return Ok(Next::Shutdown),
                None => return Ok(Next::Continue),
            }
        }
        None => return Ok(Next::Shutdown),
    };
    if !child_action_allowed(live.session(), &cmd) {
        live.record_rejection(Rejection::ChildNotWaiting);
        return Ok(Next::Continue);
    }
    let idle = stage == CallStage::Idle;
    // Replies are only taken while idle: a question is offered, and a paused turn waits, once
    // the response is complete.
    if !idle
        && matches!(
            cmd,
            Action::QuestionResponse(_) | Action::ToolResponse { .. } | Action::ToolApproval { .. }
        )
    {
        let reason = match cmd {
            Action::ToolResponse { .. } => "tool responses require a paused assistant turn",
            _ => "that question is not waiting",
        };
        refuse_reply(live, cmd, reason, Rejection::NotIdle);
        return Ok(Next::Continue);
    }
    match cmd {
        Action::AcknowledgeRestoration {
            session_id,
            turn_ids,
        } => acknowledge_restorations(live, session_id, &turn_ids).await,
        Action::QuestionResponse(response) => {
            if let Some(applied) = answer(live, response) {
                applied.settle(live, work, call);
            }
        }
        Action::SubmitComposer {
            submission_id,
            text,
        } => {
            let activity = if idle {
                TurnActivity::of(live.session(), work, call)
            } else {
                TurnActivity::Running
            };
            match handle_submission(env, choice, live, work, submission_id, &text, activity).await?
            {
                SubmissionStep::Handled => {}
                SubmissionStep::NewSession => {
                    call.drop_startup();
                    begin_fresh_session(role, live, work, choice.settings(), env.rules, stage)
                        .await?;
                    if !idle {
                        return Ok(Next::Abandon);
                    }
                }
            }
        }
        Action::ToolResponse {
            tool_item_id,
            response,
        } => {
            if let Err(err) = live.change(|draft| {
                draft.apply_decider(|s| s.complete_tool_item(tool_item_id, response))
            }) {
                send_error(live, AgentError::from(err));
                live.record_rejection(Rejection::NotWaiting);
            } else {
                work.after_tool_response(live);
            }
        }
        Action::ToolApproval {
            tool_item_id,
            decision,
        } => {
            if let Some(applied) = decide(live, &[tool_item_id], decision, env.rules) {
                applied.settle(live, work, call);
            }
        }
        Action::Cancel { .. } => {
            let point = StopPoint::Cancel(stage);
            call.drop_startup();
            let before = live.session().pending_restorations().len();
            work.stop(live, point).await?;
            record_restored(live, before);
            if !idle {
                return Ok(Next::Abandon);
            }
        }
        Action::AddSessionShellRules(added) => {
            apply_session_rule_change(env.rules, live, SessionRuleChange::Add(added));
        }
        Action::RemoveSessionShellRule(rule) => {
            apply_session_rule_change(env.rules, live, SessionRuleChange::Remove(rule));
        }
        Action::SetModel(model) => {
            let wait = switch_wait(stage, command_rx, role, env.skills, live, work, call);
            if choice.set_model(model, wait, live).await == Change::Shutdown {
                return Ok(Next::Shutdown);
            }
        }
        Action::SetMode(mode_id) => {
            choice.set_mode(&mode_id, live);
        }
        Action::SetSetting(setting) => {
            let Some(request) = config_saves::request(setting, live) else {
                return Ok(Next::Continue);
            };
            let wait = switch_wait(stage, command_rx, role, env.skills, live, work, call);
            match choice.apply_setting(request.setting(), wait, live).await {
                Change::Applied => saves.commit(request),
                Change::Unchanged => {}
                Change::Shutdown => return Ok(Next::Shutdown),
            }
        }
    }
    Ok(Next::Continue)
}

async fn acknowledge_restorations(
    live: &mut LiveSession,
    session_id: uuid::Uuid,
    turn_ids: &[crate::agent::types::TurnId],
) {
    let acknowledged = live.acknowledge_restorations(session_id, turn_ids).await;
    if let Err(err) = acknowledged {
        // The stored copy keeps the restoration for redelivery if the acknowledgment cannot be written.
        let message = format!("restoration acknowledgment failed: {err}");
        send_error(live, AgentError::Other(message.clone()));
        // The request committed no event, so it would otherwise settle as `Accepted`.
        live.fail_request(message);
    }
}

/// Whether a turn is in progress, as the calling stage knows it. Background
/// children do not count: they never hold the loop's provider.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TurnActivity {
    Idle,
    Running,
}

impl TurnActivity {
    /// Running while a provider stream, tool, approval, question or file-reference
    /// read belongs to the current turn. A drained call stage left behind by a
    /// finished stream is not activity: the open turn and the scheduler say so.
    fn of(session: &Session, work: &Work, call: &ProviderCall) -> Self {
        if work.is_idle()
            && !work.is_materializing()
            && !session.has_active_assistant_turn()
            && call.stage() != CallStage::Streaming
        {
            Self::Idle
        } else {
            Self::Running
        }
    }
}

/// What the loop does once the calls of a response have all settled.
#[derive(Debug, PartialEq, Eq)]
enum Settled {
    /// A call is still open, or nothing is ready to continue.
    Waiting,
    /// A queued User Turn ended the turn, so the loop may start its call.
    Interrupted,
    /// Every call has a result and the turn can continue.
    Continue,
}

impl Settled {
    /// True when the loop may start its next provider call.
    fn opens_latch(&self) -> bool {
        *self != Self::Waiting
    }
}

/// The one rule for what follows a settled call, read from Session state alone: a queued User
/// Turn interrupts the turn once no call is open, otherwise the turn continues when its
/// continuation is ready. Every settle path (a scheduler result, a decision, an answer, the end
/// of a response) goes through here.
fn settle_turn(draft: &mut SessionDraft) -> Settled {
    let session = draft.session();
    if session.has_open_tool_item() {
        return Settled::Waiting;
    }
    if session.has_ready_user_turn() {
        assistant_turns::interrupt(draft);
        Settled::Interrupted
    } else if session.has_assistant_continuation_ready() {
        Settled::Continue
    } else {
        Settled::Waiting
    }
}

/// A delegated child's assignment that no turn has begun.
fn fresh_child_assignment(session: &Session) -> bool {
    session
        .delegation()
        .is_some_and(|metadata| !metadata.is_settled())
        && session.turns().is_empty()
}

/// Puts the submitting User Turns back to Ready, after a call that never accepted them.
fn revert_submitting_user_turns(draft: &mut SessionDraft) -> Result<(), AgentError> {
    draft
        .apply_decider(|s| s.revert_submitting_user_turns_to_ready(&s.submitting_user_turn_ids()))
        .map_err(AgentError::from)
}

/// Reports a refusal as the Session's error, worded as its Rejection, and records it as the open
/// request's rejection.
fn refuse(live: &mut LiveSession, rejection: Rejection) {
    send_error(live, AgentError::Other(rejection.to_string()));
    live.record_rejection(rejection);
}

/// Records an error in the Session's live state, where the UI (root) or the root (child) reads it.
fn send_error(live: &mut LiveSession, err: AgentError) {
    live.change(|draft| draft.emit(LiveChange::Error(Some(err))));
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
