//! Work: the tools and file-reference reads a loop has in flight, and the start latch that says
//! whether its next provider call may start.
//!
//! Callers feed it scheduler events and provider-call outcomes and stop it at a named
//! `StopPoint` (in `stop`); the scheduler, the materialization coordinator and the start latch are
//! private.
//! The start latch moves only through five transitions: closed (`close`), opened on a child Wake
//! (`wake`), read back from the queued User Turns after an interrupt (`after_interrupt`) or at a
//! start (`resync`), and opened, never closed, by a settled call (`open_if`). A provider call
//! names the transition it wants as a `AfterEvent`; it never writes the latch.

use super::provider_call::{AfterEvent, CallOutcome, CallStage, ProviderCall};
use super::user_shell::UserShells;
use super::{LoopEnv, send_error};
use crate::materialization::{MaterializationCoordinator, MaterializationOutcome};
use miso_core::protocol::{AgentError, SubmissionId};
use miso_core::tool::context::ToolProgress;
use miso_core::tool::{ToolError, ToolResult};
use miso_core::types::event::{LiveDelta, SessionDraft};
use miso_core::types::{
    InterruptCause, ItemId, LiveChange, ResultDeliveryState, Session, ToolItemStatus, ToolKind,
    Turn, TurnId, UserTurn, UserTurnStatus,
};
use miso_session::LiveSession;
use miso_tools::{Scheduler, SchedulerEvent, ToolInvocation, ToolRegistry};
use std::pin::Pin;

mod stop;
pub(super) use stop::{StopPoint, log_stop};

/// Whether a turn is in progress, as the calling stage knows it. Background
/// children do not count: they never hold the loop's provider.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TurnActivity {
    Idle,
    Running,
}

impl TurnActivity {
    /// Running while a provider stream, tool, approval, question or file-reference
    /// read belongs to the current turn. The scheduler holds a read until its result
    /// is taken in, as it does a tool. A drained call stage left behind by a finished
    /// stream is not activity: the open turn and the scheduler say so.
    pub(super) fn of(session: &Session, work: &Work, call: &ProviderCall) -> Self {
        if work.is_idle()
            && !session.has_active_assistant_turn()
            && call.stage() != CallStage::Streaming
        {
            Self::Idle
        } else {
            Self::Running
        }
    }
}

fn apply_materialization_outcome(
    draft: &mut SessionDraft,
    materialization: &mut Vec<MaterializationCoordinator>,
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
            // A turn without a Composer submission (a restored one) is still a batch of its own.
            let submission_id = materialization
                .iter()
                .find(|coordinator| coordinator.turn_id() == turn_id)
                .and_then(|coordinator| coordinator.submission)
                .unwrap_or_else(SubmissionId::new_v4);
            materialization.retain(|coordinator| coordinator.turn_id() != turn_id);
            draft.emit(LiveChange::PreparationFailed {
                submission_id,
                failures,
            });
            Ok(())
        }
        MaterializationOutcome::Cancelled => Ok(()),
    }
}

/// Whether a restart or a materialization has a turn to start on, or a Delegated Result that ended
/// a turn is waiting for its call. A Recorded turn is not one: a User Shell Call starts a call
/// only when it just ran to its end and opened the latch, so a recovered one waits for the next
/// prompt, as an Approved Plan that did not reach the model does.
fn has_user_turn_start(session: &Session) -> bool {
    session.has_fresh_child_assignment()
        || session.has_ready_user_turn()
        || session.has_submitting_user_turn()
        || session.has_submitting_child_results()
}

/// Whether a provider call has something to run on: a fresh assignment, a queued User Turn
/// (Ready, or a Recorded User Shell Call) or child result with no turn open, or a continuation
/// ready. A Recorded turn starts a call only when the start latch was opened for it, which a User
/// Shell Call that ran to its end does; a restart reads Ready turns only. An Approved Plan that
/// did not reach the model is Recorded and never counts: it rides along with a Ready turn.
fn can_start_provider_call(session: &Session) -> bool {
    session.has_fresh_child_assignment()
        || ((session.has_ready_user_turn()
            || session.has_recorded_shell_call()
            || session.has_submitting_user_turn()
            || session.has_pending_child_results()
            || session.has_submitting_child_results())
            && !session.has_active_assistant_turn())
        || session.has_assistant_continuation_ready()
}

/// The tool and materialization machinery a loop drives, plus the start latch saying whether the
/// next provider call may start.
pub(super) struct Work {
    scheduler: Scheduler,
    /// The User Turns loading their files or Skill, oldest first. There is more than one when a User
    /// Shell Call came between two messages, which then have a turn each.
    materialization: Vec<MaterializationCoordinator>,
    /// The Composer submission whose User Turn is being accepted.
    submission: Option<SubmissionId>,
    /// The User Shell Calls in flight, which settle their own Tool Items.
    user_shells: UserShells,
    start_latch: bool,
    /// A User Shell Call ran to its end and the model has not yet answered it. A turn that ends
    /// meanwhile reads this back into the start latch, because a Recorded turn alone does not
    /// open it. A stop clears it: the user stopped the work.
    shell_answer_due: bool,
    /// The turn owes the user's queued messages an answer before it goes on (a `plan` approval
    /// request made while they waited), so it waits for any still loading.
    messages_first: bool,
    /// Why a settle that ends the turn records it: `Steering` unless a stop or failure is draining.
    interrupting: InterruptCause,
    /// The loop runs one Assignment of a Subagent: a stop ends it, so a User Turn queued behind
    /// the stop waits for the next Assignment instead of starting a call.
    delegated: bool,
    /// The turn is interrupted once its admitted tools settle: a response that overflowed its
    /// limits ended with calls still open.
    deferred_interrupt: bool,
}

impl Work {
    /// Work with nothing in flight; the start latch is open when `session` already has a User Turn (or
    /// a fresh assignment) to start.
    pub(super) fn new(scheduler: Scheduler, session: &Session) -> Self {
        Self {
            scheduler,
            materialization: Vec::new(),
            submission: None,
            user_shells: UserShells::default(),
            start_latch: has_user_turn_start(session),
            shell_answer_due: false,
            messages_first: false,
            interrupting: InterruptCause::Steering,
            delegated: session.delegation().is_some(),
            deferred_interrupt: false,
        }
    }

    // --- the start latch: five transitions ---

    /// Closed: nothing is waiting to start.
    pub(super) fn close(&mut self) {
        self.start_latch = false;
        self.shell_answer_due = false;
        self.messages_first = false;
    }

    /// The open turn takes the user's queued messages before its next call.
    pub(super) fn answer_messages_first(&mut self) {
        self.messages_first = true;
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
            || (self.shell_answer_due && session.has_recorded_shell_call());
        self.shell_answer_due = false;
    }

    /// Re-read from the Session: open when a User Turn is ready to start.
    pub(super) fn resync(&mut self, session: &Session) {
        self.start_latch = has_user_turn_start(session);
    }

    /// At a start: open for a turn a stop of Miso cut off that has nothing left to run.
    pub(super) fn continue_turn(&mut self, session: &Session) {
        self.open_if(session.has_assistant_continuation_ready());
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
    pub(super) fn reload_limits(&mut self, limits: &miso_core::config::ToolLimits) {
        self.scheduler.update_limits(limits);
    }

    // --- reading ---

    /// Whether the scheduler has nothing running or queued.
    pub(super) fn is_idle(&self) -> bool {
        self.scheduler.is_idle()
    }

    /// Whether the start latch is open, whatever the Session holds.
    pub(super) fn start_latched(&self) -> bool {
        self.start_latch
    }

    /// Whether the loop may start a provider call now.
    pub(super) fn may_start(&self, session: &Session) -> bool {
        self.has_something_to_send(session) && !self.holds_for_a_load(session)
    }

    /// Whether a call could start but for a message still loading. A running User Shell Call holds
    /// every fresh call, so a prompt typed meanwhile follows its output; a continuation still
    /// starts.
    fn has_something_to_send(&self, session: &Session) -> bool {
        self.start_latch
            && can_start_provider_call(session)
            && (session.has_assistant_continuation_ready() || !self.user_shells.is_running())
    }

    /// Whether a message or a Delegated Result waits for a message written before it that still
    /// loads, so that one call sends both, in order; or the open turn waits for a message it must
    /// answer first.
    fn holds_for_a_load(&self, session: &Session) -> bool {
        if self.messages_first
            && self
                .materialization
                .iter()
                .any(MaterializationCoordinator::is_loading)
        {
            return true;
        }
        let loads = |user: &UserTurn| {
            user.status() == UserTurnStatus::Materializing
                && self.materialization.iter().any(|coordinator| {
                    coordinator.turn_id() == user.id() && coordinator.is_loading()
                })
        };
        !session.has_active_assistant_turn()
            && session
                .turns()
                .iter()
                .skip_while(|turn| !turn.as_user().is_some_and(loads))
                .any(|turn| match &**turn {
                    Turn::User(user) => matches!(
                        user.status(),
                        UserTurnStatus::Ready
                            | UserTurnStatus::Submitting
                            | UserTurnStatus::Recorded
                    ),
                    Turn::DelegatedResult(result) => {
                        result.attribution().delivery != ResultDeliveryState::Accepted
                    }
                    Turn::Assistant(_) | Turn::DelegatedMessage(_) | Turn::Summary(_) => false,
                })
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

    pub(super) fn withdraw(&mut self, item_id: ItemId) {
        self.scheduler.cancel_item(item_id);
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
            AfterEvent::CloseAndDeferInterrupt => {
                self.close();
                self.deferred_interrupt = true;
            }
            AfterEvent::AfterInterrupt => self.after_interrupt(live.session()),
            AfterEvent::OpenIf(allow) => self.open_if(allow),
            AfterEvent::DrainThenFail(error) => {
                self.interrupting = InterruptCause::ProviderFailure;
                let drained = self.drain_provider_tools(live).await;
                self.interrupting = InterruptCause::Steering;
                drained?;
                live.change(|draft| {
                    draft.interrupt_assistant_turn(InterruptCause::ProviderFailure)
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
        self.open_if(live.change(|draft| draft.settle_turn(cause)).opens_latch());
    }

    /// A scheduler result settled calls the Session may still hold open (a call awaiting a tool
    /// response), so the last provider tool ending is what runs the interrupt a response that
    /// overflowed its limits deferred until its admitted calls had results. A User Shell Call may
    /// still run.
    pub(super) fn after_scheduler_event(&mut self, live: &mut LiveSession) {
        if !self.scheduler.has_provider_work() && std::mem::take(&mut self.deferred_interrupt) {
            live.change(|draft| self.interrupt(draft));
        }
    }

    /// A decision or an answer settled a call: the response is settled once no tool item is
    /// open, so run the deferred interrupt, or else continue the turn (see `settle_turn`).
    pub(super) fn after_decision(&mut self, live: &mut LiveSession) {
        let cause = self.interrupting;
        live.change(|draft| {
            if draft.session().has_open_tool_item() {
                return;
            }
            if std::mem::take(&mut self.deferred_interrupt) {
                self.interrupt(draft);
            } else {
                self.open_if(draft.settle_turn(cause).opens_latch());
            }
        });
    }

    /// A command arrived while idle with no work in flight: nothing is left for a deferred
    /// interrupt to wait on, so it is dropped.
    pub(super) fn after_idle_command(&mut self) {
        if self.is_idle() {
            self.deferred_interrupt = false;
        }
    }

    /// A provider call was requested: the interrupt a previous response deferred is moot, and must
    /// not end the turn while the stream is still opening.
    pub(super) fn call_requested(&mut self) {
        self.deferred_interrupt = false;
        self.messages_first = false;
    }

    /// Runs the interrupt a response that overflowed its tool call limit deferred.
    fn interrupt(&mut self, draft: &mut SessionDraft) {
        draft.interrupt_assistant_turn(InterruptCause::ProviderFailure);
        self.after_interrupt(draft.session());
    }

    /// Waits until the log holds that call `item_id` is Running, so that a restart cannot take
    /// it for one that never started and run it again. Waits on the loop: a Cancel taken meanwhile
    /// could not settle a Running call that never started. A failed write refuses the start and
    /// returns the result that fails the call.
    async fn refuse_unsaved(&mut self, live: &LiveSession, item_id: ItemId) -> Option<ToolResult> {
        // Boxed as `dyn` so that proving the loop's future `Send` stays within the compiler's
        // recursion limit.
        let saved: Pin<Box<dyn Future<Output = _> + Send + '_>> = Box::pin(live.last_saved());
        let error = saved.await.err()?;
        self.scheduler.reject_started(item_id);
        let failure = ToolError::failure(
            "log_write_failed",
            format!(
                "The tool did not run: {error}. Until this Session is closed in every Miso and \
                 opened again, only `read` and `skill` run."
            ),
        );
        Some(ToolResult::from_execution(Err(failure), false))
    }

    /// Settles one scheduler event into the Session.
    pub(super) async fn reduce(
        &mut self,
        live: &mut LiveSession,
        mut event: Option<SchedulerEvent>,
    ) -> Result<(), AgentError> {
        if let Some(shell_event) = event.take_if(|event| self.user_shells.owns(event)) {
            return self.reduce_user_shell(live, shell_event);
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
                    let Some(coordinator) = self
                        .materialization
                        .iter_mut()
                        .find(|coordinator| coordinator.loads(item_id))
                    else {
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
                            turn_id,
                            outcome,
                        )
                    })?;
                    self.resync(live.session());
                    // A command that ended while this turn held the next call is answered now.
                    self.open_if(self.shell_answer_due && live.session().has_recorded_shell_call());
                    // The held turn steers to the loaded message, or goes on if it was rejected.
                    if self.messages_first && live.session().has_assistant_continuation_ready() {
                        self.after_tool_response(live);
                    }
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
                if !live
                    .session()
                    .provider_tool_item(item_id)
                    .is_some_and(|tool| tool.kind().reruns())
                    && let Some(result) = self.refuse_unsaved(live, item_id).await
                {
                    return self.finish_call(live, item_id, result);
                }
                if !self.scheduler.acknowledge_started(item_id) {
                    return Err(AgentError::Other(
                        "scheduler could not acknowledge a started tool".to_string(),
                    ));
                }
                Ok(())
            }
            Some(SchedulerEvent::Finished {
                item_id, result, ..
            }) => self.finish_call(live, item_id, result),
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

    /// Settles a User Shell Call's event. A call that ran to its end asks the model to answer it;
    /// one the user stopped does not.
    fn reduce_user_shell(
        &mut self,
        live: &mut LiveSession,
        event: SchedulerEvent,
    ) -> Result<(), AgentError> {
        let ran_to_its_end = self.user_shells.reduce(live, &mut self.scheduler, event)?;
        self.open_if(ran_to_its_end);
        self.shell_answer_due |= ran_to_its_end;
        Ok(())
    }

    /// Settles a provider call with `result`, unless the Session no longer holds it open.
    fn finish_call(
        &mut self,
        live: &mut LiveSession,
        item_id: ItemId,
        mut result: ToolResult,
    ) -> Result<(), AgentError> {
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
                if result.status() == miso_core::tool::ToolStatus::Completed {
                    let replaced =
                        miso_core::todo::TodoUpdate::from_result(&result).and_then(|update| {
                            draft
                                .apply_decider(|s| s.replace_todos(update.todos))
                                .map_err(|error| error.request_message())
                        });
                    if let Err(message) = replaced {
                        result = miso_core::tool::ToolResult::from_execution(
                            Err(miso_core::tool::ToolError::failure(
                                "protocol_error",
                                message,
                            )),
                            true,
                        );
                    }
                }
                draft.apply_decider(|s| s.settle_provider_tool(item_id, result))?;
                let allow = draft.settle_turn(self.interrupting).opens_latch();
                draft.live_mut().prune_tool_progress(item_id);
                live.commit_or_report(draft);
                allow
            } else {
                let cause = self.interrupting;
                live.change(|draft| {
                    draft.apply_decider(|s| s.settle_provider_tool(item_id, result))?;
                    let allow = draft.settle_turn(cause).opens_latch();
                    draft.live_mut().prune_tool_progress(item_id);
                    Ok::<_, AgentError>(allow)
                })?
            };
            self.open_if(allow_continuation);
        }
        Ok(())
    }

    fn loader_of(&mut self, turn_id: TurnId) -> Option<&mut MaterializationCoordinator> {
        self.materialization
            .iter_mut()
            .find(|coordinator| coordinator.turn_id() == turn_id)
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
        let submission = self.submission.take();
        if !needs_preparation {
            // Text that joins a loading turn.
            if let Some(coordinator) = self.loader_of(turn_id) {
                coordinator.submission = submission.or(coordinator.submission);
            }
            if status == UserTurnStatus::Pending {
                live.change(|draft| draft.apply_decider(|s| s.mark_user_turn_ready(turn_id)))?;
            }
            self.resync(live.session());
            return Ok(());
        }
        if self.loader_of(turn_id).is_none() {
            self.materialization
                .retain(MaterializationCoordinator::is_loading);
            self.materialization
                .push(MaterializationCoordinator::new(turn_id));
        }
        let turn = live
            .session()
            .user_turn(turn_id)
            .ok_or_else(|| AgentError::Other("materializing user turn is missing".to_string()))?;
        let coordinator = self
            .materialization
            .iter_mut()
            .find(|coordinator| coordinator.turn_id() == turn_id)
            .expect("materialization coordinator was initialized");
        coordinator.submission = submission.or(coordinator.submission);
        let update = coordinator.prepare_with_catalog(
            turn,
            registry,
            &env.tool_limits,
            env.catalog.as_deref(),
        );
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

    // A failed provider stream must not cancel the next User Turn's file reads.
    async fn drain_provider_tools(&mut self, live: &mut LiveSession) -> Result<(), AgentError> {
        self.scheduler.cancel_provider_tools();
        while self.scheduler.has_provider_work() {
            let event = self.scheduler.next_event().await;
            self.reduce(live, event).await?;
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
