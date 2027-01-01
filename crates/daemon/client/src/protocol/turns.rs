//! `turns`: part of one Session of the open root, the root's or a Subagent's.

use super::error::{RpcError, ServerError};
use super::message::{ServerMessage, ServerResult, Snapshot};
use miso_core::protocol::RequestId;
use miso_core::session_log::Seq;
use miso_core::types::{PageTurn, Session, Turn, TurnHeader, TurnId};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use std::collections::VecDeque;
use std::num::NonZeroUsize;
use std::ops::{Deref, Range};
use std::sync::Arc;
use uuid::Uuid;

/// The most turns one request gets, whatever its `n`.
const MAX_TURNS: usize = 100;

/// A reply takes no more turns than fit in this, though it always holds one.
const SOFT_REPLY_BYTES: usize = 1 << 20;

/// What a whole turn takes on the line besides its own JSON.
const WHOLE_WRAPPER: usize = r#"{"Whole":}"#.len();

/// Which turns are asked for: at most `n` of them, and at most `MAX_TURNS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TurnRange {
    First {
        n: NonZeroUsize,
    },
    /// Also starts the updates of a running Session.
    Last {
        n: NonZeroUsize,
    },
    /// Those just before `turn`, without it.
    Before {
        n: NonZeroUsize,
        turn: TurnId,
    },
    /// Those just after `turn`, without it.
    After {
        n: NonZeroUsize,
        turn: TurnId,
    },
    /// `turn` and its neighbours, as many on each side as there are to share.
    Around {
        n: NonZeroUsize,
        turn: TurnId,
    },
}

impl TurnRange {
    /// Where these are in `turns`, and the place among them nearest to what was asked for;
    /// `None` when the turn named is not one of them.
    fn of(self, turns: &[TurnId]) -> Option<(Range<usize>, usize)> {
        let len = turns.len();
        let at = |turn| turns.iter().position(|known| *known == turn);
        let capped = |n: NonZeroUsize| n.get().min(MAX_TURNS);
        Some(match self {
            Self::First { n } => (0..capped(n).min(len), 0),
            Self::Last { n } => (len.saturating_sub(capped(n))..len, len.saturating_sub(1)),
            Self::Before { n, turn } => {
                let end = at(turn)?;
                (end.saturating_sub(capped(n))..end, end.saturating_sub(1))
            }
            Self::After { n, turn } => {
                let start = at(turn)? + 1;
                (start..(start + capped(n)).min(len), start)
            }
            Self::Around { n, turn } => {
                let n = capped(n);
                let named = at(turn)?;
                let end = (named.saturating_sub((n - 1) / 2) + n).min(len);
                (end.saturating_sub(n)..end, named)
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

/// A turn of a reply: whole, or the marker of one that cannot fit in one line, which has its
/// header when that fits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ReplyTurn {
    Whole(WholeTurn),
    TooLarge {
        id: TurnId,
        header: Option<Box<TurnHeader>>,
    },
}

impl ReplyTurn {
    pub fn id(&self) -> TurnId {
        match self {
            Self::Whole(turn) => turn.id(),
            Self::TooLarge { id, .. } => *id,
        }
    }

    pub fn whole(&self) -> Option<&Turn> {
        match self {
            Self::Whole(turn) => Some(turn),
            Self::TooLarge { .. } => None,
        }
    }
}

impl From<ReplyTurn> for PageTurn {
    fn from(turn: ReplyTurn) -> Self {
        match turn {
            ReplyTurn::Whole(turn) => Self::Whole(turn.turn),
            ReplyTurn::TooLarge { id, header } => Self::Oversized { id, header },
        }
    }
}

/// A turn, and from the Daemon the JSON it was measured as, which is what is written: a turn is
/// encoded once.
#[derive(Debug, Clone)]
pub struct WholeTurn {
    turn: Arc<Turn>,
    json: Option<Box<RawValue>>,
}

impl Deref for WholeTurn {
    type Target = Turn;

    fn deref(&self) -> &Turn {
        &self.turn
    }
}

impl PartialEq for WholeTurn {
    fn eq(&self, other: &Self) -> bool {
        self.turn == other.turn
    }
}

impl Serialize for WholeTurn {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match &self.json {
            Some(json) => json.serialize(serializer),
            None => self.turn.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for WholeTurn {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self {
            turn: Deserialize::deserialize(deserializer)?,
            json: None,
        })
    }
}

/// The turns asked for, in order, and the Session they are of.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurnsReply {
    pub turns: Vec<ReplyTurn>,
    /// Whether the Session has turns before the first of these.
    pub more_before: bool,
    /// Whether it has turns after the last of these.
    pub more_after: bool,
    /// The Session with no turns as of `seq`, and its live state. It lists no Subagents.
    pub state: Box<Snapshot>,
}

impl TurnsReply {
    /// The turns `range` asks of `session`, as of `seq`, in a reply to request `id` that fits in
    /// a line of `max_line` bytes. It takes turns outwards from the place asked for until about
    /// `SOFT_REPLY_BYTES`, but always one, and a turn that cannot fit in the line is a marker.
    pub fn of(
        id: RequestId,
        seq: Seq,
        session: &Session,
        range: TurnRange,
        max_line: usize,
    ) -> Result<Self, RpcError> {
        let ids: Vec<TurnId> = session.turns().iter().map(|turn| turn.id()).collect();
        let (found, nearest) = range.of(&ids).ok_or_else(|| {
            RpcError::Server(ServerError::UnknownTurn {
                message: "the Session has no such turn".into(),
            })
        })?;
        let mut reply = Self {
            turns: Vec::new(),
            more_before: false,
            more_after: false,
            state: Box::new(Snapshot::of(seq, session.without_turns(), Vec::new())),
        };
        // The line with no turns, and with both flags `false`, their longer value.
        let empty = ServerMessage::ok(id, ServerResult::Turns(Box::new(reply.clone())));
        let rest = encoded_len(&empty)?;
        let encode = |at: usize| -> Result<(ReplyTurn, usize), RpcError> {
            let turn = Arc::clone(&session.turns()[at]);
            let json = serde_json::value::to_raw_value(&*turn).map_err(unencodable)?;
            let len = WHOLE_WRAPPER + json.get().len();
            if rest + len <= max_line {
                let json = Some(json);
                return Ok((ReplyTurn::Whole(WholeTurn { turn, json }), len));
            }
            let header = Some(Box::new(TurnHeader::from(&*turn)));
            let mut marker = ReplyTurn::TooLarge {
                id: turn.id(),
                header,
            };
            let mut len = encoded_len(&marker)?;
            if rest + len > max_line {
                marker = ReplyTurn::TooLarge {
                    id: turn.id(),
                    header: None,
                };
                len = encoded_len(&marker)?;
            }
            Ok((marker, len))
        };

        let mut turns = VecDeque::new();
        let mut length = rest;
        let mut sent = found.clone();
        if !found.is_empty() {
            let (turn, len) = encode(nearest)?;
            turns.push_back(turn);
            length += len;
            sent = nearest..nearest + 1;
        }
        // Only when the state alone is near the line limit.
        if length > max_line {
            return Err(RpcError::Server(ServerError::Io {
                message: "the Session's state is over the line limit".into(),
            }));
        }
        let cap = SOFT_REPLY_BYTES.min(max_line);
        // One turn on each side in turn, until neither side has one that fits.
        let mut before = found.start..sent.start;
        let mut after = sent.end..found.end;
        loop {
            let held = turns.len();
            if let Some(at) = before.next_back() {
                let (turn, len) = encode(at)?;
                // One more for the comma.
                if length + len < cap {
                    turns.push_front(turn);
                    length += len + 1;
                    sent.start = at;
                } else {
                    before = 0..0;
                }
            }
            if let Some(at) = after.next() {
                let (turn, len) = encode(at)?;
                if length + len < cap {
                    turns.push_back(turn);
                    length += len + 1;
                    sent.end = at + 1;
                } else {
                    after = 0..0;
                }
            }
            if turns.len() == held {
                break;
            }
        }
        reply.more_before = sent.start > 0;
        reply.more_after = sent.end < ids.len();
        reply.turns = turns.into();
        Ok(reply)
    }
}

/// How many bytes `value` is on the line.
fn encoded_len(value: &impl Serialize) -> Result<usize, RpcError> {
    serde_json::to_vec(value)
        .map(|line| line.len())
        .map_err(unencodable)
}

fn unencodable(error: serde_json::Error) -> RpcError {
    RpcError::Server(ServerError::Io {
        message: format!("the reply could not be encoded: {error}"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(n: usize) -> NonZeroUsize {
        NonZeroUsize::new(n).unwrap()
    }

    #[test]
    fn each_form_gives_the_right_turns_and_says_whether_more_exist() {
        let ids: Vec<TurnId> = (0..5).map(|_| Uuid::new_v4()).collect();
        let at = |range: TurnRange| range.of(&ids).map(|(found, _)| (found.start, found.end));
        let turn = |i: usize| ids[i];

        assert_eq!(at(TurnRange::First { n: n(2) }), Some((0, 2)));
        assert_eq!(at(TurnRange::Last { n: n(2) }), Some((3, 5)));
        assert_eq!(at(TurnRange::Last { n: n(9) }), Some((0, 5)));
        assert_eq!(
            at(TurnRange::Before {
                n: n(2),
                turn: turn(3)
            }),
            Some((1, 3))
        );
        assert_eq!(
            at(TurnRange::Before {
                n: n(2),
                turn: turn(0)
            }),
            Some((0, 0))
        );
        assert_eq!(
            at(TurnRange::After {
                n: n(2),
                turn: turn(1)
            }),
            Some((2, 4))
        );
        assert_eq!(
            at(TurnRange::After {
                n: n(2),
                turn: turn(4)
            }),
            Some((5, 5))
        );
        assert_eq!(
            at(TurnRange::Around {
                n: n(3),
                turn: turn(2)
            }),
            Some((1, 4))
        );
        assert_eq!(
            at(TurnRange::Around {
                n: n(3),
                turn: turn(0)
            }),
            Some((0, 3))
        );
        assert_eq!(
            at(TurnRange::Around {
                n: n(3),
                turn: turn(4)
            }),
            Some((2, 5))
        );
        let many: Vec<TurnId> = (0..MAX_TURNS + 5).map(|_| Uuid::new_v4()).collect();
        let (capped, _) = TurnRange::Last { n: n(usize::MAX) }.of(&many).unwrap();
        assert_eq!(capped, 5..many.len());

        let unknown = Uuid::new_v4();
        assert_eq!(
            at(TurnRange::Around {
                n: n(3),
                turn: unknown
            }),
            None
        );
    }
}
