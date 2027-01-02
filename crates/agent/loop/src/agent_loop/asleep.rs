//! A loop asleep. A loop that has been idle for the TTL drops its Session's history, and no pass
//! of it runs until the history is back: what is here serves only what the Session's state and
//! the answers kept about its turns can, and anything else loads the history first. A sleep ends
//! awake only once `finish_load` has succeeded, or closed, so nothing outside this module runs on
//! an unloaded Session.

use super::acp::Main;
use super::root_subagents::forward_and_wake;
use super::rule_watch::RuleWatch;
use super::{
    CallStage, LoopRole, LoopState, Next, RootClose, config_saves, mcp_servers, prompt_decisions,
    review_outcomes,
};
use crate::command::{Command, ReadError};
use crate::subagents::ChildEvent;
use miso_core::config::ConfigState;
use miso_core::protocol::{Action, AgentError, Reply};
use miso_core::provider::trait_def::Provider;
use miso_core::session_cache::TTL;
use miso_core::session_log::Seq;
use miso_core::types::{LiveChange, TurnId};
use miso_session::{HistoryRead, LiveSession, LogError};
use miso_tools::SchedulerEvent;
use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::Arc;
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;
use uuid::Uuid;

/// Where a Session stands, which moves with every turn change and every write to its log.
pub(super) type Mark = (u64, Seq);

pub(super) fn mark(live: &LiveSession) -> Mark {
    (live.turns_revision(), live.written_seq())
}

/// The idle timer of a loop that is awake. The TTL runs from the last access: anything that keeps
/// the loop busy, writes to the Session, or is asked of it (`is_access`).
#[derive(Default)]
pub(super) enum Rest {
    #[default]
    Busy,
    Since {
        at: Instant,
        mark: Mark,
    },
    /// The history could not be dropped. Not tried again until the next access.
    Refused {
        mark: Mark,
    },
}

impl Rest {
    /// Takes in whether the loop is idle now. With no access since, the timer runs on.
    pub(super) fn note(&mut self, idle: bool, now: Mark) {
        match self {
            _ if !idle => *self = Self::Busy,
            Self::Since { mark, .. } | Self::Refused { mark } if *mark == now => {}
            _ => {
                *self = Self::Since {
                    at: Instant::now(),
                    mark: now,
                };
            }
        }
    }

    pub(super) fn touch(&mut self) {
        *self = Self::Busy;
    }

    /// Resolves once the TTL is over; never while there is nothing to unload. Safe to cancel.
    pub(super) async fn over(&self) {
        match self {
            Self::Since { at, .. } => tokio::time::sleep_until(*at + TTL).await,
            Self::Busy | Self::Refused { .. } => std::future::pending().await,
        }
    }

    /// Drops the history; false when it stays.
    pub(super) async fn unload(&mut self, live: &mut LiveSession) -> bool {
        match live.unload().await {
            Ok(true) => return true,
            Ok(false) => {}
            // The writer's watcher reports the failure to the user.
            Err(error) => tracing::warn!(%error, "the history is kept: the log lacks some of it"),
        }
        *self = Self::Refused { mark: mark(live) };
        false
    }
}

/// Whether `command` is an access to the Session `id`, which restarts its TTL.
pub(super) fn is_access(command: &Command, id: Uuid) -> bool {
    match command {
        Command::Request { .. }
        | Command::BuildFresh { .. }
        | Command::StartPlan { .. }
        | Command::Deliver(_)
        | Command::Shutdown
        | Command::Clear => true,
        // A Subagent's turns are not this Session's.
        Command::Read { session_id, .. } => *session_id == id,
        Command::Reload(_) | Command::PlanReviews(_) | Command::Lines { .. } => false,
    }
}

/// Whether a native loop has nothing of its own under way, so that its history can be dropped.
pub(super) fn is_idle<P>(
    role: &LoopRole,
    live: &LiveSession,
    state: &LoopState<P>,
    commands: &mpsc::UnboundedReceiver<Command>,
) -> bool {
    state.call.stage() == CallStage::Idle
        && state.held_commands.is_empty()
        && commands.is_empty()
        && state.held_reloads.is_empty()
        && state.reviews.is_empty()
        && state.work.is_waiting()
        && !state.work.may_start(live)
        && !live.is_executing()
        && !live.is_in_flight()
        && role
            .root_subagents()
            .is_none_or(|children| !children.is_sending())
        && !live.excerpt().is_root_without_turns()
}

/// The one load of a sleep. A `HistoryLoad` that is dropped leaves the history Loading for good,
/// so it is held here until it ends.
#[derive(Default)]
struct Load {
    running: Option<Pin<Box<dyn Future<Output = HistoryRead> + Send>>>,
    /// A load failed: a close does not try another.
    failed: bool,
}

impl Load {
    fn is_running(&self) -> bool {
        self.running.is_some()
    }

    /// Starts the load, unless it runs.
    fn start(&mut self, live: &mut LiveSession) {
        if self.running.is_none()
            && let Some(load) = live.start_load()
        {
            self.running = Some(Box::pin(load.read()));
        }
    }

    /// What the running load read; never with none running. Safe to cancel.
    async fn read(&mut self) -> HistoryRead {
        let Some(running) = &mut self.running else {
            return std::future::pending().await;
        };
        let read = running.await;
        self.running = None;
        read
    }

    /// Takes in what was read. A failure refuses the waiting requests with the log's error and
    /// leaves the log alone, for the next access to try again.
    fn finish(
        &mut self,
        live: &mut LiveSession,
        read: HistoryRead,
        held: &mut VecDeque<Command>,
    ) -> Loaded {
        let Err(error) = live.finish_load(read) else {
            return Loaded::Yes;
        };
        tracing::warn!(%error, session = %live.id(), "the history could not be read back");
        self.failed = true;
        refuse(held, error)
    }
}

enum Loaded {
    Yes,
    No,
    /// The load failed and the loop was told to end.
    Ending,
}

/// Answers each held command that waits for a reply with `error`. The rest are kept for the next
/// load, but for one that ends the loop.
fn refuse(held: &mut VecDeque<Command>, error: LogError) -> Loaded {
    let message = format!("could not read the history: {error}");
    let unread = ReadError::from(error);
    let mut loaded = Loaded::No;
    for command in std::mem::take(held) {
        match command {
            // The coordinator's Cancel of a Subagent names no turn (`cancel_child`). The root waits
            // for this loop to end.
            Command::Request {
                action: Action::Cancel { turn_id },
                ..
            } if turn_id.is_nil() => loaded = Loaded::Ending,
            // Sent, not indexed, so that a retry under the same id tries again.
            Command::Request { reply, .. }
            | Command::BuildFresh { reply, .. }
            | Command::StartPlan { reply, .. } => reply.send(Reply::Failed {
                message: message.clone(),
            }),
            // Whoever asked may have gone.
            Command::Read { reply, .. } => drop(reply.send(Err(unread.clone()))),
            Command::Shutdown | Command::Clear => loaded = Loaded::Ending,
            command @ (Command::Reload(_)
            | Command::Deliver(_)
            | Command::PlanReviews(_)
            | Command::Lines { .. }) => held.push_back(command),
        }
    }
    loaded
}

/// What a sleeping loop did with a command.
enum Taken {
    Served,
    /// A terminal's follow, which the loop that has plans keeps.
    Seat(std::sync::Weak<()>),
    /// It is held, and needs the history.
    Wake,
    /// The loop ends, and writes nothing.
    Close,
}

async fn take(
    command: Command,
    role: &mut LoopRole,
    live: &mut LiveSession,
    held: &mut VecDeque<Command>,
    loading: bool,
) -> Taken {
    // A waiting command goes first, and may change what these two find. A read changes nothing.
    let first = held
        .iter()
        .all(|command| matches!(command, Command::Read { .. }));
    match command {
        Command::Read { session_id, reply } if session_id != live.id() => {
            if let Some(children) = role.root_subagents_mut() {
                children.read(live, session_id, reply).await;
            }
        }
        Command::Lines { session_id, reply } => {
            if let Some(children) = role.root_subagents_mut() {
                children.lines(live, session_id, reply);
            }
        }
        Command::PlanReviews(seat) => return Taken::Seat(seat),
        Command::Request {
            request_id,
            session_id,
            reply,
            action: Action::Cancel { turn_id },
        } if first && session_id == live.id() && stops_nothing(role, live, turn_id) => {
            if live.begin_request(request_id, reply) {
                live.finish_request();
            }
        }
        Command::Shutdown | Command::Clear if first && !loading && closes_unwritten(role, live) => {
            return Taken::Close;
        }
        command => {
            held.push_back(command);
            return Taken::Wake;
        }
    }
    Taken::Served
}

/// Whether ending a root would write nothing: no turn of it is open, and no Subagent's work.
fn closes_unwritten(role: &LoopRole, live: &LiveSession) -> bool {
    let children = live.feed_handle().children();
    matches!(role, LoopRole::Root(_))
        && !live.has_active_assistant_turn()
        && !live.wakes_for_external_result()
        && !children.any_open()
        && children.all().is_empty()
}

/// Whether a Cancel naming `turn_id` is accepted and ends nothing. Any other is refused, which
/// the log records, or stops work, which it records too.
fn stops_nothing(role: &LoopRole, live: &LiveSession, turn_id: TurnId) -> bool {
    closes_unwritten(role, live) && live.last_turn_id() == Some(turn_id)
}

/// Closes an unattended root, as the awake loop does. One with Subagents' loops loads first, so
/// that the awake loop ends them.
fn close_unattended(
    close: &mut Option<RootClose>,
    live: &mut LiveSession,
    load: &mut Load,
    commands: &mpsc::UnboundedReceiver<Command>,
) -> bool {
    let Some(close) = close else {
        return false;
    };
    let idle = !live.is_executing();
    if live.feed_handle().children().all().is_empty() || load.failed {
        return close.ready(live, idle, commands);
    }
    if close.would_close(live, idle, commands) {
        load.start(live);
    }
    false
}

/// What arrived while asleep that the awake loop still has to take in.
enum Due {
    Child(Box<ChildEvent>),
    Tool(Box<Option<SchedulerEvent>>),
    Rules,
    Toggle,
    Config(Arc<ConfigState>),
}

/// The TTL is over: drops the history of a native loop and sleeps until something needs it. What
/// needed it is then taken in or, for commands, held for the loop to handle first, in order.
#[expect(
    clippy::too_many_arguments,
    reason = "the loop's own handles are passed straight through"
)]
pub(super) async fn sleep<P: Provider + Send + Sync + 'static>(
    rest: &mut Rest,
    role: &mut LoopRole,
    live: &mut LiveSession,
    state: &mut LoopState<P>,
    commands: &mut mpsc::UnboundedReceiver<Command>,
    write_failures: &mut watch::Receiver<Option<(u64, Uuid, String)>>,
    rule_watch: &mut RuleWatch,
    toggle_watch: &mut review_outcomes::ToggleWatch,
    reviewed: &mut Option<review_outcomes::Reviewed>,
) -> Result<Next, AgentError> {
    if !rest.unload(live).await {
        return Ok(Next::Continue);
    }
    let env = state.env.clone();
    let mut load = Load::default();
    let mut due = Vec::new();
    let mut open = true;
    loop {
        // As the awake loop does between turns.
        if !live.has_active_assistant_turn()
            && state.work.is_idle()
            && let Some(mcp) = state.mcp.settle()
        {
            mcp_servers::publish(live, mcp);
            if let Some(children) = role.root_subagents_mut() {
                children.invalidate_launch();
            }
        }
        if !load.is_running()
            && state.held_commands.is_empty()
            && close_unattended(&mut state.close, live, &mut load, commands)
        {
            return Ok(Next::Asleep);
        }
        let seats = RootClose::seats_changed(&mut state.close);
        tokio::select! {
            biased;
            changed = write_failures.changed() => {
                if changed.is_ok() {
                    let failure = write_failures.borrow_and_update().clone();
                    if let Some((generation, _, message)) = failure {
                        live.report_background_write_failure(generation, &message);
                    }
                }
            }
            command = commands.recv(), if open => {
                // A closed channel ends the loop as a Shutdown does.
                open = command.is_some();
                let command = command.unwrap_or(Command::Shutdown);
                match take(command, role, live, &mut state.held_commands, load.is_running()).await {
                    Taken::Served => {}
                    Taken::Seat(seat) => state.choice.attach_terminal(seat),
                    Taken::Wake => load.start(live),
                    Taken::Close => return Ok(Next::Asleep),
                }
            }
            read = load.read() => match load.finish(live, read, &mut state.held_commands) {
                Loaded::Yes => break,
                Loaded::No => {}
                Loaded::Ending => return Ok(Next::Asleep),
            },
            event = role.next_child_event() => {
                if event.writes_to_delegator() {
                    due.push(Due::Child(Box::new(event)));
                    load.start(live);
                } else {
                    forward_and_wake(role, event, live, env.rules.as_ref());
                }
            }
            // A prompt is open, and a rule may now answer it.
            changed = rule_watch.changed(),
                if !state.work.is_idle() && rule_watch.is_active() => {
                if changed {
                    due.push(Due::Rules);
                    load.start(live);
                }
            }
            changed = toggle_watch.changed(), if toggle_watch.is_active() => {
                if changed {
                    due.push(Due::Toggle);
                    load.start(live);
                }
            }
            event = state.work.next_event(), if !state.work.is_idle() => {
                due.push(Due::Tool(Box::new(event)));
                load.start(live);
            }
            saved = state.saves.next(), if state.saves.listening() => {
                if let Some(config) = saved {
                    config_saves::publish(live, &mut state.mcp, config.clone()).await;
                    // Turning Auto Approval off escalates the calls under review.
                    if config.saved.decision_model.is_none() && live.excerpt().auto_approval() {
                        due.push(Due::Config(config));
                        load.start(live);
                    }
                }
            }
            () = state.mcp.connect_ended() => {}
            () = seats => {}
        }
    }

    rest.touch();
    for due in due {
        match due {
            Due::Child(event) => forward_and_wake(role, *event, live, env.rules.as_ref()),
            Due::Tool(event) => {
                state.work.reduce(live, *event).await?;
                state.work.after_scheduler_event(live);
            }
            Due::Rules => {
                *reviewed = None;
                if let Some(applied) = prompt_decisions::recheck(live, &env.rules) {
                    applied.settle(live, &mut state.work);
                }
            }
            Due::Toggle => review_outcomes::on_toggle_changed(
                live,
                state.auto_approval.as_ref(),
                &mut state.reviews,
                reviewed,
                env.rules.as_ref(),
            ),
            Due::Config(config) => {
                review_outcomes::on_config_saved(live, &config, state.auto_approval_toggle.as_ref())
            }
        }
    }
    Ok(Next::Continue)
}

/// `sleep` for an ACP Main, whose external process and conversation are left as they are. True
/// once the loop is to end.
pub(super) async fn sleep_acp(
    live: &mut LiveSession,
    main: &mut Main,
    commands: &mut mpsc::UnboundedReceiver<Command>,
    held: &mut VecDeque<Command>,
    close: &mut Option<RootClose>,
    config: &mut config_saves::SaveQueue,
) -> bool {
    let mut load = Load::default();
    let mut due = Vec::new();
    let mut open = true;
    loop {
        if !load.is_running()
            && held.is_empty()
            && close_unattended(close, live, &mut load, commands)
        {
            return true;
        }
        let seats = RootClose::seats_changed(close);
        tokio::select! {
            biased;
            command = commands.recv(), if open => {
                open = command.is_some();
                let command = command.unwrap_or(Command::Shutdown);
                match take(command, &mut main.role, live, held, load.is_running()).await {
                    // An ACP agent plans on its own.
                    Taken::Served | Taken::Seat(_) => {}
                    Taken::Wake => load.start(live),
                    Taken::Close => return true,
                }
            }
            read = load.read() => match load.finish(live, read, held) {
                Loaded::Yes => break,
                Loaded::No => {}
                Loaded::Ending => return true,
            },
            incoming = main.receive() => {
                if incoming.writes() {
                    due.push(incoming);
                    load.start(live);
                } else {
                    main.apply(live, incoming, false);
                }
            }
            Some(state) = config.next() => {
                live.change(|draft| draft.emit(LiveChange::Config(state)));
            }
            () = seats => {}
        }
    }
    for incoming in due {
        main.apply(live, incoming, false);
    }
    false
}
