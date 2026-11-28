//! Reading just enough of a log to list it: which Session it is, where it runs now and when it
//! was last written. The Session itself is never parsed, so a listing does not pay for it and is
//! not stopped by a log whose Session cannot be replayed.

use super::{LogError, Numbered, Seq, parse_contents};
use crate::agent::types::SessionKind;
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

/// A `SessionEvent` seen through a listing. Serde ignores `Created`'s other fields, so the
/// Session is not parsed.
#[derive(Deserialize)]
#[serde(tag = "type")]
enum ProbeEvent {
    Created {
        id: Uuid,
        kind: SessionKind,
        origin: SessionOrigin,
    },
    /// The event's `SessionField`, from which only an `Origin` is read.
    SessionSet(serde_json::Value),
    #[serde(other)]
    Other,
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
            event: ProbeEvent::Created {
                id, kind, origin, ..
            },
            ..
        }),
        Some(last),
    ) = (lines.first(), lines.last())
    else {
        return Ok(None);
    };
    let mut latest = origin.clone();
    for (index, line) in lines.iter().enumerate() {
        let ProbeEvent::SessionSet(field) = &line.event else {
            continue;
        };
        let Some(origin) = field.get("Origin") else {
            continue;
        };
        latest = SessionOrigin::deserialize(origin).map_err(|error| LogError::Corrupt {
            line: index + 1,
            reason: error.to_string(),
        })?;
    }
    Ok(Some(ListingProbe {
        id: *id,
        kind: kind.clone(),
        origin: latest,
        last_at: last.at,
    }))
}
