//! Whose work the root is doing: this run's, or someone else's. Pure, and read from the Sessions
//! alone, so an update and a fresh Snapshot are judged by the same rule.
//!
//! The Protocol does not say what started an Assistant Turn. It is what was taken up since the
//! Assistant Turn before it, which `Ownership` remembers.

use std::collections::HashSet;

use miso_client::{Replicas, Work};
use miso_core::types::{ResultDeliveryState, Session, Turn, TurnId, UserTurnStatus};

/// `miso-core` names no type for a Session's id, which is a UUID like a turn's.
pub(crate) type SessionId = TurnId;

/// Where this run's prompt stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Standing {
    /// Not taken up, and nobody else's turn is open.
    Queued,
    /// Taken up: everything the root runs is this run's.
    Ours,
    /// The root works for someone else, which is final.
    TakenOver { prompt_taken_up: bool },
}

pub(crate) struct Ownership {
    standing: Standing,
    /// The last Assistant Turn that was judged.
    last: Option<TurnId>,
    /// What had been taken up when that turn was first seen.
    taken: HashSet<TurnId>,
    /// The Subagents unfinished since before the prompt was taken up, which are not this run's.
    older: HashSet<SessionId>,
}

impl Ownership {
    /// For a prompt not sent yet, to a root that is not busy.
    pub(crate) fn before_prompt(replicas: &Replicas) -> Self {
        let root = replicas.root();
        Self {
            standing: Standing::Queued,
            last: assistants(root).next(),
            taken: taken_up(root).map(Turn::id).collect(),
            older: HashSet::new(),
        }
    }

    pub(crate) fn standing(&self) -> Standing {
        self.standing
    }

    /// A fresh Snapshot matched the prompt to several User Turns. Any of them could be ours.
    pub(crate) fn ambiguous_prompt(&mut self) {
        self.standing = Standing::TakenOver {
            prompt_taken_up: false,
        };
    }

    pub(crate) fn older_subagents(&self) -> &HashSet<SessionId> {
        &self.older
    }

    /// Judges the Sessions as they are now. `prompt` is the User Turn that holds this run's
    /// prompt, once there is one.
    pub(crate) fn update(&mut self, replicas: &Replicas, prompt: Option<TurnId>) {
        if matches!(self.standing, Standing::TakenOver { .. }) {
            return;
        }
        let root = replicas.root();
        let prompt_taken_up = taken_up(root).any(|turn| Some(turn.id()) == prompt);
        let taken_over = if prompt_taken_up {
            self.started_by_others(root, prompt)
        } else {
            root.has_active_assistant_turn()
        };
        let running = replicas
            .subagents()
            .filter(|child| matches!(child.work, Work::Running))
            .map(|child| child.id)
            .collect();
        // At take-up only those seen before it are older: a fresh Snapshot can show the prompt taken
        // up together with the Subagents it started. One that ended and runs again has a new
        // Assignment, which came after the prompt.
        self.older = if prompt_taken_up {
            &self.older & &running
        } else {
            running
        };
        let last = assistants(root).next();
        if last != self.last {
            self.last = last;
            self.taken = taken_up(root).map(Turn::id).collect();
        }
        self.standing = if taken_over {
            Standing::TakenOver { prompt_taken_up }
        } else if prompt_taken_up {
            Standing::Ours
        } else {
            Standing::Queued
        };
    }

    /// Whether the last Assistant Turn is new and only other people's User Turns started it, or
    /// may have: when several are new, as after a lag, it is unclear which took up what.
    fn started_by_others(&self, root: &Session, prompt: Option<TurnId>) -> bool {
        let new = assistants(root)
            .take_while(|id| Some(*id) != self.last)
            .count();
        let started_by = || taken_up(root).filter(|turn| !self.taken.contains(&turn.id()));
        let is_theirs = |turn: &Turn| turn.as_user().is_some() && Some(turn.id()) != prompt;
        new > 0 && started_by().any(is_theirs) && (new > 1 || started_by().all(is_theirs))
    }
}

/// The Assistant Turns of `root`, the latest first.
fn assistants(root: &Session) -> impl Iterator<Item = TurnId> {
    root.turns()
        .iter()
        .rev()
        .filter(|turn| turn.as_assistant().is_some())
        .map(|turn| turn.id())
}

/// The turns the loop has taken up that can start an Assistant Turn. A Delegated Result that only
/// goes along with a prompt cannot.
fn taken_up(root: &Session) -> impl Iterator<Item = &Turn> {
    root.turns()
        .iter()
        .map(|turn| &**turn)
        .filter(|turn| match turn {
            Turn::User(user) => matches!(
                user.status(),
                UserTurnStatus::Submitting | UserTurnStatus::Done
            ),
            Turn::DelegatedResult(result) => {
                let result = result.attribution();
                result.outcome.delivers_without_prompt()
                    && result.delivery != ResultDeliveryState::Pending
            }
            Turn::Assistant(_) | Turn::DelegatedMessage(_) | Turn::Summary(_) => false,
        })
}

#[cfg(test)]
mod tests {
    use miso_client::Snapshot;
    use miso_core::types::event::SessionDraft;
    use miso_core::types::{
        AssignmentProvenance, DelegatedAssignment, DelegationMetadata, RunOutcome, UserMessage,
    };

    use super::*;

    fn replicas(draft: &SessionDraft) -> Replicas {
        Replicas::new(Snapshot::of(0, draft.session().clone(), Vec::new()))
    }

    fn queue(draft: &mut SessionDraft, text: &str) -> TurnId {
        let turn = draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new(text)))
            .unwrap();
        draft
            .apply_decider(|s| s.mark_user_turn_ready(turn))
            .unwrap();
        turn
    }

    /// The loop takes up all that is queued, and the reply starts.
    fn start(draft: &mut SessionDraft) {
        draft.apply_certain_decider(|s| s.select_ready_user_turns());
        draft.apply_certain_decider(|s| s.select_child_results(s.has_submitting_user_turn()));
        draft
            .accept_submitting_turn_on_first_provider_event()
            .unwrap();
    }

    fn finish(draft: &mut SessionDraft) {
        draft
            .apply_decider(Session::finalize_assistant_turn)
            .unwrap();
    }

    fn import_result(draft: &mut SessionDraft, outcome: RunOutcome) {
        let assignment = DelegatedAssignment {
            provenance: AssignmentProvenance::DelegatingAssistant,
            text: "look".into(),
        };
        let mut child = SessionDraft::new(Session::delegated(
            Default::default(),
            DelegationMetadata::new(
                draft.session().id(),
                "spawn".into(),
                "general".into(),
                None,
                assignment,
                "general".into(),
            ),
        ));
        child
            .apply_decider(|s| s.settle_delegation(outcome))
            .unwrap();
        draft.apply_certain_decider(|s| s.import_child_result(child.session()));
    }

    /// A prompt that was taken up alone and answered, as an attached run saw it.
    fn answered() -> (SessionDraft, Ownership, TurnId) {
        let mut draft = SessionDraft::new(Session::default());
        let mut ownership = Ownership::before_prompt(&replicas(&draft));
        let ours = queue(&mut draft, "ours");
        ownership.update(&replicas(&draft), Some(ours));
        assert_eq!(ownership.standing(), Standing::Queued);
        start(&mut draft);
        ownership.update(&replicas(&draft), Some(ours));
        assert_eq!(ownership.standing(), Standing::Ours);
        finish(&mut draft);
        (draft, ownership, ours)
    }

    const TAKEN_OVER: Standing = Standing::TakenOver {
        prompt_taken_up: true,
    };

    #[test]
    fn a_result_shared_with_another_clients_prompt_keeps_the_turn_unless_it_needed_the_prompt() {
        let completed = RunOutcome::Completed {
            response: "quiet".into(),
        };
        for (outcome, expected) in [
            (completed, Standing::Ours),
            (
                RunOutcome::Cancelled {
                    incomplete_response: String::new(),
                },
                TAKEN_OVER,
            ),
        ] {
            let (mut draft, mut ownership, ours) = answered();
            import_result(&mut draft, outcome);
            queue(&mut draft, "theirs");
            start(&mut draft);
            ownership.update(&replicas(&draft), Some(ours));
            assert_eq!(ownership.standing(), expected);
        }
    }

    #[test]
    fn a_snapshot_that_leaves_unclear_who_started_the_turn_is_a_takeover() {
        let (mut draft, mut ownership, ours) = answered();
        // Two turns were missed, and either may have taken up the other Client's prompt.
        let completed = RunOutcome::Completed {
            response: "quiet".into(),
        };
        queue(&mut draft, "theirs");
        start(&mut draft);
        finish(&mut draft);
        import_result(&mut draft, completed);
        start(&mut draft);
        ownership.update(&replicas(&draft), Some(ours));
        assert_eq!(ownership.standing(), TAKEN_OVER);
    }

    #[test]
    fn a_missed_turn_that_ended_before_the_prompt_is_taken_up_is_no_takeover() {
        let mut draft = SessionDraft::new(Session::default());
        let mut ownership = Ownership::before_prompt(&replicas(&draft));
        queue(&mut draft, "theirs");
        start(&mut draft);
        finish(&mut draft);
        let ours = queue(&mut draft, "ours");
        ownership.update(&replicas(&draft), Some(ours));
        assert_eq!(ownership.standing(), Standing::Queued);
        start(&mut draft);
        ownership.update(&replicas(&draft), Some(ours));
        assert_eq!(ownership.standing(), Standing::Ours);
    }
}
