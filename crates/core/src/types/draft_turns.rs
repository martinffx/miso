//! The assistant-turn steps a `SessionDraft` takes: starting, interrupting, settling a response's
//! calls and accepting a submission when a provider call first answers.

use super::event::SessionDraft;
use super::{InterruptCause, Session};
use crate::protocol::AgentError;

/// What the loop does once the calls of a response have all settled.
#[derive(Debug, PartialEq, Eq)]
pub enum Settled {
    /// A call is still open, or nothing is ready to continue.
    Waiting,
    /// Steering (a queued User Turn or a Delegated Result) ended the turn, so the loop may start
    /// its call.
    Interrupted,
    /// Every call has a result and the turn can continue.
    Continue,
}

impl Settled {
    /// True when the loop may start its next provider call.
    pub fn opens_latch(&self) -> bool {
        *self != Self::Waiting
    }
}

impl SessionDraft {
    /// Starts a Streaming assistant turn; the delta is applied in memory and published with the
    /// draft's commit.
    pub fn start_assistant_turn(&mut self) -> Result<(), AgentError> {
        let delta = self
            .session()
            .start_assistant_turn()
            .map_err(AgentError::from)?;
        self.stream(&delta)
            .map_err(|error| AgentError::Other(format!("assistant turn update failed: {error}")))
    }

    /// Interrupts the active assistant turn, if any, for `cause`.
    pub fn interrupt_assistant_turn(&mut self, cause: InterruptCause) {
        self.apply_certain_decider(|s| s.interrupt_assistant_turn(cause));
    }

    /// The one rule for what follows a settled call, read from Session state alone: a queued User
    /// Turn (Ready, or Recorded with a User Shell Call) or a Pending Delegated Result interrupts the turn once no call is
    /// open, otherwise the turn continues when its continuation is ready. Every settle path (a
    /// scheduler result, a decision, an answer, the end of a response) goes through here. The turn
    /// ends for `cause`: steering, unless a stop or failure is draining the calls.
    ///
    /// A result steers only a turn whose response is complete and that is not being drained. The
    /// results are selected in the same change, so no publish shows the turn cut with nothing on
    /// its way.
    pub fn settle_turn(&mut self, cause: InterruptCause) -> Settled {
        let session = self.session();
        if session.has_open_tool_item() {
            return Settled::Waiting;
        }
        let result_steers = cause == InterruptCause::Steering
            && session.awaiting_assistant_turn().is_some()
            && session.has_pending_child_results();
        if session.has_ready_user_turn() || session.has_recorded_shell_call() || result_steers {
            self.interrupt_assistant_turn(cause);
            if result_steers {
                self.apply_certain_decider(Session::select_child_results);
            }
            Settled::Interrupted
        } else if session.has_assistant_continuation_ready() {
            Settled::Continue
        } else {
            Settled::Waiting
        }
    }

    /// Accepts the submitting User Turn (and child results) on a provider's first event, starting
    /// the assistant turn they open.
    pub fn accept_submitting_turn_on_first_provider_event(&mut self) -> Result<(), AgentError> {
        let accepted_child_results = self.apply_certain_decider(Session::accept_child_results);
        let session = self.session();
        if session.has_fresh_child_assignment()
            || (accepted_child_results && !session.has_active_assistant_turn())
        {
            self.start_assistant_turn()?;
        }
        let session = self.session();
        if session.has_submitting_user_turn()
            && (!session.has_active_assistant_turn() || accepted_child_results)
        {
            self.apply_decider(|s| {
                s.mark_submitting_user_turns_done(&s.submitting_user_turn_ids())
            })?;
            if !self.session().has_active_assistant_turn() {
                self.start_assistant_turn()?;
            }
        }
        Ok(())
    }
}
