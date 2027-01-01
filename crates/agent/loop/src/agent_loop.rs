use crate::command::Command;
use miso_core::definitions::AgentCatalog;
use miso_core::projection::prompt_projection_with_limits;
use miso_core::protocol::{Action, AgentError, Outcome};
pub(crate) mod acp;
mod active_choice;
mod assistant_turns;
mod child_progress;
mod child_run;
mod command;
mod config_saves;
mod context_breakdown;
mod delegated_messages;
mod history;
mod mcp_servers;
mod plan;
mod prompt_decisions;
mod provider_call;
mod reload;
mod resume;
mod review_outcomes;
mod root_close;
mod root_subagents;
mod rule_changes;
mod rule_watch;
mod submission;
mod tool_call_assembly;
mod user_shell;
mod work;
use crate::config_owner::ConfigFollow;
use crate::subagents::{
    ChildEnd, ChildEvent, ChildHandoff, CoordinatorConfig, SubagentCoordinator,
};
use crate::tools::subagent::delegation_tools;
use active_choice::{ActiveChoice, Change, SwitchWait};
#[cfg(any(test, feature = "test-support"))]
pub(crate) use child_run::child_task;
use child_run::{ChildRun, child_action_allowed};
pub(crate) use child_run::{
    accept_message, child_task_with_handoff, external_child, queue_message,
};
use command::dispatch_command;
use config_saves::SaveQueue;
pub use mcp_servers::McpServers;
pub(crate) use mcp_servers::RootServers;
use miso_core::config::{McpConfig, ToolLimits};
use miso_core::instructions::InstructionSet;
use miso_core::model_catalog::ModelCatalog;
use miso_core::project::ClientEnv;
use miso_core::prompt::PromptModeRegistry;
use miso_core::provider::trait_def::Provider;
use miso_core::provider::types::{CallPurpose, CallScope};
use miso_core::providers::SharedProviders;
use miso_core::shell_permissions::{LoopRules, SessionRuleWriter, ShellPermissions};
use miso_core::types::event::Rejection;
use miso_core::types::{CallSettings, LiveChange, Session, SessionKind};
use miso_session::LiveSession;
use miso_tools::Reviews;
use miso_tools::{Scheduler, ToolRegistry};
use prompt_decisions::{answer, decide, recheck, refuse_reply};
use provider_call::{CallEvent, CallStage, ProviderCall, publish_pause};
pub(crate) use review_outcomes::{AutoApproval, ChildAutoApproval, initial_auto_approval};
pub use root_close::RootClose;
#[cfg(test)]
use root_subagents::forward_child_event;
use root_subagents::{
    ChildSignal, RootSubagents, Routed, answer_drained_command, drain_children, forward_and_wake,
    route_command,
};
use rule_changes::{SessionRuleChange, activate_session_rules, apply_session_rule_change};
use rule_watch::RuleWatch;
use std::collections::VecDeque;
use std::sync::Arc;
use submission::{handle_submission, prepare_activated_session};
use tokio::sync::{mpsc, watch};
use work::{StopPoint, TurnActivity, Work};

/// Everything one agent loop needs to run. Tests build it with `LoopConfig::new` and override
/// fields; production builds the root's through `wire_root` and a child's
/// through `child_task`.
pub struct LoopConfig<P, D = P> {
    pub commands: mpsc::UnboundedReceiver<Command>,
    pub provider: D,
    pub settings: CallSettings,
    pub live: LiveSession,
    pub prompt_modes: PromptModeRegistry,
    pub mode_id: String,
    pub instructions: InstructionSet,
    pub registry: Arc<ToolRegistry>,
    pub limits: ToolLimits,
    pub skills: Arc<miso_core::skills::SkillCatalog>,
    pub wiring: LoopWiring<P>,
}

/// What distinguishes a root loop or a child loop from a bare one: its place in the delegation
/// tree and its shell rules. Opaque outside the loop except `config`, `models`, `env`, `mcp` and
/// (with the daemon) `close`, which the Host sets; `Default` is a loop with no children, no config,
/// no MCP servers and no close.
pub struct LoopWiring<P> {
    admission: Option<miso_tools::SharedAdmission>,
    catalog: Option<Arc<AgentCatalog>>,
    subagents: Option<RootSubagents>,
    /// Read access for every loop, write access for the root only.
    rules: LoopRules,
    provider_switch: Option<SharedProviders<P>>,
    /// A child loop's handoff to its coordinator: the servicing flag it clears and the reply
    /// index it shares. None for a root loop or a bare loop.
    handoff: Option<ChildHandoff>,
    /// Prices and context windows for recorded usage; empty by default, and shared with children.
    pub(crate) models: ModelCatalog,
    /// The config owner a root saves through and follows. None for a child or a bare loop.
    pub(crate) config: Option<ConfigFollow>,
    /// Automated approval handle (toggle, live decision model, provider resolver). None disables
    /// automated reviews.
    pub(crate) auto_approval: Option<AutoApproval<P>>,
    /// Root's writer for the live auto-approval toggle.
    pub(crate) auto_approval_toggle: Option<watch::Sender<bool>>,
    /// How a daemon root closes itself. None for every other loop.
    pub(crate) close: Option<RootClose>,
    /// The Session's Client Environment, which every Provider Call carries.
    pub env: ClientEnv,
    /// The MCP servers a root connects before it serves commands, and what it needs to follow a
    /// published config with them; none for every other loop.
    pub mcp: RootServers,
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
            models: ModelCatalog::empty(),
            config: None,
            auto_approval: None,
            auto_approval_toggle: None,
            close: None,
            env: ClientEnv::default(),
            mcp: McpConfig::default().into(),
        }
    }
}

impl<P, D> LoopConfig<P, D> {
    /// The built-in code mode, default settings, instructions, limits and skills, and no
    /// children. A root binds its chosen driver after wiring the Coordinator.
    pub fn new(
        commands: mpsc::UnboundedReceiver<Command>,
        provider: D,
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

impl<P> LoopConfig<P, ()> {
    /// Bind the driver after installing the shared Main runtime.
    pub(crate) fn bind<D>(self, provider: D) -> LoopConfig<P, D> {
        LoopConfig {
            commands: self.commands,
            provider,
            settings: self.settings,
            live: self.live,
            prompt_modes: self.prompt_modes,
            mode_id: self.mode_id,
            instructions: self.instructions,
            registry: self.registry,
            limits: self.limits,
            skills: self.skills,
            wiring: self.wiring,
        }
    }
}

/// A native Main over the same wiring as an ACP Main.
#[cfg(any(test, feature = "test-support"))]
pub async fn agent_task_with_subagents<P: Provider + Send + Sync + 'static>(
    config: LoopConfig<P>,
    providers: SharedProviders<P>,
    catalog: Arc<AgentCatalog>,
    max_children: usize,
    shell_permissions: ShellPermissions,
    rule_writer: SessionRuleWriter,
) -> Result<(), AgentError> {
    run_agent_loop(wire_root(
        config,
        providers,
        catalog,
        max_children,
        shell_permissions,
        rule_writer,
    )?)
    .await
    .map(|_| ())
}

/// Both Main drivers own the same Coordinator and Execution Gate.
pub(crate) fn wire_root<P: Provider + Send + Sync + 'static, D>(
    config: LoopConfig<P, D>,
    providers: SharedProviders<P>,
    catalog: Arc<AgentCatalog>,
    max_children: usize,
    shell_permissions: ShellPermissions,
    rule_writer: SessionRuleWriter,
) -> Result<LoopConfig<P, D>, AgentError> {
    let admission = miso_tools::SharedAdmission::new(config.limits.concurrent_tools);
    let child_shell_rules = shell_permissions.clone();
    let store = config.live.store().clone();
    let child_feeds = config.live.feed_handle().children();
    let child_admission = admission.clone();
    let child_providers = Arc::clone(&providers);
    let child_models = config.wiring.models.clone();
    let child_env = config.wiring.env.clone();
    // Without a config there is no Decision Model, so the root has no Auto Approval to toggle.
    let (auto_approval, auto_approval_toggle) = match config.wiring.config.as_ref() {
        Some(follow) => {
            let (auto, toggle) =
                AutoApproval::from_providers(Arc::clone(&providers), &follow.owner());
            (Some(auto), Some(toggle))
        }
        None => (None, None),
    };
    let child_auto_approval = auto_approval.as_ref().map(AutoApproval::for_children);
    let coordinator = SubagentCoordinator::new(
        CoordinatorConfig {
            delegating_session_id: config.live.session().id(),
            env: child_env,
            store,
            catalog: catalog.clone(),
            limits: config.limits.clone(),
            admission: child_admission,
            max_concurrent: max_children,
            shell_rules: child_shell_rules,
            models: child_models,
            auto_approval: child_auto_approval,
        },
        child_providers,
        child_feeds,
    );
    let subagents = RootSubagents::new(coordinator);
    let mut registry = (*config.registry).clone();
    registry
        .register_all(delegation_tools(&catalog, subagents.binding()))
        .map_err(|error| AgentError::Config(error.to_string()))?;
    Ok(LoopConfig {
        registry: Arc::new(registry),
        wiring: LoopWiring {
            admission: Some(admission),
            catalog: Some(catalog),
            subagents: Some(subagents),
            rules: LoopRules::Root {
                reader: shell_permissions,
                writer: rule_writer,
            },
            provider_switch: Some(providers),
            handoff: None,
            auto_approval,
            auto_approval_toggle,
            ..config.wiring
        },
        // The root builds its own wiring above, keeping the caller's config and close.
        ..config
    })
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
    /// correct across tests that call `replace_events`. With no children, or once the
    /// child-event channel closes, the future never resolves, so the arm is naturally excluded
    /// from a `select!` without an `if` guard.
    async fn next_child_event(&mut self) -> ChildEvent {
        match self {
            LoopRole::Root(Some(children)) => children.recv_event().await,
            LoopRole::Root(None) | LoopRole::Child(_) => std::future::pending().await,
        }
    }
}

/// Read-only per-run configuration threaded through the command helpers:
/// everything they consult but never mutate. Cloned cheaply once per loop turn; `/reload` swaps
/// the loop's copy for future turns and tool calls.
#[derive(Clone)]
struct LoopEnv {
    catalog: Option<Arc<AgentCatalog>>,
    instruction_set: Arc<InstructionSet>,
    tool_limits: ToolLimits,
    /// Skill Catalog that resolves Composer submissions (empty for child loops).
    skills: Arc<miso_core::skills::SkillCatalog>,
    rules: Arc<LoopRules>,
}

/// Everything a loop mutates while driving provider calls and tools: the
/// tool/materialization machinery, the call phase, the Active Choice and the config saves running
/// off the loop.
struct LoopState<P> {
    work: Work,
    saves: SaveQueue,
    call: ProviderCall,
    choice: ActiveChoice<P>,
    auto_approval: Option<AutoApproval<P>>,
    auto_approval_toggle: Option<watch::Sender<bool>>,
    reviews: Reviews,
    close: Option<RootClose>,
    /// The root's MCP servers, and the Tool Registry every loop reads.
    mcp: McpServers,
    /// Where this loop's Provider Calls run (always Conversation); each call renews the Session id.
    scope: CallScope,
    /// The catalogs, limits and rules the next turn or tool call reads.
    env: LoopEnv,
    /// Bumped when `/reload` swaps `env`, so the loop refreshes its rule watch.
    reload_epoch: u64,
    /// `/reload`s that arrived while a provider switch resolved, in arrival order. The loop
    /// applies them through the normal reload path once the switch has ended.
    held_reloads: VecDeque<Box<crate::reload::RootReload>>,
    /// Commands that arrived while the MCP servers connected, handled before any other.
    held_commands: VecDeque<Command>,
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
                models,
                config: config_follow,
                auto_approval,
                auto_approval_toggle,
                close,
                env: client_env,
                mcp: root_servers,
            },
    } = config;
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
        SessionKind::Delegated(_) => LoopRole::Child(ChildRun::new(handoff.as_ref())),
    };
    // Before anything reads a Mode: cut-off calls are admitted with its tools and prompt.
    let mode_id = match role {
        LoopRole::Root(_) => resume::opening_mode(&mut live, &prompt_modes, initial_mode_id),
        LoopRole::Child(_) => initial_mode_id,
    };
    let choice = ActiveChoice::new(
        provider,
        initial_settings,
        prompt_modes,
        &mode_id,
        provider_switch,
    )?;
    let scheduler = shared_admission.map_or_else(
        || Scheduler::with_limits(tool_limits.concurrent_tools, &tool_limits),
        |admission| Scheduler::with_shared_admission_and_limits(admission, &tool_limits),
    );
    let workspace_root = live.store().origin().workspace_root().to_path_buf();
    // The config the root was started with: one saved while the servers connect is followed after.
    let disabled = live
        .session()
        .live()
        .config()
        .map(|config| config.saved.disabled_servers.clone())
        .unwrap_or_default();
    // Commands sent meanwhile wait, but a read of this Session is answered.
    let mut held = VecDeque::new();
    let (feed, id) = (live.feed_handle(), live.session().id());
    let startup = McpServers::start(
        registry,
        rules
            .reader()
            .cloned()
            .unwrap_or_else(ShellPermissions::prompt_always),
        root_servers,
        disabled,
        &workspace_root,
        &client_env,
        |state| mcp_servers::publish(&mut live, state),
    );
    let mcp = history::serve_reads_during(startup, &mut command_rx, &feed, id, &mut held).await;
    live.change_at_startup(|draft| {
        draft.replace_settings(choice.settings().clone());
        draft.emit(LiveChange::Mode(choice.mode().id().to_string()));
    });
    activate_session_rules(&rules, live.session());
    if let Some(toggle) = &auto_approval_toggle {
        toggle.send_replace(live.session().auto_approval());
    }
    let env = LoopEnv {
        catalog: agent_catalog,
        instruction_set: Arc::new(instruction_set),
        tool_limits,
        skills,
        rules: Arc::new(rules.clone()),
    };
    let mut state = LoopState {
        work: Work::new(scheduler, live.session()),
        saves: SaveQueue::new(config_follow),
        call: ProviderCall::new(models),
        choice,
        auto_approval,
        auto_approval_toggle,
        reviews: Reviews::new(workspace_root.clone(), client_env.clone()),
        close,
        mcp,
        scope: CallScope {
            session_id: live.session().id(),
            workspace_root,
            env: client_env,
            purpose: CallPurpose::Conversation,
        },
        env,
        reload_epoch: 0,
        held_reloads: VecDeque::new(),
        held_commands: held,
    };

    // A child writes each reply it settles into the index its coordinator already holds, so a
    // retry through the root is answered for the child's whole life, before and after exit.
    if let Some(handoff) = &handoff {
        live.share_replies(handoff.replies.clone());
    }

    let result = drive_loop(&mut role, &mut live, &mut state, &mut command_rx).await;
    // Every exit (command channel closed, Shutdown, a root closing, an error) returns here. The
    // provider is told the Session ended only once nothing of its calls is left: a stream, a
    // startup, reviews.
    state.call.stop();
    publish_pause(&mut live, None);
    state.reviews.stop().await;
    state.choice.end_session(live.session().id());
    // Settle the request the loop was serving when it stopped, so its id is answered rather than
    // left hanging (a Cancel during teardown included).
    live.finish_request();
    // The loop no longer polls its command channel: a command sent from here on must be refused
    // rather than queued for a task that will never read it. A same-id retry is still answered
    // from the index of the Session that settled it; anything else is `NotWaiting`.
    if let Some(handoff) = &handoff {
        handoff
            .servicing
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }
    command_rx.close();
    for command in std::mem::take(&mut state.held_commands) {
        answer_drained_command(command, &live, role.root_subagents_mut(), handoff.as_ref()).await;
    }
    // Drain with the blocking `recv`, not `try_recv`: after `close()`, a concurrent `send` may
    // have reserved a permit but not pushed its value yet, and `try_recv` would report the queue
    // empty and drop a request the sender was told was queued. `recv` returns every value already
    // committed to the channel before it reports the end.
    while let Some(command) = command_rx.recv().await {
        answer_drained_command(command, &live, role.root_subagents_mut(), handoff.as_ref()).await;
    }

    // Both cleanup steps must run even if one fails, and neither may replace `result`:
    // the loop's own outcome is what the caller (and delegated-settlement below) needs.
    let drain_result = drain_children(
        role.root_subagents_mut(),
        &mut live,
        &rules,
        ChildEnd::Close,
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

    let finished = match &role {
        LoopRole::Child(child_run) => child_run.finish(&mut live, &mut state.work, &result).await,
        LoopRole::Root(_) => result.and(cleanup),
    };
    let session = finished.map(|()| live.session().clone());
    let saved = live.close().await;
    // A root's registry hears how the Session closed before the task ends, so it can report a
    // failed final save when asked to stop.
    if let Some(close) = state.close.as_mut() {
        close.report_saved(saved.is_ok());
    }
    session
}

/// The loop itself: serves commands, the provider call, children, rules, the scheduler and config
/// saves until the command channel closes, a Shutdown arrives, a root closes unattended or a child
/// has nothing left to do.
async fn drive_loop<P: Provider + Send + Sync + 'static>(
    role: &mut LoopRole,
    live: &mut LiveSession,
    state: &mut LoopState<P>,
    command_rx: &mut mpsc::UnboundedReceiver<Command>,
) -> Result<(), AgentError> {
    prepare_activated_session(
        role,
        &state.env,
        state.mcp.registry(),
        live,
        &mut state.work,
    )
    .await?;
    resume::continue_cut_off_turn(role, live, state);
    resume::continue_subagents(role, live, |id| {
        state.choice.mode_named(id).map(|mode| {
            root_subagents::launch_context(
                state.choice.settings(),
                mode,
                &state.env,
                state.mcp.registry(),
            )
        })
    });

    let mut last_review_session: Option<Session> = None;
    let mut rule_watch = RuleWatch::new(state.env.rules.reader());
    let mut watched_epoch = state.reload_epoch;
    let mut toggle_watch = review_outcomes::ToggleWatch::new(
        state.auto_approval.as_ref(),
        state.auto_approval_toggle.is_some(),
    );
    // The writer's background failure, once. A batch is acknowledged on enqueue, so a failure
    // after that has no commit to observe it: the watcher wakes the loop to report it.
    let mut write_failures = live.failure_watcher();
    loop {
        if state.reload_epoch != watched_epoch {
            watched_epoch = state.reload_epoch;
            rule_watch = RuleWatch::new(state.env.rules.reader());
        }
        let env = state.env.clone();
        live.finish_request();
        if let LoopRole::Child(run) = &mut *role {
            run.progress.streaming(
                state.call.stage() == CallStage::Streaming
                    && live.session().live().provider_pause().is_none(),
            );
        }
        // However a call ended (a Cancel, Send Now), no call is left to wait.
        if state.call.stage() == CallStage::Idle {
            publish_pause(live, None);
        }
        // While the provider opens its stream the loop only serves events: the signals, the
        // launch refresh and the start latch below were decided before it began.
        if !matches!(state.call.stage(), CallStage::Starting { .. }) {
            match role.root_subagents().map(RootSubagents::signal) {
                Some(ChildSignal::Cancel) => {
                    let children = role.root_subagents_mut();
                    drain_children(children, live, env.rules.as_ref(), ChildEnd::Stop).await?;
                }
                Some(ChildSignal::Wake) => state.work.wake(),
                Some(ChildSignal::Idle) | None => {}
            }
            // Above `may_start`, because it decides waiting calls: until the next call starts, nothing
            // below moves the turn or the start latch.
            review_outcomes::sync_top(
                live,
                &env,
                &mut state.work,
                &state.call,
                state.auto_approval.as_ref(),
                &mut state.reviews,
                &mut last_review_session,
            );
            let may_start = state.call.stage() == CallStage::Idle
                && state.work.may_start(live.session())
                && !live.session().is_in_flight();
            // A call that begins a turn; any other one continues the open turn.
            let fresh_call = may_start && !live.session().has_active_assistant_turn();
            // Before the launch refresh and the next call, so both read the new tools. A fresh call
            // can be due while the scheduler still holds a denied call or another prompt's file
            // reads. Neither uses a server, so its servers change first all the same.
            if (fresh_call
                || TurnActivity::of(live.session(), &state.work, &state.call) == TurnActivity::Idle)
                && let Some(mcp) = state.mcp.settle()
            {
                mcp_servers::publish(live, mcp);
                if let Some(children) = role.root_subagents_mut() {
                    children.invalidate_launch();
                }
            }
            if let Some(children) = role.root_subagents_mut() {
                children.refresh_if_stale(
                    (state.choice.settings(), state.choice.mode()),
                    &state.call,
                    &env,
                    state.mcp.registry(),
                );
            }
            if let LoopRole::Child(run) = &*role
                && state.call.stage() != CallStage::Streaming
                && state.work.is_idle()
                && !live.session().has_active_assistant_turn()
                && (run.failed() || !state.work.start_latched())
            {
                break;
            }
            // A fresh call waits for the user's last change, so it is not offered the tools of a
            // server that was just turned off. The `saves` arm below wakes the loop.
            let held = fresh_call && state.saves.unsettled();
            if may_start && !held {
                request_stream(role, &env, live, state);
            }
            if let Some(close) = &mut state.close
                && state.held_commands.is_empty()
                && !held
                && close.ready(
                    live,
                    state.call.stage() == CallStage::Idle && !live.session().is_executing(),
                    command_rx,
                )
            {
                // Not a stop: nothing is executing, so all that can be open is a turn parked on
                // the user. It stays open, to be asked again when the Session is next opened.
                break;
            }
        }

        let stage = state.call.stage();
        let seats = RootClose::seats_changed(&mut state.close);
        let next = tokio::select! {
            biased;
            changed = write_failures.changed() => {
                if changed.is_ok() {
                    let failure = write_failures.borrow_and_update().clone();
                    if let Some((generation, _, message)) = failure {
                        live.report_background_write_failure(generation, &message);
                    }
                }
                Next::Continue
            }
            cmd = history::next_command(&mut state.held_commands, command_rx) => match cmd {
                Some(Command::PlanReviews(seat)) => {
                    state.choice.attach_terminal(seat);
                    Next::Continue
                }
                Some(Command::Reload(root_reload)) => {
                    reload::apply(role, live, state, *root_reload, stage, command_rx).await?
                }
                other => {
                    let next = dispatch_command(role, &env, live, other, state, stage, command_rx).await?;
                    if stage == CallStage::Idle {
                        state.work.after_idle_command();
                    }
                    next
                }
            },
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
                        let outcome = state.call.apply_with_plan(live, maybe_event, |live, calls, done| {
                            plan::drain(live, &mut state.choice, calls, &state.scope.env)?;
                            if done {
                                plan::messages_go_first(live, &mut state.work)?;
                            }
                            Ok(())
                        })?;
                        if let LoopRole::Child(child_run) = &mut *role {
                            child_run.observe(&outcome);
                        }
                        state.work.apply_call_outcome(live, outcome).await?;
                    }
                }
                Next::Continue
            }
            child_event = role.next_child_event() => {
                forward_and_wake(role, child_event, live, env.rules.as_ref());
                Next::Continue
            }
            rules_changed = rule_watch.changed(),
                if stage == CallStage::Idle && !state.work.is_idle() && rule_watch.is_active() => {
                if rules_changed
                    && let Some(applied) = recheck(live, &env.rules)
                {
                    applied.settle(live, &mut state.work);
                }
                Next::Continue
            }
            toggle_changed = toggle_watch.changed(),
                if stage == CallStage::Idle && toggle_watch.is_active() => {
                if toggle_changed {
                    review_outcomes::on_toggle_changed(
                        live,
                        state.auto_approval.as_ref(),
                        &mut state.reviews,
                        &mut last_review_session,
                        env.rules.as_ref(),
                    );
                }
                Next::Continue
            }
            scheduler_event = state.work.next_event(), if !state.work.is_idle() => {
                state.work.reduce(live, scheduler_event).await?;
                state.work.after_scheduler_event(live);
                Next::Continue
            }
            (item_id, ticket, ruling) = state.reviews.next(),
                if stage == CallStage::Idle && !state.reviews.is_empty() => {
                if let Some(applied) = review_outcomes::apply(
                    live,
                    env.rules.as_ref(),
                    state.auto_approval.as_ref(),
                    &state.reviews,
                    item_id,
                    ticket,
                    ruling,
                ) {
                    applied.settle(live, &mut state.work);
                }
                Next::Continue
            }
            saved = state.saves.next(), if state.saves.listening() => {
                if let Some(config) = saved {
                    config_saves::publish(live, &mut state.mcp, config.clone()).await;
                    review_outcomes::on_config_saved(
                        live,
                        &config,
                        state.auto_approval_toggle.as_ref(),
                    );
                }
                Next::Continue
            }
            // The top of the loop takes it in once no turn is running.
            () = state.mcp.connect_ended() => Next::Continue,
            () = seats => Next::Continue,
        };
        let mut next = next;
        loop {
            match next {
                Next::Continue => {}
                Next::Shutdown => {
                    state.call.stop();
                    state.work.stop(live, StopPoint::Shutdown).await?;
                    return Ok(());
                }
                Next::Leave => return Ok(()),
            }
            // A `/reload` that arrived while a provider switch resolved was held rather than
            // dropped; run each one through the normal reload path, in arrival order.
            let Some(root_reload) = state.held_reloads.pop_front() else {
                break;
            };
            let stage = state.call.stage();
            next = reload::apply(role, live, state, *root_reload, stage, command_rx).await?;
        }
    }

    Ok(())
}

/// Asks the provider for the next stream: selects the turns and child results the call will
/// carry, projects the prompt and puts the call in its `Starting` phase.
fn request_stream<P: Provider + Send + Sync + 'static>(
    role: &mut LoopRole,
    env: &LoopEnv,
    live: &mut LiveSession,
    state: &mut LoopState<P>,
) {
    let continuation_start = live.session().has_assistant_continuation_ready();
    // Ahead of the send, so that a call cut off is continued in the Mode it was made in.
    record_mode(live, state.choice.mode().id());

    if !continuation_start && !live.session().has_submitting_user_turn() {
        live.change(|draft| draft.apply_certain_decider(Session::select_ready_user_turns));
    }
    // A continuation reopens the turn awaiting a tool response and streams the model's
    // reaction into it. A result still Pending here arrived after that turn's calls
    // settled, so it waits for the next boundary: the reaction's own calls end the turn
    // for it (`settle_turn`), else a fresh call takes it once the turn finalizes. The
    // Wake signal stays set for that.
    if !continuation_start {
        live.change(|draft| draft.apply_certain_decider(|s| s.select_child_results()));
        if let Some(children) = role.root_subagents_mut() {
            children.clear_wake();
        }
    }
    let mut startup_prompt = prompt_projection_with_limits(
        state.choice.mode(),
        &env.instruction_set,
        live.session(),
        state
            .mcp
            .registry()
            .eligible_definitions(state.choice.mode().id())
            .cloned()
            .collect(),
        &env.tool_limits,
    );
    let tool_names = startup_prompt.tool_names();
    if let LoopRole::Child(run) = role {
        if continuation_start {
            let can_edit = tool_names
                .iter()
                .any(|name| matches!(name.as_str(), "edit" | "write"));
            if let Some(nudge) =
                run.progress
                    .continuation(live.session(), &state.scope.workspace_root, can_edit)
            {
                tracing::info!(session_id = %live.session().id(), ?nudge, "subagent progress nudge");
                startup_prompt = startup_prompt.with_progress_nudge(nudge);
            }
        } else {
            // A fresh user turn steers the child onto a new task.
            run.progress = Default::default();
        }
    }
    let estimate = context_breakdown::ContextEstimate::measure(
        &startup_prompt,
        &env.instruction_set,
        state.mcp.registry(),
        state.choice.mode().id(),
    );
    let scope = CallScope {
        session_id: live.session().id(),
        ..state.scope.clone()
    };
    let settings = state.choice.settings().clone();
    let model = settings.model.clone();
    // The tool-call limit is per turn: read off the Session, it also counts the calls made
    // before a restart.
    let continuing = continuation_start.then(|| resume::turn_calls(live.session()).count());
    let provider = state.choice.provider();
    // The startup owns its provider handle so the call can hold it; the choice swaps in a new
    // handle only while no call is open.
    let startup =
        Box::pin(async move { provider.stream(&scope, &startup_prompt, &settings).await });
    state.call.start(
        startup,
        provider_call::CallContext { model, estimate },
        Arc::clone(state.mcp.registry()),
        tool_names,
        env.tool_limits.clone(),
        continuing,
    );
    state.work.call_requested();
}

/// Logs the Mode the work runs in, when the log does not already hold it.
fn record_mode(live: &mut LiveSession, mode: &str) {
    live.change(|draft| draft.apply_certain_decider(|s| s.record_mode(mode)));
}

/// Records the restorations a Cancel queued (those past the first `before`) as its reply's outcome.
fn record_restored(live: &mut LiveSession, before: usize) {
    let turn_ids: Vec<miso_core::types::TurnId> = live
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
    Shutdown,
    /// A Subagent's loop ends with its turn and Assignment left as they are.
    Leave,
}

/// Reports a refusal as the Session's error, worded as its Rejection, and records it as the open
/// request's rejection.
fn refuse(live: &mut LiveSession, rejection: Rejection) {
    send_error(live, AgentError::Other(rejection.to_string()));
    live.record_rejection(rejection);
}

/// Records an error in the Session's live state, where a Client reads it.
fn send_error(live: &mut LiveSession, err: AgentError) {
    live.change(|draft| draft.emit(LiveChange::Error(Some(err))));
}

#[cfg(any(test, feature = "test-support"))]
#[cfg_attr(not(test), allow(dead_code))]
mod harness;
#[cfg(any(test, feature = "test-support"))]
pub use harness::turns::{inert_child, model, run_turn, switch_to};
#[cfg(any(test, feature = "test-support"))]
pub use harness::{HoldTool, LoopHarness, follower::Follower};

#[cfg(any(test, feature = "test-support"))]
#[cfg_attr(not(test), allow(dead_code))]
mod feed_driver;
#[cfg(any(test, feature = "test-support"))]
pub use feed_driver::{LoopFeed, Scenario};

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
mod reopen_sending_tests;

#[cfg(test)]
mod submission_tests;

#[cfg(test)]
mod usage_tests;

#[cfg(test)]
mod chat_reasoning_tests;
