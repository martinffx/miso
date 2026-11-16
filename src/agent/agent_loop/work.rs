//! Work: the tools and file-reference reads a loop has in flight, and the latch that says whether
//! its next provider call may start.
//!
//! Callers feed it scheduler events and provider-call outcomes and stop it at a named
//! `StopPoint`; the scheduler, the materialization coordinator and the latch are private. The
//! latch moves only through five transitions: closed (`close`), opened on a child Wake (`wake`),
//! read back from the queued User Turns after an interrupt (`after_interrupt`) or at a start
//! (`resync`), and opened, never closed, by a settled call (`open_if`). A provider call names the
//! transition it wants as a `CallEnd`; it never writes the latch.

use super::provider_call::{CallEnd, CallOutcome, ProviderCall};
use super::{LoopEnv, send_error};
use crate::agent::live_session::LiveSession;
use crate::agent::materialization::{MaterializationCoordinator, MaterializationOutcome};
use crate::agent::protocol::AgentError;
use crate::agent::types::{ItemId, Session, ToolItemStatus, TurnId, UserTurnStatus};
use crate::tool::{Scheduler, SchedulerEvent, ToolInvocation};

/// The loop phase a stop happens in.
pub(super) enum StopPhase {
    /// The startup call is pending; the caller already dropped the provider future.
    StartupGap { continuation_start: bool },
    /// No provider stream is open.
    Idle,
    /// A provider stream is open; the caller then abandons the stream.
    Stream,
}

/// Where a loop stops its work, and so which recovery follows the drain.
pub(super) enum StopPoint {
    /// Cancel in `phase`. The idle phase drains only if a turn or read is in flight.
    Cancel(StopPhase),
    /// The loop is ending. Durable Materializing text is kept for activation recovery.
    Shutdown,
    /// `/clear` replaces the Session in `phase`. Like `Shutdown`, it keeps Materializing text.
    NewSession(StopPhase),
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

pub(super) fn fresh_child_assignment(session: &Session) -> bool {
    session
        .delegation()
        .is_some_and(|metadata| !metadata.is_settled())
        && session.turns().is_empty()
}

/// Whether a provider call has something to run on: a fresh assignment, a queued User Turn or
/// child result with no turn open, or a continuation ready.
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

pub(super) fn revert_submitting_user_turns(session: &mut Session) -> Result<(), AgentError> {
    session
        .revert_submitting_user_turns_to_ready(&session.submitting_user_turn_ids())
        .map_err(AgentError::from)
}

fn recover_startup_gap_user_turn(session: &mut Session) -> Result<(), AgentError> {
    session.revert_child_results();
    if session.has_submitting_user_turn() {
        revert_submitting_user_turns(session)?;
    }
    Ok(())
}

/// Ends the turn a stopped stream left behind: recovers a submitting User Turn that no assistant
/// turn has taken up (returning true), otherwise interrupts the assistant turn.
fn recover_or_interrupt(live: &mut LiveSession) -> Result<bool, AgentError> {
    if live.session().has_submitting_user_turn() && !live.session().has_active_assistant_turn() {
        live.update(recover_startup_gap_user_turn)?;
        Ok(true)
    } else {
        live.update(|session| session.interrupt_assistant_turn());
        Ok(false)
    }
}

fn apply_materialization_outcome(
    session: &mut Session,
    materialization: &mut Option<MaterializationCoordinator>,
    turn_id: TurnId,
    outcome: MaterializationOutcome,
) -> Result<(), AgentError> {
    match outcome {
        MaterializationOutcome::Ready(snapshots) => {
            if !snapshots.is_empty() {
                session.attach_user_turn_snapshots(turn_id, snapshots)?;
            }
            Ok(())
        }
        MaterializationOutcome::Rejected(failures) => {
            session.reject_user_turn(turn_id)?;
            *materialization = None;
            session.live_mut().set_preparation_failures(failures);
            Ok(())
        }
        MaterializationOutcome::Cancelled => Ok(()),
    }
}

/// Rejects the User Turn whose file references were being read, so its text survives the stop.
/// Returns whether a turn was still Materializing.
fn restore_cancelled_materialization(
    live: &mut LiveSession,
    materialization: &mut Option<MaterializationCoordinator>,
) -> Result<bool, AgentError> {
    let Some(coordinator) = materialization.take() else {
        return Ok(false);
    };
    let turn_id = coordinator.turn_id();
    if !live
        .session()
        .user_turn(turn_id)
        .is_some_and(|user| user.status() == UserTurnStatus::Materializing)
    {
        return Ok(false);
    }
    live.update(|session| session.reject_user_turn(turn_id))?;
    Ok(true)
}

/// The tool and materialization machinery a loop drives, plus the latch saying whether the next
/// provider call may start.
pub(super) struct Work {
    scheduler: Scheduler,
    materialization: Option<MaterializationCoordinator>,
    allow_startup_call: bool,
}

impl Work {
    /// Work with nothing in flight; the latch is open when `session` already has a User Turn (or
    /// a fresh assignment) to start.
    pub(super) fn new(scheduler: Scheduler, session: &Session) -> Self {
        Self {
            scheduler,
            materialization: None,
            allow_startup_call: has_user_turn_provider_start(session),
        }
    }

    // --- the latch: five transitions ---

    /// Closed: nothing is waiting to start.
    fn close(&mut self) {
        self.allow_startup_call = false;
    }

    /// A child's result is waiting.
    pub(super) fn wake(&mut self) {
        self.allow_startup_call = true;
    }

    /// Open exactly when a queued User Turn follows an interrupt.
    fn after_interrupt(&mut self, session: &Session) {
        self.allow_startup_call = session.has_ready_user_turn();
    }

    /// Re-read from the Session: open when a User Turn is ready to start.
    pub(super) fn resync(&mut self, session: &Session) {
        self.allow_startup_call = has_user_turn_provider_start(session);
    }

    /// Opened by a settled call; never closed by one.
    fn open_if(&mut self, allow: bool) {
        self.allow_startup_call |= allow;
    }

    // --- reading ---

    /// Whether the scheduler has nothing running or queued.
    pub(super) fn is_idle(&self) -> bool {
        self.scheduler.is_idle()
    }

    /// Whether file references of a User Turn are being read.
    pub(super) fn is_materializing(&self) -> bool {
        self.materialization.is_some()
    }

    /// Whether the latch is open, whatever the Session holds.
    pub(super) fn start_requested(&self) -> bool {
        self.allow_startup_call
    }

    /// Whether the loop may start a provider call now.
    pub(super) fn may_start(&self, session: &Session) -> bool {
        self.allow_startup_call && can_start_provider_call(session)
    }

    // --- running ---

    pub(super) fn admit(&mut self, invocation: ToolInvocation) {
        self.scheduler.admit(invocation);
    }

    /// The next scheduler event; `None` once the scheduler is closed.
    pub(super) async fn next_event(&mut self) -> Option<SchedulerEvent> {
        self.scheduler.next_event().await
    }

    /// Releases a call that waited for approval: an approved call starts at once, a denied one
    /// never runs.
    pub(super) fn release_approval(&mut self, tool_item_id: ItemId, approved: bool) {
        self.scheduler.release_approval(tool_item_id, approved);
    }

    /// Carries out what a provider event asks beyond the Session: admit the calls that became
    /// ready and move the latch.
    pub(super) async fn settle_call(
        &mut self,
        live: &mut LiveSession,
        outcome: CallOutcome,
    ) -> Result<(), AgentError> {
        for invocation in outcome.admit {
            self.admit(invocation);
        }
        match outcome.settled {
            CallEnd::Unchanged => {}
            CallEnd::Close => self.close(),
            CallEnd::AfterInterrupt => self.after_interrupt(live.session()),
            CallEnd::OpenIf(allow) => self.open_if(allow),
            CallEnd::DrainThenFail(error) => {
                self.drain_provider_tools(live).await?;
                live.update(|session| session.interrupt_assistant_turn());
                self.after_interrupt(live.session());
                if let Some(error) = error {
                    send_error(live, AgentError::Provider(error));
                }
            }
        }
        Ok(())
    }

    /// Opens the latch if settling the turn lets it continue, or a queued User Turn interrupts it.
    pub(super) fn settle(&mut self, live: &mut LiveSession) {
        self.open_if(live.update(settle_turn).allows_startup_call());
    }

    /// Runs the interrupt that was deferred until the response's calls settled (a response that
    /// overflowed its limits ends its turn once the calls it did admit have results).
    pub(super) fn interrupt(&mut self, session: &mut Session, call: &mut ProviderCall) {
        call.clear_interrupt();
        session.interrupt_assistant_turn();
        self.after_interrupt(session);
    }

    /// Reopens the loop after a call settled by a decision or an answer: runs a deferred
    /// interrupt, or continues the turn (see `settle_turn`). The caller's `live.update`
    /// publishes the change.
    pub(super) fn after_settle(&mut self, session: &mut Session, call: &mut ProviderCall) {
        if session.has_open_tool_item() {
            return;
        }
        if call.interrupt_pending() {
            self.interrupt(session, call);
            return;
        }
        self.open_if(settle_turn(session).allows_startup_call());
    }

    /// Settles one scheduler event into the Session.
    pub(super) fn reduce(
        &mut self,
        live: &mut LiveSession,
        event: Option<SchedulerEvent>,
    ) -> Result<(), AgentError> {
        if event
            .as_ref()
            .is_some_and(SchedulerEvent::is_user_materialization)
        {
            return match event {
                Some(SchedulerEvent::Started { item_id, .. }) => {
                    if !self.scheduler.acknowledge_started(item_id) {
                        return Err(AgentError::Other(
                            "scheduler could not acknowledge a started user context load"
                                .to_string(),
                        ));
                    }
                    Ok(())
                }
                Some(SchedulerEvent::Finished {
                    item_id, result, ..
                }) => {
                    let Some(coordinator) = self.materialization.as_mut() else {
                        return Ok(());
                    };
                    let turn_id = coordinator.turn_id();
                    let Some(outcome) = coordinator.settle(item_id, result) else {
                        return Ok(());
                    };
                    live.update(|session| {
                        apply_materialization_outcome(
                            session,
                            &mut self.materialization,
                            turn_id,
                            outcome,
                        )
                    })?;
                    self.resync(live.session());
                    Ok(())
                }
                None | Some(SchedulerEvent::Prepared { .. } | SchedulerEvent::Progress { .. }) => {
                    Ok(())
                }
            };
        }
        match event {
            Some(SchedulerEvent::Prepared {
                item_id, request, ..
            }) => {
                live.update(|session| session.prepare_provider_tool(item_id, request))?;
                Ok(())
            }
            Some(SchedulerEvent::Started { item_id, .. }) => {
                if !matches!(
                    live.session().tool_item_status(item_id),
                    Some(ToolItemStatus::Pending | ToolItemStatus::Approved)
                ) {
                    // The Session no longer wants this call run (it was cancelled or interrupted
                    // while it waited to start): refuse the start instead of running the tool.
                    self.scheduler.reject_started(item_id);
                    return Ok(());
                }
                live.update(|session| session.start_provider_tool_item(item_id))?;
                if !self.scheduler.acknowledge_started(item_id) {
                    return Err(AgentError::Other(
                        "scheduler could not acknowledge a started tool".to_string(),
                    ));
                }
                Ok(())
            }
            Some(SchedulerEvent::Finished {
                item_id,
                mut result,
                ..
            }) => {
                if live
                    .session()
                    .tool_item_status(item_id)
                    .is_some_and(|status| status.is_open())
                {
                    let is_todo = live
                        .session()
                        .provider_tool_item(item_id)
                        .is_some_and(|tool| tool.name() == "todo");
                    let allow_continuation = if is_todo {
                        // A checklist and its terminal result must become live together: prepare
                        // both on a candidate and apply it with one update.
                        let mut candidate = live.session().clone();
                        if result.status() == crate::tool::ToolStatus::Completed {
                            let replaced = crate::agent::todo::TodoUpdate::from_result(&result)
                                .and_then(|update| {
                                    candidate
                                        .replace_todos(update.todos)
                                        .map_err(|error| error.to_string())
                                });
                            if let Err(message) = replaced {
                                result = crate::tool::ToolResult::from_execution(
                                    Err(crate::tool::ToolError::failure("protocol_error", message)),
                                    true,
                                );
                            }
                        }
                        candidate.settle_provider_tool(item_id, result)?;
                        let allow = settle_turn(&mut candidate).allows_startup_call();
                        live.update(|session| {
                            *session = candidate;
                            session.live_mut().prune_tool_progress(item_id);
                        });
                        allow
                    } else {
                        live.update(|session| {
                            session.settle_provider_tool(item_id, result)?;
                            let allow = settle_turn(session).allows_startup_call();
                            session.live_mut().prune_tool_progress(item_id);
                            Ok::<_, AgentError>(allow)
                        })?
                    };
                    self.open_if(allow_continuation);
                }
                Ok(())
            }
            Some(SchedulerEvent::Progress { item_id, progress }) => {
                // Progress is published in the Session's live state; only a running tool has any.
                if live.session().tool_item_status(item_id) == Some(ToolItemStatus::Running) {
                    live.update(|session| session.live_mut().set_tool_progress(item_id, progress));
                }
                Ok(())
            }
            None => Ok(()),
        }
    }

    /// Starts reading the file references of a User Turn, or marks it ready when it has none, then
    /// re-reads the latch.
    pub(super) fn prepare_user_turn(
        &mut self,
        env: LoopEnv<'_>,
        live: &mut LiveSession,
        turn_id: TurnId,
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
            .user_turn(turn_id)
            .map(|user| user.status())
            .ok_or_else(|| AgentError::Other("preparing user turn is missing".to_string()))?;
        if !needs_preparation {
            if status == UserTurnStatus::Pending {
                live.update(|session| session.mark_user_turn_ready(turn_id))?;
            }
            self.resync(live.session());
            return Ok(());
        }
        if self
            .materialization
            .as_ref()
            .is_none_or(|coordinator| coordinator.turn_id() != turn_id)
        {
            self.materialization = Some(MaterializationCoordinator::new(turn_id));
        }
        let turn = live
            .session()
            .user_turn(turn_id)
            .ok_or_else(|| AgentError::Other("materializing user turn is missing".to_string()))?;
        let update = self
            .materialization
            .as_mut()
            .expect("materialization coordinator was initialized")
            .prepare_with_catalog(turn, registry, tool_limits, catalog);
        for invocation in update.invocations {
            self.scheduler.admit_user_materialization(invocation);
        }
        match update.outcome {
            Some(MaterializationOutcome::Ready(snapshots)) if snapshots.is_empty() => {
                if matches!(
                    status,
                    UserTurnStatus::Pending | UserTurnStatus::Materializing
                ) {
                    live.update(|session| session.mark_user_turn_ready(turn_id))?;
                }
            }
            Some(MaterializationOutcome::Ready(snapshots)) => {
                if matches!(status, UserTurnStatus::Pending | UserTurnStatus::Ready) {
                    live.update(|session| session.start_user_turn_materialization(turn_id))?;
                }
                live.update(|session| {
                    apply_materialization_outcome(
                        session,
                        &mut self.materialization,
                        turn_id,
                        MaterializationOutcome::Ready(snapshots),
                    )
                })?;
            }
            Some(MaterializationOutcome::Rejected(failures)) => {
                if matches!(status, UserTurnStatus::Pending | UserTurnStatus::Ready) {
                    live.update(|session| session.start_user_turn_materialization(turn_id))?;
                }
                live.update(|session| {
                    apply_materialization_outcome(
                        session,
                        &mut self.materialization,
                        turn_id,
                        MaterializationOutcome::Rejected(failures),
                    )
                })?;
            }
            Some(MaterializationOutcome::Cancelled) | None => {
                if matches!(status, UserTurnStatus::Pending | UserTurnStatus::Ready) {
                    live.update(|session| session.start_user_turn_materialization(turn_id))?;
                }
            }
        }
        self.resync(live.session());
        Ok(())
    }

    // --- stopping ---

    /// Stops the work at `at`. Every stop reverts delivered child results first, then restores a
    /// cancelled materialization (the cancels, not `Shutdown` or `NewSession`, which keep the
    /// durable text), drains the scheduler, and recovers or interrupts the turn. The caller
    /// drops the provider stream before calling, and stops child loops before a `NewSession`.
    pub(super) async fn stop(
        &mut self,
        live: &mut LiveSession,
        at: StopPoint,
    ) -> Result<(), AgentError> {
        live.update(|session| session.revert_child_results());
        match at {
            StopPoint::Cancel(StopPhase::StartupGap { continuation_start }) => {
                restore_cancelled_materialization(live, &mut self.materialization)?;
                self.drain(live).await?;
                if continuation_start {
                    live.update(|session| session.interrupt_assistant_turn());
                    self.after_interrupt(live.session());
                } else {
                    if live.session().has_submitting_user_turn() {
                        live.update(revert_submitting_user_turns)?;
                    }
                    self.close();
                }
            }
            StopPoint::Cancel(StopPhase::Idle) => {
                let had_materialization =
                    restore_cancelled_materialization(live, &mut self.materialization)?;
                if live.session().has_active_assistant_turn() || had_materialization {
                    self.drain(live).await?;
                    live.update(|session| session.interrupt_assistant_turn());
                    self.after_interrupt(live.session());
                }
            }
            StopPoint::Cancel(StopPhase::Stream) => {
                restore_cancelled_materialization(live, &mut self.materialization)?;
                self.drain(live).await?;
                if recover_or_interrupt(live)? {
                    self.close();
                } else {
                    self.after_interrupt(live.session());
                }
            }
            StopPoint::Shutdown => {
                self.drain(live).await?;
                recover_or_interrupt(live)?;
            }
            StopPoint::NewSession(phase) => {
                self.drain(live).await?;
                match phase {
                    StopPhase::StartupGap {
                        continuation_start: false,
                    } => live.update(recover_startup_gap_user_turn)?,
                    StopPhase::Stream => {
                        recover_or_interrupt(live)?;
                    }
                    StopPhase::StartupGap { .. } | StopPhase::Idle => {
                        live.update(|session| session.interrupt_assistant_turn())
                    }
                }
                self.close();
            }
        }
        Ok(())
    }

    /// Cancels everything and settles every event the scheduler still delivers. Runs to the end
    /// even if an event fails, and returns the first failure.
    pub(super) async fn drain(&mut self, live: &mut LiveSession) -> Result<(), AgentError> {
        // Detach before draining: a completed read may still have an undelivered result.
        // Switch and shutdown retain durable Materializing text for activation recovery.
        self.materialization = None;
        self.scheduler.cancel();
        let mut first_error = None;
        while !self.scheduler.is_idle() {
            let event = self.scheduler.next_event().await;
            if let Err(err) = self.reduce(live, event) {
                first_error.get_or_insert(err);
            }
        }

        live.update(|session| {
            session.cancel_running_tool_items();
            session.live_mut().clear_tool_progress();
        });
        match first_error {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    // A failed provider stream must not cancel the next User Turn's file reads.
    async fn drain_provider_tools(&mut self, live: &mut LiveSession) -> Result<(), AgentError> {
        self.scheduler.cancel_provider_tools();
        while self.scheduler.has_provider_work() {
            let event = self.scheduler.next_event().await;
            self.reduce(live, event)?;
        }
        live.update(|session| {
            session.cancel_running_tool_items();
            session.live_mut().clear_tool_progress();
        });
        Ok(())
    }
}
