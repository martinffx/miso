//! The Agent Store's restorations slice: restored user turns offered by the published Sessions,
//! buffered while a submission awaits and taken once for the Composer.

use super::{AgentStore, awaiting};
use crate::agent::protocol::Command;
use crate::agent::types::{RestoredUserTurn, TurnId};
use std::collections::HashSet;
use uuid::Uuid;

/// Restored user turns offered by the published Sessions: buffered until no submission is
/// awaiting, then taken once. Turns are keyed by Session and turn id, so a skipped or repeated
/// version neither loses nor duplicates them.
#[derive(Debug, Clone, Default)]
pub(super) struct Restorations {
    buffered: Vec<(Uuid, Vec<RestoredUserTurn>)>,
    inserted: HashSet<(Uuid, TurnId)>,
}

/// What `take_restorations` handed out: the text to put in the Composer and the turn ids to
/// acknowledge to the Agent.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct TakenRestorations {
    /// The restored text, in order.
    pub(crate) text: Vec<String>,
    /// The turn ids to acknowledge, by Session.
    pub(crate) acknowledgements: Vec<(Uuid, Vec<TurnId>)>,
}

impl AgentStore {
    /// Tells the Agent the restored text of `turn_ids` is in the Composer.
    pub(crate) fn ack_restoration(&mut self, session_id: Uuid, turn_ids: Vec<TurnId>) -> bool {
        self.dispatch(Command::AcknowledgeRestoration {
            session_id,
            turn_ids,
        })
    }

    /// Buffers the restored turns of `session_id` that are neither buffered nor inserted yet.
    /// Returns whether any were new.
    pub(crate) fn offer_restorations<'a>(
        &mut self,
        session_id: Uuid,
        turns: impl IntoIterator<Item = &'a RestoredUserTurn>,
    ) -> bool {
        let restorations = &mut self.state.restorations;
        let fresh: Vec<RestoredUserTurn> = turns
            .into_iter()
            .filter(|turn| {
                !restorations.inserted.contains(&(session_id, turn.turn_id))
                    && !restorations.buffered.iter().any(|(id, buffered)| {
                        *id == session_id
                            && buffered.iter().any(|other| other.turn_id == turn.turn_id)
                    })
            })
            .cloned()
            .collect();
        let any = !fresh.is_empty();
        if any {
            restorations.buffered.push((session_id, fresh));
        }
        any
    }

    /// Empties the buffer, marking each turn inserted once. Nothing is taken while a submission
    /// is awaiting: the buffered turns land after its settle.
    pub(crate) fn take_restorations(&mut self) -> TakenRestorations {
        if awaiting(&self.state).is_some() {
            return TakenRestorations::default();
        }
        let restorations = &mut self.state.restorations;
        let batches = std::mem::take(&mut restorations.buffered);
        let mut text = Vec::new();
        for (session_id, turns) in &batches {
            for turn in turns {
                if restorations.inserted.insert((*session_id, turn.turn_id)) {
                    text.extend(turn.items.iter().cloned());
                }
            }
        }
        let acknowledgements = batches
            .into_iter()
            .map(|(session_id, turns)| {
                (session_id, turns.iter().map(|turn| turn.turn_id).collect())
            })
            .collect();
        TakenRestorations {
            text,
            acknowledgements,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::realm::types::SubmissionSource as AwaitingSource;

    fn restored(text: &str) -> RestoredUserTurn {
        RestoredUserTurn {
            turn_id: TurnId::new_v4(),
            items: vec![text.to_string()],
        }
    }

    #[test]
    fn a_restoration_is_inserted_once() {
        let mut store = AgentStore::detached();
        let (session, a) = (Uuid::new_v4(), restored("a"));
        assert!(store.offer_restorations(session, std::slice::from_ref(&a)));
        assert!(!store.offer_restorations(session, std::slice::from_ref(&a)));
        let taken = store.take_restorations();
        assert_eq!(taken.text, ["a"]);
        assert_eq!(taken.acknowledgements, [(session, vec![a.turn_id])]);
        assert!(!store.offer_restorations(session, std::slice::from_ref(&a)));
        assert_eq!(store.take_restorations(), TakenRestorations::default());
    }

    #[test]
    fn the_same_turn_id_in_another_session_is_new() {
        let mut store = AgentStore::detached();
        let a = restored("a");
        assert!(store.offer_restorations(Uuid::new_v4(), std::slice::from_ref(&a)));
        assert!(store.offer_restorations(Uuid::new_v4(), std::slice::from_ref(&a)));
    }

    #[test]
    fn restorations_are_held_while_a_submission_awaits_and_taken_after() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut store = AgentStore::detached().with_sink(tx);
        let (session, a) = (Uuid::new_v4(), restored("a"));
        let id = store
            .submit("hi".into(), AwaitingSource::Picker)
            .expect("the Agent is there");
        assert!(store.offer_restorations(session, std::slice::from_ref(&a)));

        assert_eq!(store.take_restorations(), TakenRestorations::default());
        store.settle(id);
        assert_eq!(store.take_restorations().text, ["a"]);
    }

    #[test]
    fn batches_buffered_across_a_wait_come_out_oldest_first() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut store = AgentStore::detached().with_sink(tx);
        let (session, a, b) = (Uuid::new_v4(), restored("a"), restored("b"));
        let id = store
            .submit("hi".into(), AwaitingSource::Picker)
            .expect("the Agent is there");
        assert!(store.offer_restorations(session, std::slice::from_ref(&a)));
        store.settle(id);
        assert!(store.offer_restorations(session, std::slice::from_ref(&b)));

        let taken = store.take_restorations();

        assert_eq!(taken.text, ["a", "b"]);
        assert_eq!(taken.acknowledgements.len(), 2);
    }
}
