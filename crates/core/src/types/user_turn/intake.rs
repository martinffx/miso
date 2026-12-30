//! The Session's User Turn methods (intake, submission, materialization, recovery) beside
//! `UserTurnIntake`. A child of `user_turn` so the `UserTurn` transitions stay private.

use serde::Serialize;

use super::{RestoredUserTurn, UserTurn, UserTurnStatus};
use crate::identity::{Same, same_vec};
use crate::types::{Session, TurnId};

/// Which user turn, if any, is still open to receive further
/// `append_to_user_turn` calls. At most one turn is open at a time: the
/// pointer moves when a new turn is created or an existing one is
/// reopened (`Session::create_pending_user_turn`,
/// `Session::reopen_accumulation`), and it closes as a side effect of the
/// accumulation each decider returns rather than via a hand-written `= None` at each
/// call site. Runtime-only (`serde(skip)`): a freshly loaded session always
/// starts closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Accumulation {
    #[default]
    Closed,
    Open(TurnId),
}

impl Accumulation {
    pub(in crate::types) fn turn_id(self) -> Option<TurnId> {
        match self {
            Accumulation::Closed => None,
            Accumulation::Open(id) => Some(id),
        }
    }

    pub(in crate::types) fn is_open_for(self, id: TurnId) -> bool {
        self == Accumulation::Open(id)
    }

    /// Closes the accumulation, unconditionally.
    pub(in crate::types) fn close(&mut self) {
        *self = Accumulation::Closed;
    }

    /// Closes the accumulation if it is currently open on `id`; a no-op
    /// otherwise.
    pub(in crate::types) fn close_if(&mut self, id: TurnId) {
        if self.is_open_for(id) {
            self.close();
        }
    }

    /// Closes the accumulation if it is currently open on one of `ids`; a
    /// no-op otherwise.
    pub(in crate::types) fn close_if_any(&mut self, ids: &[TurnId]) {
        if let Accumulation::Open(id) = *self
            && ids.contains(&id)
        {
            self.close();
        }
    }
}

/// The Session's bookkeeping around its User Turns: which turn is open to `append`
/// (`Accumulation`) and the Pending Restorations awaiting UI acknowledgment. One value with a
/// `Same` of its own, so the Session compares it as a unit. Only the restorations are durable
/// (flattened into the Session record under their own name); accumulation is runtime-only.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub(in crate::types) struct UserTurnIntake {
    #[serde(skip_serializing_if = "imbl::Vector::is_empty")]
    pub(in crate::types) pending_restorations: imbl::Vector<RestoredUserTurn>,
    #[serde(skip)]
    pub(in crate::types) accumulation: Accumulation,
}

impl UserTurnIntake {
    /// The intake of a stored Session: its restorations, accumulation closed.
    pub(in crate::types) fn restored(pending_restorations: imbl::Vector<RestoredUserTurn>) -> Self {
        Self {
            pending_restorations,
            accumulation: Accumulation::Closed,
        }
    }

    pub(in crate::types) fn pending_restorations(&self) -> &imbl::Vector<RestoredUserTurn> {
        &self.pending_restorations
    }

    #[cfg(test)]
    pub(in crate::types) fn restorations_mut_for_test(
        &mut self,
    ) -> &mut imbl::Vector<RestoredUserTurn> {
        &mut self.pending_restorations
    }
}

impl Same for UserTurnIntake {
    fn same(&self, other: &Self) -> bool {
        let UserTurnIntake {
            pending_restorations,
            accumulation,
        } = self;
        let UserTurnIntake {
            pending_restorations: other_pending_restorations,
            accumulation: other_accumulation,
        } = other;
        accumulation == other_accumulation
            && same_vec(pending_restorations, other_pending_restorations)
    }
}

impl Session {
    pub fn pending_restorations(&self) -> &imbl::Vector<RestoredUserTurn> {
        self.intake.pending_restorations()
    }

    pub fn open_accumulation_turn_id(&self) -> Option<TurnId> {
        self.intake.accumulation.turn_id()
    }

    pub fn pending_user_turn_id(&self) -> Option<TurnId> {
        self.turns.iter().find_map(|turn| {
            turn.as_user()
                .filter(|user| user.status() == UserTurnStatus::Pending)
                .map(UserTurn::id)
        })
    }

    /// The User Turns still reading their File References or Skill, oldest first. A running User
    /// Shell Call is not one: nothing joins it.
    pub fn materializing_user_turn_ids(&self) -> Vec<TurnId> {
        self.turns
            .iter()
            .filter_map(|turn| turn.as_user())
            .filter(|user| user.is_reading_files())
            .map(UserTurn::id)
            .collect()
    }

    /// The last User Turn, when it is still reading its File References or Skill: a message that
    /// loads can join it without going ahead of another.
    pub fn joinable_materializing_turn_id(&self) -> Option<TurnId> {
        self.turns
            .iter()
            .rev()
            .find_map(|turn| turn.as_user())
            .filter(|user| user.is_reading_files())
            .map(UserTurn::id)
    }

    pub fn has_pending_user_turn(&self) -> bool {
        self.pending_user_turn_id().is_some()
    }

    pub fn has_ready_user_turn(&self) -> bool {
        self.turns.iter().any(|turn| {
            turn.as_user()
                .is_some_and(|user| user.status() == UserTurnStatus::Ready)
        })
    }

    /// Whether a User Turn has not been answered yet, wherever it sits: one queued before the
    /// current Assignment began and left by a stop belongs to the next one.
    pub fn has_unanswered_user_turn(&self) -> bool {
        self.turns.iter().any(|turn| {
            turn.as_user()
                .is_some_and(|user| user.status() != UserTurnStatus::Done)
        })
    }

    /// Whether a Recorded User Shell Call waits for a call to take it. A cancelled Approved Plan
    /// is Recorded too and does not count: it starts no call and ends no Assistant Turn.
    pub fn has_recorded_user_turn(&self) -> bool {
        self.turns.iter().any(|turn| {
            turn.as_user().is_some_and(|user| {
                user.status() == UserTurnStatus::Recorded && !user.holds_approved_plan()
            })
        })
    }

    pub fn has_submitting_user_turn(&self) -> bool {
        self.turns.iter().any(|turn| {
            turn.as_user()
                .is_some_and(|user| user.status() == UserTurnStatus::Submitting)
        })
    }

    pub fn submitting_user_turn_ids(&self) -> Vec<TurnId> {
        self.turns
            .iter()
            .filter_map(|turn| turn.as_user())
            .filter(|user| user.status() == UserTurnStatus::Submitting)
            .map(UserTurn::id)
            .collect()
    }

    /// The User Turn with `id`, if the Session has one.
    pub fn user_turn(&self, id: TurnId) -> Option<&UserTurn> {
        self.turns
            .iter()
            .find_map(|turn| turn.as_user().filter(|user| user.id() == id))
    }
}
