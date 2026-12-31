//! How Work stops: what each kind of stop drains and recovers, and the save that goes before a
//! stop the user asked for.

use super::Work;
use crate::agent_loop::provider_call::CallStage;
use crate::materialization::MaterializationCoordinator;
use miso_core::protocol::AgentError;
use miso_core::types::event::SessionDraft;
use miso_core::types::{Continuation, InterruptCause, Session, TurnId, UserTurnStatus};
use miso_session::LiveSession;
use std::pin::Pin;

/// Saves that the user stopped the work and waits until that is on disk, so that it goes before
/// anything is ended: a restart meanwhile finishes the stop instead of continuing the work. A
/// failed write is reported and the stop goes on.
///
/// Boxed as `dyn` for the same reason as the wait before a tool starts.
pub(in crate::agent_loop) fn log_stop(
    live: &mut LiveSession,
) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
    Box::pin(async move {
        if live.session().continuation() == Continuation::Stopped {
            return;
        }
        let saved = match live.commit_stop() {
            Ok(()) => live.last_saved().await,
            Err(error) => Err(error),
        };
        if let Err(error) = saved {
            live.report_write_failure(&error);
        }
    })
}

/// Where a loop stops its work, and so which recovery follows the drain.
pub(in crate::agent_loop) enum StopPoint {
    /// Cancel in `stage`. The idle stage drains only if a turn, a read or a User Shell Call is in
    /// flight, or a call that could start is held.
    Cancel(CallStage),
    /// The user sends the queued messages now: the turn is interrupted as by steering, and the
    /// queued User Turns start the next call. Nothing is restored to the Composer, so the caller
    /// takes this only with a Ready User Turn and none loading or being sent.
    SendQueued,
    /// The loop was told to end. Durable Materializing text is kept for activation recovery. An
    /// unattended root close is not a stop.
    Shutdown,
}

fn recover_startup_gap_user_turn(draft: &mut SessionDraft) -> Result<(), AgentError> {
    draft.apply_certain_decider(Session::revert_child_results);
    if draft.session().has_submitting_user_turn() {
        draft.apply_decider(Session::revert_all_submitting_user_turns_to_ready)?;
    }
    Ok(())
}

/// Ends the turn a stopped stream left behind: recovers a submitting User Turn that no assistant
/// turn has taken up, otherwise interrupts the assistant turn for `cause`.
fn recover_or_interrupt(live: &mut LiveSession, cause: InterruptCause) -> Result<(), AgentError> {
    if live.session().has_submitting_user_turn() && !live.session().has_active_assistant_turn() {
        live.change(recover_startup_gap_user_turn)?;
    } else {
        live.change(|draft| draft.interrupt_assistant_turn(cause));
    }
    Ok(())
}

/// Removes the User Turns a Cancel stopped before the model's first event, and a materialization
/// cancelled with them, and queues their text for the Composer: one Session update.
fn restore_unsent_user_turns(
    live: &mut LiveSession,
    materialization: &mut Vec<MaterializationCoordinator>,
) -> Result<(), AgentError> {
    materialization.clear();
    live.change(|draft| {
        draft.apply_certain_decider(Session::restore_unsent_user_turns);
        Ok(())
    })
}

impl Work {
    /// Whether a Cancel in `stage` ends work of this loop: what the Session shows, a call whose
    /// stream is starting, or one the loop holds. Subagents are not counted.
    pub(in crate::agent_loop) fn stops_something(
        &self,
        session: &Session,
        stage: CallStage,
    ) -> bool {
        session.has_own_work_to_stop()
            || matches!(stage, CallStage::Starting { .. })
            || self.has_something_to_send(session)
    }

    // --- stopping ---

    /// A cancelled User Turn load: a root's keeps its text (the turn is removed and restored to
    /// the Composer); a Subagent's stays queued as a Materializing turn for its next Assignment
    /// to load and send. In-flight reads are discarded: once the coordinators are taken, `drain`
    /// cancels them and their `Finished` events are dropped. Returns whether a turn was still
    /// Materializing.
    fn restore_cancelled_materialization(
        &mut self,
        live: &mut LiveSession,
    ) -> Result<bool, AgentError> {
        let loading: Vec<TurnId> = std::mem::take(&mut self.materialization)
            .iter()
            .map(MaterializationCoordinator::turn_id)
            .filter(|turn_id| {
                live.session()
                    .user_turn(*turn_id)
                    .is_some_and(|user| user.status() == UserTurnStatus::Materializing)
            })
            .collect();
        if !self.delegated {
            for turn_id in &loading {
                live.change(|draft| draft.apply_decider(|s| s.reject_user_turn(*turn_id)))?;
            }
        }
        Ok(!loading.is_empty())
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
    /// cancelled materialization (the cancels, not `Shutdown`, which keeps the durable text),
    /// drains the scheduler, and recovers or interrupts the turn. The caller stops its
    /// `ProviderCall` (`ProviderCall::stop`) before calling this, so no startup or stream
    /// outlives the stop.
    pub(in crate::agent_loop) async fn stop(
        &mut self,
        live: &mut LiveSession,
        at: StopPoint,
    ) -> Result<(), AgentError> {
        // Read before the revert: a Delegated Result delivery the model has not answered.
        let delivering = live.session().has_submitting_child_results();
        live.change(|draft| draft.apply_certain_decider(Session::revert_child_results));
        self.shell_answer_due = false;
        self.deferred_interrupt = false;
        // Shutdown is a crash to the Daemon; sending queued messages is steering, not a user
        // stop; every other stop is the user's.
        let cause = match at {
            StopPoint::Shutdown => InterruptCause::Restart,
            StopPoint::Cancel(_) => InterruptCause::UserStop,
            StopPoint::SendQueued => InterruptCause::Steering,
        };
        let cancelled = matches!(at, StopPoint::Cancel(_));
        match at {
            StopPoint::Cancel(CallStage::Starting {
                continuation_start: false,
            }) => {
                self.restore_unsent_messages(live)?;
                self.drain_for(live, cause).await?;
                live.change(|draft| draft.interrupt_assistant_turn(cause));
                self.close();
            }
            StopPoint::Cancel(CallStage::Starting {
                continuation_start: true,
            }) => {
                // Stop a loading turn: see `restore_cancelled_materialization`.
                self.restore_cancelled_materialization(live)?;
                self.drain_for(live, cause).await?;
                live.change(|draft| draft.interrupt_assistant_turn(cause));
                self.after_interrupt(live.session());
            }
            // The loop holds a call that could start, until a config save settles or an earlier
            // message has loaded: stopped like one whose stream is starting.
            StopPoint::Cancel(CallStage::Idle)
                if !live.session().has_active_assistant_turn()
                    && (self.has_something_to_send(live.session())
                        || self.holds_for_a_load(live.session())) =>
            {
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
                    live.change(|draft| draft.interrupt_assistant_turn(cause));
                    self.after_interrupt(live.session());
                }
            }
            StopPoint::Cancel(CallStage::Streaming) => {
                if (delivering || live.session().has_submitting_user_turn())
                    && !live.session().has_active_assistant_turn()
                {
                    // No event arrived, so no Assistant Turn took the call up.
                    self.restore_unsent_messages(live)?;
                    self.drain_for(live, cause).await?;
                    self.close();
                } else {
                    // Stop a loading turn: see `restore_cancelled_materialization`.
                    self.restore_cancelled_materialization(live)?;
                    self.drain_for(live, cause).await?;
                    live.change(|draft| draft.interrupt_assistant_turn(cause));
                    self.after_interrupt(live.session());
                }
            }
            StopPoint::SendQueued => {
                self.drain_for(live, cause).await?;
                live.change(|draft| draft.interrupt_assistant_turn(cause));
                self.after_interrupt(live.session());
            }
            StopPoint::Shutdown => {
                self.drain_for(live, cause).await?;
                recover_or_interrupt(live, cause)?;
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
        // Boxed as `dyn` for the same reason as the wait before a tool starts.
        let draining: Pin<Box<dyn Future<Output = _> + Send + '_>> = Box::pin(self.drain(live));
        let drained = draining.await;
        self.interrupting = InterruptCause::Steering;
        drained
    }

    /// Cancels everything and settles every event the scheduler still delivers. Runs to the end
    /// even if an event fails, and returns the first failure.
    pub(in crate::agent_loop) async fn drain(
        &mut self,
        live: &mut LiveSession,
    ) -> Result<(), AgentError> {
        // Detach before draining: a completed read may still have an undelivered result.
        // Switch and shutdown retain durable Materializing text for activation recovery.
        self.materialization.clear();
        self.scheduler.cancel();
        let mut first_error = None;
        while !self.scheduler.is_idle() {
            let event = self.scheduler.next_event().await;
            if let Err(err) = self.reduce(live, event).await {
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
}
