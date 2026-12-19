use crate::agent::protocol::AgentError;
use crate::agent::types::event::SessionDraft;
use crate::agent::types::{InterruptCause, Session};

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
    pub(super) fn opens_latch(&self) -> bool {
        *self != Self::Waiting
    }
}

/// The one rule for what follows a settled call, read from Session state alone: a queued User
/// Turn (Ready or Recorded) interrupts the turn once no call is open, otherwise the turn continues
/// when its continuation is ready. Every settle path (a scheduler result, a decision, an answer, the end
/// of a response) goes through here.
/// The turn ends for `cause`: steering, unless a stop or failure is draining the calls.
pub(super) fn settle_turn(draft: &mut SessionDraft, cause: InterruptCause) -> Settled {
    let session = draft.session();
    if session.has_open_tool_item() {
        return Settled::Waiting;
    }
    if session.has_ready_user_turn() || session.has_recorded_user_turn() {
        super::assistant_turns::interrupt(draft, cause);
        Settled::Interrupted
    } else if session.has_assistant_continuation_ready() {
        Settled::Continue
    } else {
        Settled::Waiting
    }
}

/// A delegated child's first Assignment, which no turn has begun. A later Assignment opens
/// with its message; one that opens on a stopped Assignment's empty Session is not fresh.
pub(super) fn fresh_child_assignment(session: &Session) -> bool {
    session
        .delegation()
        .is_some_and(|metadata| !metadata.is_settled() && metadata.assignment_number() == 0)
        && session.turns().is_empty()
}

/// Puts the submitting User Turns back to Ready, after a call that never accepted them.
pub(super) fn revert_submitting_user_turns(draft: &mut SessionDraft) -> Result<(), AgentError> {
    draft
        .apply_decider(|s| s.revert_submitting_user_turns_to_ready(&s.submitting_user_turn_ids()))
        .map_err(AgentError::from)
}
