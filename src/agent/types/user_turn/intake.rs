use serde::Serialize;
use std::collections::HashSet;
use std::sync::Arc;

use super::{
    RestoredUserTurn, UserItem, UserMessage, UserTurn, UserTurnStatus, UserTurnUpdateError,
    is_user_context_result,
};
use crate::agent::types::{Session, ToolItem, Turn, TurnId};
use crate::identity::{Same, same_vec};

/// Which user turn, if any, is still open to receive further
/// `append_to_user_turn` calls. At most one turn is open at a time: the
/// pointer moves when a new turn is created or an existing one is
/// reopened (`Session::create_pending_user_turn`,
/// `Session::reopen_accumulation`), and it closes as a side effect of the
/// transition methods below rather than via a hand-written `= None` at each
/// call site. Runtime-only (`serde(skip)`): a freshly loaded session always
/// starts closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Accumulation {
    #[default]
    Closed,
    Open(TurnId),
}

impl Accumulation {
    fn turn_id(self) -> Option<TurnId> {
        match self {
            Accumulation::Closed => None,
            Accumulation::Open(id) => Some(id),
        }
    }

    fn is_open_for(self, id: TurnId) -> bool {
        self == Accumulation::Open(id)
    }

    /// Closes the accumulation, unconditionally.
    fn close(&mut self) {
        *self = Accumulation::Closed;
    }

    /// Closes the accumulation if it is currently open on `id`; a no-op
    /// otherwise.
    fn close_if(&mut self, id: TurnId) {
        if self.is_open_for(id) {
            self.close();
        }
    }

    /// Closes the accumulation if it is currently open on one of `ids`; a
    /// no-op otherwise.
    fn close_if_any(&mut self, ids: &[TurnId]) {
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
pub(in crate::agent::types) struct UserTurnIntake {
    #[serde(skip_serializing_if = "imbl::Vector::is_empty")]
    pending_restorations: imbl::Vector<RestoredUserTurn>,
    #[serde(skip)]
    accumulation: Accumulation,
}

impl UserTurnIntake {
    /// The intake of a stored Session: its restorations, accumulation closed.
    pub(in crate::agent::types) fn restored(
        pending_restorations: imbl::Vector<RestoredUserTurn>,
    ) -> Self {
        Self {
            pending_restorations,
            accumulation: Accumulation::Closed,
        }
    }

    pub(in crate::agent::types) fn pending_restorations(&self) -> &imbl::Vector<RestoredUserTurn> {
        &self.pending_restorations
    }

    fn restore(&mut self, restorations: impl IntoIterator<Item = RestoredUserTurn>) {
        self.pending_restorations.extend(restorations);
    }

    /// Drops the restorations for `turn_ids`; a no-op (no copy) when none matches.
    fn acknowledge(&mut self, turn_ids: &[TurnId]) {
        if self
            .pending_restorations
            .iter()
            .any(|turn| turn_ids.contains(&turn.turn_id))
        {
            self.pending_restorations
                .retain(|turn| !turn_ids.contains(&turn.turn_id));
        }
    }

    #[cfg(test)]
    pub(in crate::agent::types) fn restorations_mut_for_test(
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

    pub(crate) fn acknowledge_restorations(&mut self, turn_ids: &[TurnId]) {
        self.intake.acknowledge(turn_ids);
    }

    pub fn open_accumulation_turn_id(&self) -> Option<TurnId> {
        self.intake.accumulation.turn_id()
    }

    /// Reopens accumulation on an existing turn (e.g. a `Pending` turn found
    /// again after session restore, where the runtime-only pointer was
    /// reset). Session-internal turn creation opens accumulation itself; use
    /// this only to reopen a turn that already exists.
    pub(in crate::agent) fn reopen_accumulation(&mut self, turn_id: TurnId) {
        self.intake.accumulation = Accumulation::Open(turn_id);
    }

    pub fn pending_user_turn_id(&self) -> Option<TurnId> {
        self.turns.iter().find_map(|turn| {
            turn.as_user()
                .filter(|user| user.status() == UserTurnStatus::Pending)
                .map(UserTurn::id)
        })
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

    pub fn has_submitting_user_turn(&self) -> bool {
        self.turns.iter().any(|turn| {
            turn.as_user()
                .is_some_and(|user| user.status() == UserTurnStatus::Submitting)
        })
    }

    pub fn submitting_user_turn_ids(&self) -> Vec<TurnId> {
        self.user_turn_ids_at(&self.user_turn_indices_with(UserTurnStatus::Submitting))
    }

    /// Queues a new Pending user turn. A session holds at most one; callers
    /// wanting to add to it use `append_to_user_turn`.
    pub fn create_pending_user_turn(
        &mut self,
        message: UserMessage,
    ) -> Result<TurnId, UserTurnUpdateError> {
        if self.has_pending_user_turn() {
            return Err(UserTurnUpdateError::PendingUserTurnExists);
        }
        let user = UserTurn::pending(message);
        let id = user.id();
        self.turns.push_back(Arc::new(Turn::User(user)));
        self.intake.accumulation = Accumulation::Open(id);
        Ok(id)
    }

    pub fn append_to_user_turn(
        &mut self,
        turn_id: TurnId,
        message: UserMessage,
    ) -> Result<(), UserTurnUpdateError> {
        if !self.intake.accumulation.is_open_for(turn_id) {
            return Err(UserTurnUpdateError::ClosedUserTurn);
        }
        self.transition_user_turn(turn_id, |user| user.append(message))
    }

    pub fn start_user_turn_materialization(
        &mut self,
        turn_id: TurnId,
    ) -> Result<(), UserTurnUpdateError> {
        self.transition_user_turn(turn_id, UserTurn::start_materialization)
    }

    pub fn attach_user_turn_snapshots(
        &mut self,
        turn_id: TurnId,
        snapshots: Vec<ToolItem>,
    ) -> Result<(), UserTurnUpdateError> {
        if snapshots.is_empty() {
            return Err(UserTurnUpdateError::EmptySnapshotBatch);
        }
        if snapshots.iter().any(|tool| !is_user_context_result(tool)) {
            return Err(UserTurnUpdateError::InvalidUserSnapshot);
        }
        let mut call_ids = HashSet::new();
        if snapshots
            .iter()
            .map(|tool| tool.call_id())
            .any(|call_id| !call_ids.insert(call_id) || self.has_tool_call_id(call_id))
        {
            return Err(UserTurnUpdateError::InvalidUserSnapshot);
        }
        self.transition_user_turn(turn_id, |user| user.attach_snapshots(snapshots))
    }

    pub fn mark_user_turn_ready(&mut self, turn_id: TurnId) -> Result<(), UserTurnUpdateError> {
        self.transition_user_turn(turn_id, UserTurn::mark_ready)
    }

    pub fn reject_user_turn(
        &mut self,
        turn_id: TurnId,
    ) -> Result<Vec<UserItem>, UserTurnUpdateError> {
        let index = self.user_turn_index(turn_id)?;
        let restoration = self.turns[index]
            .as_user()
            .ok_or(UserTurnUpdateError::UnknownUserTurn)?
            .rejection()?;
        let Turn::User(user) = Arc::unwrap_or_clone(self.turns.remove(index)) else {
            unreachable!("user turn index must point to a user turn");
        };
        self.intake.accumulation.close_if(turn_id);
        self.intake.restore([restoration]);
        Ok(user.into_items())
    }

    pub fn select_ready_user_turns(&mut self) -> Vec<TurnId> {
        if self.has_submitting_user_turn() {
            return Vec::new();
        }
        let indices = self.user_turn_indices_with(UserTurnStatus::Ready);
        let selected = self.user_turn_ids_at(&indices);
        if self
            .transition_user_turns(&indices, UserTurn::submit)
            .is_err()
        {
            return Vec::new();
        }
        self.intake.accumulation.close_if_any(&selected);
        selected
    }

    pub fn mark_submitting_user_turns_done(
        &mut self,
        turn_ids: &[TurnId],
    ) -> Result<(), UserTurnUpdateError> {
        self.transition_submitting_batch(turn_ids, UserTurn::finish_submission)
    }

    pub fn revert_submitting_user_turns_to_ready(
        &mut self,
        turn_ids: &[TurnId],
    ) -> Result<(), UserTurnUpdateError> {
        self.transition_submitting_batch(turn_ids, UserTurn::revert_submission)
    }

    pub fn recover_submitting_user_turns(&mut self) {
        let indices = self.user_turn_indices_with(UserTurnStatus::Submitting);
        // Every turn picked is Submitting, so the transition cannot be refused.
        let _ = self.transition_user_turns(&indices, UserTurn::revert_submission);
        self.intake.accumulation.close();
    }

    pub(in crate::agent) fn recover_materializing_user_turns(&mut self) -> Vec<RestoredUserTurn> {
        let mut restored = Vec::new();
        for index in self
            .user_turn_indices_with(UserTurnStatus::Materializing)
            .into_iter()
            .rev()
        {
            let turn = self.turns.remove(index);
            restored.extend(
                turn.as_user()
                    .and_then(UserTurn::interrupted_materialization),
            );
        }
        restored.reverse();
        if !restored.is_empty() {
            self.intake.accumulation.close();
            self.intake.restore(restored.iter().cloned());
        }
        restored
    }

    /// The User Turn with `id`, if the Session has one.
    pub(in crate::agent) fn user_turn(&self, id: TurnId) -> Option<&UserTurn> {
        self.turns
            .iter()
            .find_map(|turn| turn.as_user().filter(|user| user.id() == id))
    }

    fn user_turn_index(&self, turn_id: TurnId) -> Result<usize, UserTurnUpdateError> {
        self.turns
            .iter()
            .position(|turn| turn.as_user().is_some_and(|user| user.id() == turn_id))
            .ok_or(UserTurnUpdateError::UnknownUserTurn)
    }

    fn user_turn_indices_with(&self, status: UserTurnStatus) -> Vec<usize> {
        self.turn_indices_where(|turn| turn.as_user().is_some_and(|user| user.status() == status))
    }

    fn user_turn_ids_at(&self, indices: &[usize]) -> Vec<TurnId> {
        indices
            .iter()
            .filter_map(|&index| self.turns.get(index)?.as_user().map(UserTurn::id))
            .collect()
    }

    /// Applies `transition` to the User Turn `turn_id` on a copy, swapped in only if it accepted.
    fn transition_user_turn(
        &mut self,
        turn_id: TurnId,
        transition: impl FnOnce(&mut UserTurn) -> Result<(), UserTurnUpdateError>,
    ) -> Result<(), UserTurnUpdateError> {
        let index = self.user_turn_index(turn_id)?;
        let mut user = self
            .turns
            .get(index)
            .and_then(|turn| turn.as_user())
            .cloned()
            .ok_or(UserTurnUpdateError::UnknownUserTurn)?;
        transition(&mut user)?;
        self.turns.set(index, Arc::new(Turn::User(user)));
        Ok(())
    }

    /// Applies `transition` to the User Turns at `indices`, all or none. Each is changed on a
    /// copy and swapped in only once every one accepted, so a refusal (or an empty `indices`)
    /// leaves every turn's `Arc` alone.
    fn transition_user_turns(
        &mut self,
        indices: &[usize],
        transition: impl Fn(&mut UserTurn) -> Result<(), UserTurnUpdateError>,
    ) -> Result<(), UserTurnUpdateError> {
        let mut next = Vec::with_capacity(indices.len());
        for &index in indices {
            let mut user = self
                .turns
                .get(index)
                .and_then(|turn| turn.as_user())
                .cloned()
                .ok_or(UserTurnUpdateError::UnknownUserTurn)?;
            transition(&mut user)?;
            next.push((index, user));
        }
        for (index, user) in next {
            self.turns.set(index, Arc::new(Turn::User(user)));
        }
        Ok(())
    }

    /// `turn_ids` must be exactly the caller's snapshot of
    /// `submitting_user_turn_ids()` at the moment `select_ready_user_turns`
    /// handed it out; that status is recomputed here from `self.turns`
    /// rather than cached, so a batch requested against stale state is
    /// rejected instead of silently transitioning the wrong turns.
    fn transition_submitting_batch(
        &mut self,
        turn_ids: &[TurnId],
        transition: impl Fn(&mut UserTurn) -> Result<(), UserTurnUpdateError>,
    ) -> Result<(), UserTurnUpdateError> {
        let indices = self.user_turn_indices_with(UserTurnStatus::Submitting);
        if turn_ids.is_empty() || self.user_turn_ids_at(&indices) != turn_ids {
            return Err(UserTurnUpdateError::InvalidUserTurnBatch);
        }
        self.transition_user_turns(&indices, transition)
    }
}
