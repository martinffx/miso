//! Reading just enough of a log to list it: which Session it is, where it runs now, when it was
//! last written, whether it has turns and what its first User Turn said. The Session is never
//! replayed, so a listing does not pay for it and is not stopped by a log that cannot be replayed;
//! turn data the probe cannot read is skipped, not an error.

use super::{LogError, Numbered, Seq, parse_contents};
use crate::agent::types::{SessionKind, TurnId};
use crate::project::SessionOrigin;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use std::fs::OpenOptions;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use uuid::Uuid;

/// A log line as a listing reads it: the same envelope as a `LogLine`, with only the events a
/// listing needs.
#[derive(Deserialize)]
struct ProbeLine {
    seq: Seq,
    at: DateTime<Utc>,
    #[serde(default)]
    end: bool,
    event: ProbeEvent,
}

impl Numbered for ProbeLine {
    fn seq(&self) -> Seq {
        self.seq
    }

    fn ends_commit(&self) -> bool {
        self.end
    }
}

/// A `SessionEvent` seen through a listing. Serde ignores the fields a listing does not read, so
/// the Session is not parsed beyond its turns' ids and a user turn's text. A field that cannot be
/// read is `None`: the log still competes in `latest`, and its replay reports the error.
#[derive(Deserialize)]
#[serde(tag = "type")]
enum ProbeEvent {
    Created {
        id: Uuid,
        kind: SessionKind,
        origin: SessionOrigin,
        #[serde(default, deserialize_with = "lenient")]
        session: Option<ProbeSession>,
    },
    TurnUpserted {
        #[serde(default, deserialize_with = "lenient")]
        turn: Option<ProbeTurn>,
        #[serde(default, deserialize_with = "lenient")]
        after: Option<TurnId>,
    },
    TurnRemoved {
        #[serde(default, deserialize_with = "lenient")]
        turn_id: Option<TurnId>,
    },
    /// The event's `SessionField`, from which only an `Origin` is read.
    SessionSet(serde_json::Value),
    #[serde(other)]
    Other,
}

/// `None` for a value that is not a `T`.
fn lenient<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    Ok(T::deserialize(serde_json::Value::deserialize(deserializer)?).ok())
}

#[derive(Deserialize)]
struct ProbeSession {
    turns: Vec<ProbeTurn>,
}

/// A turn, or a `TurnHeader`, as far as a listing reads it: its id and, for a user turn, its text.
#[derive(Deserialize)]
enum ProbeTurn {
    User { id: TurnId, items: Vec<ProbeItem> },
    Assistant { id: TurnId },
    DelegatedResult { id: TurnId },
    Summary { id: TurnId },
}

#[derive(Deserialize)]
struct ProbeItem {
    text: String,
}

impl ProbeTurn {
    fn id(&self) -> TurnId {
        match self {
            Self::User { id, .. }
            | Self::Assistant { id }
            | Self::DelegatedResult { id }
            | Self::Summary { id } => *id,
        }
    }

    /// The text `UserTurn::text` gives; `None` for any other turn.
    fn user_text(&self) -> Option<String> {
        let Self::User { items, .. } = self else {
            return None;
        };
        Some(
            items
                .iter()
                .map(|item| item.text.as_str())
                .collect::<Vec<_>>()
                .join("\n\n"),
        )
    }
}

/// What a listing needs of a log.
pub(in crate::session_store) struct ListingProbe {
    /// The Session id `Created` logged.
    pub(in crate::session_store) id: Uuid,
    pub(in crate::session_store) kind: SessionKind,
    /// Where the Session runs now: the latest `SessionSet(Origin)`, else `Created`'s.
    pub(in crate::session_store) origin: SessionOrigin,
    /// When the last complete commit's last line was written.
    pub(in crate::session_store) last_at: DateTime<Utc>,
    /// Whether the Session holds a turn once the log is replayed.
    #[cfg_attr(not(test), expect(dead_code, reason = "read by the sessions listing"))]
    pub(in crate::session_store) has_turns: bool,
    /// The text of the Session's first User Turn.
    #[cfg_attr(not(test), expect(dead_code, reason = "read by the sessions listing"))]
    pub(in crate::session_store) title: Option<String>,
}

/// Probes the log at `path` without taking its lock, like `read_log` otherwise. `None` for a log
/// with no complete commit or one that does not open with `Created`.
pub(in crate::session_store) fn probe_log(path: &Path) -> Result<Option<ListingProbe>, LogError> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let lines = parse_contents::<ProbeLine>(&bytes)?.lines;
    let (
        Some(ProbeLine {
            event:
                ProbeEvent::Created {
                    id,
                    kind,
                    origin,
                    session,
                },
            ..
        }),
        Some(last),
    ) = (lines.first(), lines.last())
    else {
        return Ok(None);
    };
    let mut latest = origin.clone();
    // The ids of the turns in Session order, with a user turn's text. A turn's place needs only
    // `after`, since a log holds no turn whose header is not logged yet.
    let mut turns: Vec<(TurnId, Option<String>)> = session
        .iter()
        .flat_map(|session| &session.turns)
        .map(|turn| (turn.id(), turn.user_text()))
        .collect();
    for (index, line) in lines.iter().enumerate() {
        match &line.event {
            ProbeEvent::SessionSet(field) => {
                let Some(origin) = field.get("Origin") else {
                    continue;
                };
                latest = SessionOrigin::deserialize(origin).map_err(|error| LogError::Corrupt {
                    line: index + 1,
                    reason: error.to_string(),
                })?;
            }
            ProbeEvent::TurnUpserted {
                turn: Some(turn),
                after,
            } => {
                let entry = (turn.id(), turn.user_text());
                if let Some(held) = turns.iter_mut().rev().find(|(id, _)| *id == entry.0) {
                    *held = entry;
                } else {
                    let at = match after {
                        None => 0,
                        Some(after) => turns
                            .iter()
                            .rposition(|(id, _)| id == after)
                            .map_or(turns.len(), |held| held + 1),
                    };
                    turns.insert(at, entry);
                }
            }
            ProbeEvent::TurnRemoved {
                turn_id: Some(turn_id),
            } => turns.retain(|(id, _)| id != turn_id),
            ProbeEvent::Created { .. }
            | ProbeEvent::TurnUpserted { .. }
            | ProbeEvent::TurnRemoved { .. }
            | ProbeEvent::Other => {}
        }
    }
    Ok(Some(ListingProbe {
        id: *id,
        kind: kind.clone(),
        origin: latest,
        last_at: last.at,
        has_turns: !turns.is_empty(),
        title: turns.into_iter().find_map(|(_, text)| text),
    }))
}
