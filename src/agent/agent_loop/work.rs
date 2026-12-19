//! Work: the tools and file-reference reads a loop has in flight, and the start latch that says
//! whether its next provider call may start.
//!
//! Callers feed it scheduler events and provider-call outcomes and stop it at a named
//! `StopPoint`; the scheduler, the materialization coordinator and the start latch are private.
//! The start latch moves only through five transitions: closed (`close`), opened on a child Wake
//! (`wake`), read back from the queued User Turns after an interrupt (`after_interrupt`) or at a
//! start (`resync`), and opened, never closed, by a settled call (`open_if`). A provider call
//! names the transition it wants as a `AfterEvent`; it never writes the latch.

use super::assistant_turns;
use super::provider_call::{AfterEvent, CallOutcome, CallStage, ProviderCall};
use super::user_shell::UserShells;
use super::{
    LoopEnv, fresh_child_assignment, revert_submitting_user_turns, send_error, settle_turn,
};
use crate::agent::live_session::LiveSession;
use crate::agent::materialization::{MaterializationCoordinator, MaterializationOutcome};
use crate::agent::protocol::{AgentError, SubmissionId};
use crate::agent::types::event::{LiveDelta, SessionDraft};
use crate::agent::types::{
    InterruptCause, ItemId, LiveChange, Session, ToolItemStatus, ToolKind, TurnId, UserTurnStatus,
};
use crate::tool::context::ToolProgress;
use crate::tool::{Scheduler, SchedulerEvent, ToolInvocation, ToolRegistry};

/// Whether a turn is in progress, as the calling stage knows it. Background
/// children do not count: they never hold the loop's provider.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TurnActivity {
    Idle,
    Running,
}

impl TurnActivity {
    /// Running while a provider stream, tool, approval, question or file-reference
    /// read belongs to the current turn. A drained call stage left behind by a
    /// finished stream is not activity: the open turn and the scheduler say so.
    pub(super) fn of(session: &Session, work: &Work, call: &ProviderCall) -> Self {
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

/// Where a loop stops its work, and so which recovery follows the drain.
pub(super) enum StopPoint {
    /// Cancel in `stage`. The idle stage drains only if a turn, a read or a User Shell Call is in
    /// flight, or a call that could start is held.
    Cancel(CallStage),
    /// The loop is ending. Durable Materializing text is kept for activation recovery.
    Shutdown,
    /// `/clear` replaces the Session in `stage`. Like `Shutdown`, it keeps Materializing text.
    NewSession(CallStage),
}

/// Whether a provider call has something to run on: a fresh assignment, a queued User Turn
/// (Ready, or Recorded to ride along) or child result with no turn open, or a continuation ready.
/// A Recorded turn starts a call only when the start latch was opened for it, which a User Shell
/// Call that ran to its end does; a restart reads Ready turns only.
fn can_start_provider_call(session: &Session) -> bool {
    fresh_child_assignment(session)
        || ((session.has_ready_user_turn()
            || session.has_recorded_user_turn()
            || session.has_submitting_user_turn()
            || session.has_pending_child_results())
            && !session.has_active_assistant_turn())
        || session.has_assistant_continuation_ready()
}

/// Whether a restart or a materialization has a turn to start on. A Recorded turn is not one: it
/// starts a call only when a User Shell Call that just ran to its end opens the latch, so a
/// recovered one waits for the next prompt.
fn has_user_turn_provider_start(session: &Session) -> bool {
    fresh_child_assignment(session)
        || session.has_ready_user_turn()
        || session.has_submitting_user_turn()
}

fn recover_startup_gap_user_turn(draft: &mut SessionDraft) -> Result<(), AgentError> {
    draft.apply_certain_decider(Session::revert_child_results);
    if draft.session().has_submitting_user_turn() {
        revert_submitting_user_turns(draft)?;
    }
    Ok(())
}

/// Ends the turn a stopped stream left behind: recovers a submitting User Turn that no assistant
/// turn has taken up (returning true), otherwise interrupts the assistant turn for `cause`.
fn recover_or_interrupt(live: &mut LiveSession, cause: InterruptCause) -> Result<bool, AgentError> {
    if live.session().has_submitting_user_turn() && !live.session().has_active_assistant_turn() {
        live.change(recover_startup_gap_user_turn)?;
        Ok(true)
    } else {
        live.change(|draft| assistant_turns::interrupt(draft, cause));
        Ok(false)
    }
}

fn apply_materialization_outcome(
    draft: &mut SessionDraft,
    materialization: &mut Option<MaterializationCoordinator>,
    submission: &mut Option<SubmissionId>,
    turn_id: TurnId,
    outcome: MaterializationOutcome,
) -> Result<(), AgentError> {
    match outcome {
        MaterializationOutcome::Ready(snapshots) => {
            if !snapshots.is_empty() {
                draft.apply_decider(|s| s.attach_user_turn_snapshots(turn_id, snapshots))?;
            }
            Ok(())
        }
        MaterializationOutcome::Rejected(failures) => {
            draft.apply_decider(|s| s.reject_user_turn(turn_id))?;
            *materialization = None;
            // A turn without a Composer submission (a restored one) is still a batch of its own.
            let submission_id = submission.take().unwrap_or_else(SubmissionId::new_v4);
            draft.emit(LiveChange::PreparationFailed {
                submission_id,
                failures,
            });
            Ok(())
        }
        MaterializationOutcome::Cancelled => Ok(()),
    }
}

/// Removes the User Turns a Cancel stopped before the model's first event, and a materialization
/// cancelled with them, and queues their text for the Composer: one Session update.
fn restore_unsent_user_turns(
    live: &mut LiveSession,
    materialization: &mut Option<MaterializationCoordinator>,
) -> Result<(), AgentError> {
    *materialization = None;
    live.change(|draft| {
        draft.apply_certain_decider(Session::restore_unsent_user_turns);
        Ok(())
    })
}

/// The tool and materialization machinery a loop drives, plus the start latch saying whether the
/// next provider call may start.
pub(super) struct Work {
    scheduler: Scheduler,
    materialization: Option<MaterializationCoordinator>,
    /// The latest accepted Composer submission, which a preparation failure is reported against.
    // review-decision: a preparation failure is tagged with the latest accepted submission's id, not a fresh id per batch — design.md's LiveChange contract tags a batch by its submission, which a Client can use to find its own failures. Reconsider if P3 routes failures to their submitter another way, or design.md drops that tag.
    submission: Option<SubmissionId>,
    /// The User Shell Calls in flight, which settle their own Tool Items.
    user_shells: UserShells,
    start_latch: bool,
    /// A User Shell Call ran to its end and the model has not yet answered it. A turn that ends
    /// meanwhile reads this back into the start latch, because a Recorded turn alone does not
    /// open it. A stop clears it: the user stopped the work.
    shell_answer_due: bool,
    /// Why a settle that ends the turn records it: `Steering` unless a stop or failure is draining.
    interrupting: InterruptCause,
    /// The loop runs one Assignment of a Subagent: a stop ends it, so a User Turn queued behind
    /// the stop waits for the next Assignment instead of starting a call.
    delegated: bool,
}

impl Work {
    /// Work with nothing in flight; the start latch is open when `session` already has a User Turn (or
    /// a fresh assignment) to start.
    pub(super) fn new(scheduler: Scheduler, session: &Session) -> Self {
        Self {
            scheduler,
            materialization: None,
            submission: None,
            user_shells: UserShells::default(),
            start_latch: has_user_turn_provider_start(session),
            shell_answer_due: false,
            interrupting: InterruptCause::Steering,
            delegated: session.delegation().is_some(),
        }
    }

    // --- the start latch: five transitions ---

    /// Closed: nothing is waiting to start.
    fn close(&mut self) {
        self.start_latch = false;
        self.shell_answer_due = false;
    }

    /// Closed for a delegated loop, whose Assignment a stop or a failure ends: a User Turn queued
    /// behind it waits for the next Assignment. A root goes on.
    fn end_if_delegated(&mut self) {
        if self.delegated {
            self.close();
        }
    }

    /// A child's result is waiting.
    pub(super) fn wake(&mut self) {
        self.start_latch = true;
    }

    /// Open exactly when a queued User Turn follows an interrupt: a Ready one, or a Recorded one
    /// whose User Shell Call ran to its end while the turn was active.
    fn after_interrupt(&mut self, session: &Session) {
        self.start_latch = session.has_ready_user_turn()
            || (self.shell_answer_due && session.has_recorded_user_turn());
        self.shell_answer_due = false;
    }

    /// Re-read from the Session: open when a User Turn is ready to start.
    pub(super) fn resync(&mut self, session: &Session) {
        self.start_latch = has_user_turn_provider_start(session);
    }

    /// Opened by a settled call; never closed by one.
    fn open_if(&mut self, allow: bool) {
        self.start_latch |= allow;
    }

    /// Records the Composer submission whose User Turn is being accepted.
    pub(super) fn note_submission(&mut self, submission_id: SubmissionId) {
        self.submission = Some(submission_id);
    }

    /// Swaps in reloaded limits for future tool invocations.
    pub(super) fn reload_limits(&mut self, limits: &crate::config::ToolLimits) {
        self.scheduler.update_limits(limits);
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

    /// Whether the start latch is open, whatever the Session holds.
    pub(super) fn start_latched(&self) -> bool {
        self.start_latch
    }

    /// Whether the loop may start a provider call now. A running User Shell Call holds every
    /// fresh call, so a prompt typed meanwhile follows its output; a continuation still starts.
    pub(super) fn may_start(&self, session: &Session) -> bool {
        self.start_latch
            && can_start_provider_call(session)
            && (session.has_assistant_continuation_ready() || !self.user_shells.is_running())
    }

    // --- running ---

    pub(super) fn admit(&mut self, invocation: ToolInvocation) {
        self.scheduler.admit(invocation);
    }

    /// Runs `command` as a User Shell Call, at once and whatever else is in flight.
    pub(super) fn submit_shell(
        &mut self,
        registry: &ToolRegistry,
        live: &mut LiveSession,
        command: &str,
    ) {
        self.user_shells
            .start(registry, live, &mut self.scheduler, command);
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
    /// ready and move the start latch.
    pub(super) async fn apply_call_outcome(
        &mut self,
        live: &mut LiveSession,
        outcome: CallOutcome,
    ) -> Result<(), AgentError> {
        for invocation in outcome.admit {
            self.admit(invocation);
        }
        match outcome.after {
            AfterEvent::Unchanged => {}
            AfterEvent::Close => self.close(),
            AfterEvent::AfterInterrupt => self.after_interrupt(live.session()),
            AfterEvent::OpenIf(allow) => self.open_if(allow),
            AfterEvent::DrainThenFail(error) => {
                self.interrupting = InterruptCause::ProviderFailure;
                let drained = self.drain_provider_tools(live).await;
                self.interrupting = InterruptCause::Steering;
                drained?;
                live.change(|draft| {
                    assistant_turns::interrupt(draft, InterruptCause::ProviderFailure)
                });
                self.after_interrupt(live.session());
                // The failure is recorded and settles the Assignment: it ends here.
                self.end_if_delegated();
                if let Some(error) = error {
                    send_error(live, AgentError::Provider(error));
                }
            }
        }
        Ok(())
    }

    /// Opens the start latch if settling the turn lets it continue, or a queued User Turn
    /// interrupts it.
    pub(super) fn after_tool_response(&mut self, live: &mut LiveSession) {
        let cause = self.interrupting;
        self.open_if(live.change(|draft| settle_turn(draft, cause)).opens_latch());
    }

    /// A scheduler result settled calls the Session may still hold open (a call awaiting a tool
    /// response), so the scheduler going idle is what runs the interrupt a response that
    /// overflowed its limits deferred until its admitted calls had results.
    pub(super) fn after_scheduler_event(
        &mut self,
        live: &mut LiveSession,
        call: &mut ProviderCall,
    ) {
        if self.is_idle() && call.take_interrupt() {
            live.change(|draft| self.interrupt(draft));
        }
    }

    /// A decision or an answer settled a call: the response is settled once no tool item is
    /// open, so run the deferred interrupt, or else continue the turn (see `settle_turn`).
    pub(super) fn after_decision(&mut self, live: &mut LiveSession, call: &mut ProviderCall) {
        let cause = self.interrupting;
        live.change(|draft| {
            if draft.session().has_open_tool_item() {
                return;
            }
            if call.take_interrupt() {
                self.interrupt(draft);
            } else {
                self.open_if(settle_turn(draft, cause).opens_latch());
            }
        });
    }

    /// A command arrived while idle with no work in flight: nothing is left for a deferred
    /// interrupt to wait on, so it is dropped.
    pub(super) fn after_idle_command(&mut self, call: &mut ProviderCall) {
        if self.is_idle() {
            call.take_interrupt();
        }
    }

    /// Runs the interrupt a response that overflowed its tool call limit deferred.
    fn interrupt(&mut self, draft: &mut SessionDraft) {
        assistant_turns::interrupt(draft, InterruptCause::ProviderFailure);
        self.after_interrupt(draft.session());
    }

    /// Settles one scheduler event into the Session.
    pub(super) fn reduce(
        &mut self,
        live: &mut LiveSession,
        mut event: Option<SchedulerEvent>,
    ) -> Result<(), AgentError> {
        if let Some(shell_event) = event.take_if(|event| self.user_shells.owns(event)) {
            // A call that ran to its end asks the model to answer it; one the user stopped does not.
            let ran_to_its_end = self
                .user_shells
                .reduce(live, &mut self.scheduler, shell_event)?;
            self.open_if(ran_to_its_end);
            self.shell_answer_due |= ran_to_its_end;
            return Ok(());
        }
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
                    live.change(|draft| {
                        apply_materialization_outcome(
                            draft,
                            &mut self.materialization,
                            &mut self.submission,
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
                live.change(|draft| {
                    draft.apply_decider(|s| s.prepare_provider_tool(item_id, request))
                })?;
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
                live.change(|draft| draft.apply_decider(|s| s.start_provider_tool_item(item_id)))?;
                if live
                    .session()
                    .provider_tool_item(item_id)
                    .is_some_and(|tool| tool.kind() == ToolKind::Shell)
                {
                    publish_start_time(live, item_id)?;
                }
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
                        // both on one draft and commit it once.
                        let mut draft = live.draft();
                        if result.status() == crate::tool::ToolStatus::Completed {
                            let replaced = crate::agent::todo::TodoUpdate::from_result(&result)
                                .and_then(|update| {
                                    draft
                                        .apply_decider(|s| s.replace_todos(update.todos))
                                        .map_err(|error| error.request_message())
                                });
                            if let Err(message) = replaced {
                                result = crate::tool::ToolResult::from_execution(
                                    Err(crate::tool::ToolError::failure("protocol_error", message)),
                                    true,
                                );
                            }
                        }
                        draft.apply_decider(|s| s.settle_provider_tool(item_id, result))?;
                        let allow = settle_turn(&mut draft, self.interrupting).opens_latch();
                        draft.live_mut().prune_tool_progress(item_id);
                        live.commit_or_report(draft);
                        allow
                    } else {
                        let cause = self.interrupting;
                        live.change(|draft| {
                            draft.apply_decider(|s| s.settle_provider_tool(item_id, result))?;
                            let allow = settle_turn(draft, cause).opens_latch();
                            draft.live_mut().prune_tool_progress(item_id);
                            Ok::<_, AgentError>(allow)
                        })?
                    };
                    self.open_if(allow_continuation);
                }
                Ok(())
            }
            Some(SchedulerEvent::Progress {
                item_id,
                mut progress,
            }) => {
                // Progress is a Live Delta, so followers receive it; only a running tool has any.
                if live.session().tool_item_status(item_id) == Some(ToolItemStatus::Running) {
                    // Output replaces the progress, so the start time is carried over.
                    progress.started_at = progress.started_at.or_else(|| {
                        live.session()
                            .live()
                            .tool_progress()
                            .get(&item_id)
                            .and_then(|previous| previous.started_at)
                    });
                    live.stream(LiveDelta::ToolProgress { item_id, progress })
                        .map_err(|error| AgentError::Other(error.to_string()))?;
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
        env: &LoopEnv,
        registry: &ToolRegistry,
        live: &mut LiveSession,
        turn_id: TurnId,
        needs_preparation: bool,
    ) -> Result<(), AgentError> {
        let status = live
            .session()
            .user_turn(turn_id)
            .map(|user| user.status())
            .ok_or_else(|| AgentError::Other("preparing user turn is missing".to_string()))?;
        if !needs_preparation {
            if status == UserTurnStatus::Pending {
                live.change(|draft| draft.apply_decider(|s| s.mark_user_turn_ready(turn_id)))?;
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
            .prepare_with_catalog(turn, registry, &env.tool_limits, env.catalog.as_deref());
        for invocation in update.invocations {
            self.scheduler.admit_user_materialization(invocation);
        }
        match update.outcome {
            Some(MaterializationOutcome::Ready(snapshots)) if snapshots.is_empty() => {
                if matches!(
                    status,
                    UserTurnStatus::Pending | UserTurnStatus::Materializing
                ) {
                    live.change(|draft| draft.apply_decider(|s| s.mark_user_turn_ready(turn_id)))?;
                }
            }
            Some(MaterializationOutcome::Ready(snapshots)) => {
                if matches!(status, UserTurnStatus::Pending | UserTurnStatus::Ready) {
                    live.change(|draft| {
                        draft.apply_decider(|s| s.start_user_turn_materialization(turn_id))
                    })?;
                }
                live.change(|draft| {
                    apply_materialization_outcome(
                        draft,
                        &mut self.materialization,
                        &mut self.submission,
                        turn_id,
                        MaterializationOutcome::Ready(snapshots),
                    )
                })?;
            }
            Some(MaterializationOutcome::Rejected(failures)) => {
                if matches!(status, UserTurnStatus::Pending | UserTurnStatus::Ready) {
                    live.change(|draft| {
                        draft.apply_decider(|s| s.start_user_turn_materialization(turn_id))
                    })?;
                }
                live.change(|draft| {
                    apply_materialization_outcome(
                        draft,
                        &mut self.materialization,
                        &mut self.submission,
                        turn_id,
                        MaterializationOutcome::Rejected(failures),
                    )
                })?;
            }
            Some(MaterializationOutcome::Cancelled) | None => {
                if matches!(status, UserTurnStatus::Pending | UserTurnStatus::Ready) {
                    live.change(|draft| {
                        draft.apply_decider(|s| s.start_user_turn_materialization(turn_id))
                    })?;
                }
            }
        }
        self.resync(live.session());
        Ok(())
    }

    // --- stopping ---

    /// A cancelled User Turn load: a root's keeps its text (the turn is removed and restored to
    /// the Composer); a Subagent's stays queued as a Materializing turn for its next Assignment
    /// to load and send. In-flight reads are discarded: once the coordinator is taken, `drain`
    /// cancels them and their `Finished` events are dropped. Returns whether a turn was still
    /// Materializing.
    fn restore_cancelled_materialization(
        &mut self,
        live: &mut LiveSession,
    ) -> Result<bool, AgentError> {
        let Some(coordinator) = self.materialization.take() else {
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
        if !self.delegated {
            live.change(|draft| draft.apply_decider(|s| s.reject_user_turn(turn_id)))?;
        }
        Ok(true)
    }

    /// A Cancel before the model's first Event: main's unsent messages go back to the Composer; a
    /// Subagent's stay queued for its next Assignment, one still loading included.
    fn restore_unsent_messages(&mut self, live: &mut LiveSession) -> Result<(), AgentError> {
        if self.delegated {
            self.restore_cancelled_materialization(live)?;
            live.change(recover_startup_gap_user_turn)
        } else {
            restore_unsent_user_turns(live, &mut self.materialization)
        }
    }

    /// Stops the work at `at`. Every stop reverts delivered child results first, then restores a
    /// cancelled materialization (the cancels, not `Shutdown` or `NewSession`, which keep the
    /// durable text), drains the scheduler, and recovers or interrupts the turn. The caller
    /// has already dropped a pending startup. `Cancel` and `NewSession` also drop the provider
    /// stream first; only `Shutdown` may run with one open, which the caller then abandons. Child loops stop before a `NewSession`.
    pub(super) async fn stop(
        &mut self,
        live: &mut LiveSession,
        at: StopPoint,
    ) -> Result<(), AgentError> {
        live.change(|draft| draft.apply_certain_decider(Session::revert_child_results));
        self.shell_answer_due = false;
        // Shutdown is a crash to the Daemon; every other stop is the user's.
        let cause = match at {
            StopPoint::Shutdown => InterruptCause::Restart,
            StopPoint::Cancel(_) | StopPoint::NewSession(_) => InterruptCause::UserStop,
        };
        let cancelled = matches!(at, StopPoint::Cancel(_));
        match at {
            StopPoint::Cancel(CallStage::Starting {
                continuation_start: false,
            }) => {
                self.restore_unsent_messages(live)?;
                self.drain_for(live, cause).await?;
                live.change(|draft| assistant_turns::interrupt(draft, cause));
                self.close();
            }
            StopPoint::Cancel(CallStage::Starting {
                continuation_start: true,
            }) => {
                // Stop a loading turn: see `restore_cancelled_materialization`.
                self.restore_cancelled_materialization(live)?;
                self.drain_for(live, cause).await?;
                live.change(|draft| assistant_turns::interrupt(draft, cause));
                self.after_interrupt(live.session());
            }
            // The loop holds a call that could start, until a config save settles: stopped like one
            // whose stream is starting.
            StopPoint::Cancel(CallStage::Idle) if self.may_start(live.session()) => {
                self.restore_unsent_messages(live)?;
                self.drain_for(live, cause).await?;
                self.close();
            }
            StopPoint::Cancel(CallStage::Idle) => {
                // Stop a loading turn: see `restore_cancelled_materialization`.
                let had_materialization = self.restore_cancelled_materialization(live)?;
                if live.session().has_active_assistant_turn()
                    || had_materialization
                    || self.user_shells.is_running()
                {
                    self.drain_for(live, cause).await?;
                    live.change(|draft| assistant_turns::interrupt(draft, cause));
                    self.after_interrupt(live.session());
                }
            }
            StopPoint::Cancel(CallStage::Streaming) => {
                if live.session().has_submitting_user_turn()
                    && !live.session().has_active_assistant_turn()
                {
                    // No event arrived, so no Assistant Turn took the messages up.
                    self.restore_unsent_messages(live)?;
                    self.drain_for(live, cause).await?;
                    self.close();
                } else {
                    // Stop a loading turn: see `restore_cancelled_materialization`.
                    self.restore_cancelled_materialization(live)?;
                    self.drain_for(live, cause).await?;
                    live.change(|draft| assistant_turns::interrupt(draft, cause));
                    self.after_interrupt(live.session());
                }
            }
            StopPoint::Shutdown => {
                self.drain_for(live, cause).await?;
                recover_or_interrupt(live, cause)?;
            }
            StopPoint::NewSession(stage) => {
                self.drain_for(live, cause).await?;
                match stage {
                    CallStage::Starting {
                        continuation_start: false,
                    } => live.change(recover_startup_gap_user_turn)?,
                    CallStage::Streaming => {
                        recover_or_interrupt(live, cause)?;
                    }
                    CallStage::Starting { .. } | CallStage::Idle => {
                        live.change(|draft| assistant_turns::interrupt(draft, cause))
                    }
                }
                self.close();
            }
        }
        if cancelled {
            self.end_if_delegated();
        }
        Ok(())
    }

    /// `drain`, with a turn the drained calls end recorded as interrupted for `cause`.
    async fn drain_for(
        &mut self,
        live: &mut LiveSession,
        cause: InterruptCause,
    ) -> Result<(), AgentError> {
        self.interrupting = cause;
        let drained = self.drain(live).await;
        self.interrupting = InterruptCause::Steering;
        drained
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

        live.change(|draft| {
            draft.apply_certain_decider(|s| s.cancel_running_tool_items());
            draft.live_mut().clear_tool_progress();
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
        // A running User Shell Call is not provider work: its output and timer stay.
        let user_shells = &self.user_shells;
        live.change(|draft| {
            draft.apply_certain_decider(|s| s.cancel_running_tool_items());
            draft
                .live_mut()
                .retain_tool_progress(|item_id| user_shells.runs(item_id));
        });
        Ok(())
    }
}

/// Publishes that the shell call `item_id` started now, with no output yet, so a silent command
/// still shows a timer. Its output later replaces this progress and carries the time over.
pub(super) fn publish_start_time(
    live: &mut LiveSession,
    item_id: ItemId,
) -> Result<(), AgentError> {
    live.stream(LiveDelta::ToolProgress {
        item_id,
        progress: ToolProgress {
            text: String::new(),
            data: None,
            started_at: Some(chrono::Utc::now()),
        },
    })
    .map_err(|error| AgentError::Other(error.to_string()))
}
