//! Find over a Session Log: one pass, a line at a time. Of each turn and Item only its id and
//! the count of its matches are kept, so a search holds one line of the log, and a few bytes for
//! each turn and Item of the Session, never its text.

use super::{LogError, LogLine, Seq};
use crate::session_store::SessionStore;
use miso_core::find::{Found, HeaderMatches, ItemMatches, Pattern, Query, TurnMatches};
use miso_core::types::TurnId;
use miso_core::types::event::SessionEvent;
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use uuid::Uuid;

impl SessionStore {
    /// Searches the log of root `root`'s Session `session_id`, its own or a Subagent's, without
    /// its lock. `None` once `cancelled` says so, which is asked before each line. An `Io` error
    /// of kind `NotFound` when there is no log. Blocks: call it on the blocking pool.
    pub fn find(
        &self,
        root: Uuid,
        session_id: Uuid,
        query: &Query,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Option<Found>, LogError> {
        let path = if session_id == root {
            self.log_path(root)
        } else {
            self.child_log_path(root, session_id)
        };
        find(&path, query, cancelled)
    }
}

/// What one line does to the turns, without its text.
enum Change {
    Created(Vec<TurnMatches>),
    Turn {
        id: TurnId,
        after: Option<TurnId>,
        /// The turn as this header starts it, if it is new.
        new: TurnMatches,
        header: HeaderMatches,
    },
    Item {
        turn_id: TurnId,
        after: Option<TurnId>,
        item: ItemMatches,
    },
    Removed(TurnId),
}

impl Change {
    fn of(event: &SessionEvent, pattern: &Pattern) -> Option<Self> {
        Some(match event {
            SessionEvent::Created { session, .. } => Self::Created(
                session
                    .turns()
                    .iter()
                    .map(|turn| TurnMatches::of(turn, pattern))
                    .collect(),
            ),
            SessionEvent::TurnUpserted { turn, after } => Self::Turn {
                id: turn.id(),
                after: *after,
                new: TurnMatches::new(turn, pattern),
                header: HeaderMatches::of(turn, pattern),
            },
            SessionEvent::ItemUpserted {
                turn_id,
                after,
                item,
            } => Self::Item {
                turn_id: *turn_id,
                after: *after,
                item: ItemMatches::of(item, pattern),
            },
            SessionEvent::TurnRemoved { turn_id } => Self::Removed(*turn_id),
            SessionEvent::SessionSet(_)
            | SessionEvent::UsageRecorded { .. }
            | SessionEvent::UsageAbsorbed { .. }
            | SessionEvent::Rejected { .. } => return None,
        })
    }

    /// Applies it to `turns`, placing what is new as a replay does.
    fn apply(self, turns: &mut Vec<TurnMatches>) {
        let place = |turns: &[TurnMatches], id| turns.iter().rposition(|turn| turn.id() == id);
        match self {
            Self::Created(created) => *turns = created,
            Self::Turn {
                id,
                after,
                new,
                header,
            } => match place(turns, id) {
                Some(at) => turns[at].set_header(header),
                None => {
                    let at = after.map_or(0, |after| {
                        place(turns, after).map_or(turns.len(), |held| held + 1)
                    });
                    turns.insert(at, new);
                }
            },
            Self::Item {
                turn_id,
                after,
                item,
            } => {
                if let Some(at) = place(turns, turn_id) {
                    turns[at].put_item(after, item);
                }
            }
            Self::Removed(id) => turns.retain(|turn| turn.id() != id),
        }
    }
}

/// As a replay does, it ignores an unfinished last line or commit.
fn find(
    path: &Path,
    query: &Query,
    cancelled: &dyn Fn() -> bool,
) -> Result<Option<Found>, LogError> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let mut reader = BufReader::new(file);
    let pattern = Pattern::new(query);
    let mut line = Vec::new();
    let mut turns = Vec::new();
    // The changes of the commit being read.
    let mut commit = Vec::new();
    for number in 1.. {
        if cancelled() {
            return Ok(None);
        }
        line.clear();
        reader.read_until(b'\n', &mut line)?;
        let Some(text) = line.strip_suffix(b"\n") else {
            break;
        };
        let parsed: LogLine = serde_json::from_slice(text).map_err(|error| LogError::Corrupt {
            line: number,
            reason: error.to_string(),
        })?;
        if parsed.seq != number as Seq {
            return Err(LogError::Gap {
                expected: number as Seq,
                found: parsed.seq,
            });
        }
        commit.extend(Change::of(&parsed.event, &pattern));
        if parsed.end {
            for change in commit.drain(..) {
                change.apply(&mut turns);
            }
        }
    }
    Ok(Some(Found::of(turns.iter().map(|turn| (turn.id(), turn)))))
}

#[cfg(test)]
#[path = "find_tests.rs"]
mod tests;
