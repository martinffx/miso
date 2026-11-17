//! Restored user turns on their way back to the Composer.
//!
//! The Model offers each published list, takes what is new when the Composer is free, and then
//! either marks it done (acknowledging it to the Agent) or undoes the take. Turns are keyed by
//! turn id, so a skipped or repeated version neither loses nor duplicates them.

use std::collections::HashSet;

use uuid::Uuid;

use crate::agent::types::{RestoredUserTurn, TurnId};

#[derive(Default)]
pub(super) struct Restorations {
    buffered: Vec<(Uuid, Vec<RestoredUserTurn>)>,
    inserted: HashSet<(Uuid, TurnId)>,
}

/// What `take` handed out: the text to put in the Composer and the batches behind it.
pub(super) struct Taken {
    /// The restored text, in order.
    pub(super) text: Vec<String>,
    batches: Vec<(Uuid, Vec<RestoredUserTurn>)>,
    #[cfg_attr(not(test), expect(dead_code, reason = "only `undo` reads it"))]
    newly_inserted: Vec<(Uuid, TurnId)>,
}

impl Restorations {
    /// Buffers the turns neither buffered nor inserted yet. Returns whether any were new.
    pub(super) fn offer<'a>(
        &mut self,
        session_id: Uuid,
        turns: impl IntoIterator<Item = &'a RestoredUserTurn>,
    ) -> bool {
        let fresh: Vec<RestoredUserTurn> = turns
            .into_iter()
            .filter(|turn| {
                !self.inserted.contains(&(session_id, turn.turn_id))
                    && !self.buffered.iter().any(|(id, buffered)| {
                        *id == session_id
                            && buffered.iter().any(|other| other.turn_id == turn.turn_id)
                    })
            })
            .cloned()
            .collect();
        let any = !fresh.is_empty();
        if any {
            self.buffered.push((session_id, fresh));
        }
        any
    }

    /// Empties the buffer, marking each turn inserted once.
    pub(super) fn take(&mut self) -> Taken {
        let batches = std::mem::take(&mut self.buffered);
        let mut text = Vec::new();
        let mut newly_inserted = Vec::new();
        for (session_id, turns) in &batches {
            for turn in turns {
                if self.inserted.insert((*session_id, turn.turn_id)) {
                    newly_inserted.push((*session_id, turn.turn_id));
                    text.extend(turn.items.iter().cloned());
                }
            }
        }
        Taken {
            text,
            batches,
            newly_inserted,
        }
    }

    /// The Composer refused the text: the turns are buffered again and not inserted. The typed
    /// Composer handle never refuses, so only the tests reach this.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "the Composer handle never refuses")
    )]
    pub(super) fn undo(&mut self, taken: Taken) {
        for key in taken.newly_inserted {
            self.inserted.remove(&key);
        }
        self.buffered = taken.batches;
    }

    /// The turn ids to acknowledge to the Agent, by Session.
    pub(super) fn done(taken: Taken) -> Vec<(Uuid, Vec<TurnId>)> {
        taken
            .batches
            .into_iter()
            .map(|(session_id, turns)| {
                (session_id, turns.iter().map(|turn| turn.turn_id).collect())
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(text: &str) -> RestoredUserTurn {
        RestoredUserTurn {
            turn_id: TurnId::new_v4(),
            items: vec![text.to_string()],
        }
    }

    #[test]
    fn a_turn_is_offered_once_while_buffered_and_after_insertion() {
        let mut restorations = Restorations::default();
        let (session, a) = (Uuid::new_v4(), turn("a"));
        assert!(restorations.offer(session, std::slice::from_ref(&a)));
        assert!(!restorations.offer(session, std::slice::from_ref(&a)));
        let taken = restorations.take();
        assert_eq!(taken.text, ["a"]);
        assert!(!restorations.offer(session, std::slice::from_ref(&a)));
        assert_eq!(Restorations::done(taken), [(session, vec![a.turn_id])]);
    }

    #[test]
    fn the_same_turn_id_in_another_session_is_new() {
        let mut restorations = Restorations::default();
        let a = turn("a");
        assert!(restorations.offer(Uuid::new_v4(), std::slice::from_ref(&a)));
        assert!(restorations.offer(Uuid::new_v4(), std::slice::from_ref(&a)));
    }

    #[test]
    fn undo_buffers_the_turns_again_for_the_next_take() {
        let mut restorations = Restorations::default();
        let (session, a) = (Uuid::new_v4(), turn("a"));
        restorations.offer(session, std::slice::from_ref(&a));
        let taken = restorations.take();
        restorations.undo(taken);
        let again = restorations.take();
        assert_eq!(again.text, ["a"]);
        assert_eq!(Restorations::done(again), [(session, vec![a.turn_id])]);
    }

    #[test]
    fn a_take_with_nothing_new_has_no_text_and_nothing_to_acknowledge() {
        let mut restorations = Restorations::default();
        let (session, a) = (Uuid::new_v4(), turn("a"));
        restorations.offer(session, std::slice::from_ref(&a));
        let first = restorations.take();
        assert_eq!(Restorations::done(first), [(session, vec![a.turn_id])]);
        assert!(!restorations.offer(session, std::slice::from_ref(&a)));
        let taken = restorations.take();
        assert!(taken.text.is_empty());
        assert!(Restorations::done(taken).is_empty());
    }
}
