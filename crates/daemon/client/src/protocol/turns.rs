//! `turns`: part of one Session of the open root, the root's or a Subagent's.

use super::message::Snapshot;
use miso_core::session_log::Seq;
use miso_core::types::{Session, Turn, TurnId};
use serde::{Deserialize, Serialize};
use std::ops::Range;
use std::sync::Arc;
use uuid::Uuid;

/// Which turns are asked for: at most `n` of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TurnRange {
    First {
        n: usize,
    },
    /// Also starts the updates of a running Session.
    Last {
        n: usize,
    },
    /// Those just before `turn`, without it.
    Before {
        n: usize,
        turn: TurnId,
    },
    /// Those just after `turn`, without it.
    After {
        n: usize,
        turn: TurnId,
    },
    /// `turn` and its neighbours, as many on each side as there are to share.
    Around {
        n: usize,
        turn: TurnId,
    },
}

impl TurnRange {
    /// Where these are in `turns`; `None` when the turn named is not one of them.
    fn of(self, turns: &[TurnId]) -> Option<Range<usize>> {
        let len = turns.len();
        let at = |turn| turns.iter().position(|known| *known == turn);
        Some(match self {
            Self::First { n } => 0..n.min(len),
            Self::Last { n } => len.saturating_sub(n)..len,
            Self::Before { n, turn } => {
                let end = at(turn)?;
                end.saturating_sub(n)..end
            }
            Self::After { n, turn } => {
                let start = at(turn)? + 1;
                start..start.saturating_add(n).min(len)
            }
            Self::Around { n, turn } => {
                let start = at(turn)?.saturating_sub(n.saturating_sub(1) / 2);
                let end = start.saturating_add(n).min(len);
                end.saturating_sub(n)..end
            }
        })
    }
}

/// `session_id` names the open root or one of its Subagents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnsParams {
    pub session_id: Uuid,
    pub range: TurnRange,
}

/// The turns asked for, in order, and the Session they are of.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurnsReply {
    pub turns: Vec<Arc<Turn>>,
    /// Whether the Session has turns before the first of these.
    pub more_before: bool,
    /// Whether it has turns after the last of these.
    pub more_after: bool,
    /// The Session with no turns as of `seq`, and its live state. It lists no Subagents.
    pub state: Box<Snapshot>,
}

impl TurnsReply {
    /// The turns `range` asks of `session`, as of `seq`; `None` when it names a turn the Session
    /// does not have.
    pub fn of(seq: Seq, session: &Session, range: TurnRange) -> Option<Self> {
        let ids: Vec<TurnId> = session.turns().iter().map(|turn| turn.id()).collect();
        let found = range.of(&ids)?;
        Some(Self {
            more_before: found.start > 0,
            more_after: found.end < ids.len(),
            turns: found
                .filter_map(|at| session.turns().get(at).cloned())
                .collect(),
            state: Box::new(Snapshot::of(seq, session.without_turns(), Vec::new())),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_form_gives_the_right_turns_and_says_whether_more_exist() {
        let ids: Vec<TurnId> = (0..5).map(|_| Uuid::new_v4()).collect();
        let at = |range: TurnRange| range.of(&ids).map(|found| (found.start, found.end));
        let turn = |i: usize| ids[i];

        assert_eq!(at(TurnRange::First { n: 2 }), Some((0, 2)));
        assert_eq!(at(TurnRange::Last { n: 2 }), Some((3, 5)));
        assert_eq!(at(TurnRange::Last { n: 9 }), Some((0, 5)));
        assert_eq!(
            at(TurnRange::Before {
                n: 2,
                turn: turn(3)
            }),
            Some((1, 3))
        );
        assert_eq!(
            at(TurnRange::Before {
                n: 2,
                turn: turn(0)
            }),
            Some((0, 0))
        );
        assert_eq!(
            at(TurnRange::After {
                n: 2,
                turn: turn(1)
            }),
            Some((2, 4))
        );
        assert_eq!(
            at(TurnRange::After {
                n: 2,
                turn: turn(4)
            }),
            Some((5, 5))
        );
        assert_eq!(
            at(TurnRange::Around {
                n: 3,
                turn: turn(2)
            }),
            Some((1, 4))
        );
        assert_eq!(
            at(TurnRange::Around {
                n: 3,
                turn: turn(0)
            }),
            Some((0, 3))
        );
        assert_eq!(
            at(TurnRange::Around {
                n: 3,
                turn: turn(4)
            }),
            Some((2, 5))
        );
        let unknown = Uuid::new_v4();
        assert_eq!(
            at(TurnRange::Around {
                n: 3,
                turn: unknown
            }),
            None
        );
    }
}
