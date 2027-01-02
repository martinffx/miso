//! A Session of which only the latest turns are held, while the older ones are still on their way
//! from `turns` replies, and the oversized-turn marker such a reply holds for a turn that cannot
//! fit in a line.
//!
//! Only the turns of such a part are kept right: each reply brings the Session's state as of the
//! line it was read at.

use std::collections::HashSet;
use std::sync::Arc;

use chrono::DateTime;

use super::event::{ApplyError, LiveDelta, SessionEvent, is_logged};
use super::{Session, SummaryTurn, Turn, TurnHeader, TurnId, Turns};

/// A turn of a `turns` reply as a Session holds it.
#[derive(Debug, Clone)]
pub enum PageTurn {
    Whole(Arc<Turn>),
    /// A turn over the line limit: its header when that fits, so that its status is known.
    Oversized {
        id: TurnId,
        header: Option<Box<TurnHeader>>,
    },
}

impl PageTurn {
    pub fn id(&self) -> TurnId {
        match self {
            Self::Whole(turn) => turn.id(),
            Self::Oversized { id, .. } => *id,
        }
    }
}

impl Session {
    /// Whether turn `id` stands here as a marker: too large to be sent, so it holds no content.
    pub fn is_oversized(&self, id: TurnId) -> bool {
        self.oversized.contains(&id)
    }

    /// This Session, the state a reply carries, with the turns of that reply (`page`) among those
    /// of `held`, after its first `at`. One held too is replaced by the reply's, which is where the
    /// Daemon has it.
    pub fn with_page(mut self, page: Vec<PageTurn>, held: Option<&Session>, at: usize) -> Session {
        let paged: HashSet<TurnId> = page.iter().map(PageTurn::id).collect();
        self.turns = imbl::Vector::new();
        self.oversized = imbl::OrdSet::new();
        let keep = |session: &mut Session, held: &Session, turn: &Arc<Turn>| {
            if !paged.contains(&turn.id()) {
                if held.oversized.contains(&turn.id()) {
                    session.oversized.insert(turn.id());
                }
                session.turns.push_back(Arc::clone(turn));
            }
        };
        if let Some(held) = held {
            for turn in held.turns.iter().take(at) {
                keep(&mut self, held, turn);
            }
        }
        for turn in page {
            let turn = match turn {
                PageTurn::Whole(turn) => turn,
                PageTurn::Oversized { id, header } => {
                    self.oversized.insert(id);
                    // With not even a header, a turn nothing reads anything from.
                    Arc::new(header.map_or_else(
                        || {
                            Turn::Summary(SummaryTurn {
                                id,
                                started_at: DateTime::UNIX_EPOCH,
                                ended_at: DateTime::UNIX_EPOCH,
                                summary: String::new(),
                            })
                        },
                        |header| header.into_new_turn(),
                    ))
                }
            };
            self.turns.push_back(turn);
        }
        if let Some(held) = held {
            for turn in held.turns.iter().skip(at) {
                keep(&mut self, held, turn);
            }
        }
        self
    }

    /// This Session's state with `turns` in place of its own, `oversized` saying which of them
    /// are markers.
    pub(super) fn with_turns(mut self, turns: Turns, oversized: impl Fn(TurnId) -> bool) -> Self {
        let ids = turns.iter().map(|turn| turn.id());
        self.oversized = ids.filter(|id| oversized(*id)).collect();
        self.turns = turns;
        self
    }

    /// `fold` for a part: a change to a turn that is not held is left to the reply that brings
    /// it, and so is anything that is not about turns.
    pub fn fold_part(&self, event: &SessionEvent) -> Result<Session, ApplyError> {
        let held = |id: TurnId| self.turns.iter().any(|turn| turn.id() == id);
        match event {
            SessionEvent::TurnUpserted { turn, after } => {
                if held(turn.id()) || after.is_some_and(held) {
                    self.fold(event)
                } else if self.turns.front().is_some_and(|first| !is_logged(first)) {
                    // A new turn goes past a turn that is not logged yet, as one at the front.
                    self.fold(&SessionEvent::TurnUpserted {
                        turn: turn.clone(),
                        after: None,
                    })
                } else {
                    Ok(self.clone())
                }
            }
            SessionEvent::ItemUpserted { turn_id, .. } | SessionEvent::TurnRemoved { turn_id } => {
                if held(*turn_id) {
                    self.fold(event)
                } else {
                    Ok(self.clone())
                }
            }
            SessionEvent::Created { .. }
            | SessionEvent::SessionSet(_)
            | SessionEvent::UsageRecorded { .. }
            | SessionEvent::UsageAbsorbed { .. }
            | SessionEvent::Rejected { .. } => Ok(self.clone()),
        }
    }

    /// `stream` for a part: a delta for a turn or item that is not held is dropped.
    pub fn stream_part(&self, delta: &LiveDelta) -> Result<Session, ApplyError> {
        match self.stream(delta) {
            Err(
                ApplyError::NoStreamingTurn
                | ApplyError::UnknownItem(_)
                | ApplyError::TurnExists(_),
            ) => Ok(self.clone()),
            streamed => streamed,
        }
    }
}
