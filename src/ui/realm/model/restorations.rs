//! Restored user turns on their way back to the Composer.
//!
//! The Model offers each published list, takes what is new when the Composer is free, and then
//! acknowledges it to the Agent. Turns are keyed by
//! turn id, so a skipped or repeated version neither loses nor duplicates them.

use std::collections::HashSet;

use uuid::Uuid;

use crate::agent::types::{RestoredUserTurn, TurnId};

#[derive(Default)]
pub(super) struct Restorations {
    buffered: Vec<(Uuid, Vec<RestoredUserTurn>)>,
    inserted: HashSet<(Uuid, TurnId)>,
}

/// What `take` handed out: the text to put in the Composer and the turn ids to acknowledge.
pub(super) struct Taken {
    /// The restored text, in order.
    pub(super) text: Vec<String>,
    /// The turn ids to acknowledge to the Agent, by Session.
    pub(super) acknowledgements: Vec<(Uuid, Vec<TurnId>)>,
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
        for (session_id, turns) in &batches {
            for turn in turns {
                if self.inserted.insert((*session_id, turn.turn_id)) {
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
        Taken {
            text,
            acknowledgements,
        }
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
        assert_eq!(taken.acknowledgements, [(session, vec![a.turn_id])]);
    }

    #[test]
    fn the_same_turn_id_in_another_session_is_new() {
        let mut restorations = Restorations::default();
        let a = turn("a");
        assert!(restorations.offer(Uuid::new_v4(), std::slice::from_ref(&a)));
        assert!(restorations.offer(Uuid::new_v4(), std::slice::from_ref(&a)));
    }

    #[test]
    fn a_take_with_nothing_new_has_no_text_and_nothing_to_acknowledge() {
        let mut restorations = Restorations::default();
        let (session, a) = (Uuid::new_v4(), turn("a"));
        restorations.offer(session, std::slice::from_ref(&a));
        let first = restorations.take();
        assert_eq!(first.acknowledgements, [(session, vec![a.turn_id])]);
        assert!(!restorations.offer(session, std::slice::from_ref(&a)));
        let taken = restorations.take();
        assert!(taken.text.is_empty());
        assert!(taken.acknowledgements.is_empty());
    }
}
