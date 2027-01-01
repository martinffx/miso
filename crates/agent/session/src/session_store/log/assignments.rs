//! Reading just enough of a Subagent's log to say which Assignment it is on and whether that one
//! is open, so that opening a root replays only the Subagents that need it.

use miso_core::types::SessionKind;
use serde::de::IgnoredAny;
use serde::{Deserialize, Deserializer};
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use uuid::Uuid;

/// The Assignment a Subagent's log ends on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::session_store) struct LastAssignment {
    pub(in crate::session_store) delegating_session_id: Uuid,
    pub(in crate::session_store) number: u32,
    pub(in crate::session_store) open: bool,
}

/// Reads the log of Subagent `session_id` a line at a time, without its lock. Only `Created` and
/// `SessionSet` lines, which alone open or settle an Assignment, are parsed: of the others just
/// the position, the event's name and the commit marker are read. As a replay does, it ignores
/// an unfinished last line or commit. `None` when it cannot tell, so the log has to be replayed.
pub(in crate::session_store) fn last_assignment(
    path: &Path,
    session_id: Uuid,
) -> Option<LastAssignment> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .ok()?;
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    let (mut committed, mut last) = (None, None);
    for number in 1u64.. {
        line.clear();
        reader.read_until(b'\n', &mut line).ok()?;
        let Some(text) = line.strip_suffix(b"\n") else {
            break;
        };
        // The fields of a `LogLine` are written in order: `seq` first, `end` (if set) last.
        let (seq, rest) = text.strip_prefix(br#"{"seq":"#).and_then(split_at_comma)?;
        if seq != number.to_string().as_bytes() || !rest.ends_with(b"}") {
            return None;
        }
        match (event_name(rest)?, number) {
            (b"Created", 1) => last = Some(created(text, session_id)?),
            (b"SessionSet", 2..) => apply(text, last.as_mut()?)?,
            (
                b"TurnUpserted" | b"ItemUpserted" | b"TurnRemoved" | b"UsageRecorded"
                | b"UsageAbsorbed" | b"Rejected",
                2..,
            ) => {}
            _ => return None,
        }
        if rest.ends_with(br#","end":true}"#) {
            committed = last;
        }
    }
    committed
}

fn split_at_comma(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    let at = bytes.iter().position(|&byte| byte == b',')?;
    Some((&bytes[..at], &bytes[at + 1..]))
}

/// The event's `type`, which comes before anything of a size: after `at` and `request_id`.
fn event_name(line: &[u8]) -> Option<&[u8]> {
    const MARKER: &[u8] = br#""event":{"type":""#;
    let head = &line[..line.len().min(200)];
    let at = head.windows(MARKER.len()).position(|w| w == MARKER)?;
    let name = &line[at + MARKER.len()..];
    Some(&name[..name.iter().position(|&byte| byte == b'"')?])
}

#[derive(Deserialize)]
struct Line<E> {
    event: E,
}

/// `Created` but for its Session, which is skipped.
#[derive(Deserialize)]
struct Created {
    id: Uuid,
    kind: SessionKind,
}

fn created(line: &[u8], session_id: Uuid) -> Option<LastAssignment> {
    let Created { id, kind } = serde_json::from_slice::<Line<Created>>(line).ok()?.event;
    let SessionKind::Delegated(run) = kind else {
        return None;
    };
    (id == session_id).then(|| LastAssignment {
        delegating_session_id: run.delegating_session_id,
        number: run.assignment_number(),
        open: !run.is_settled(),
    })
}

/// The two `SessionField`s that change an Assignment.
#[derive(Deserialize)]
struct Set {
    #[serde(default, rename = "DelegationOutcome", deserialize_with = "present")]
    settled: bool,
    #[serde(default, rename = "AssignmentOpened", deserialize_with = "present")]
    opened: bool,
}

/// True for a field that is there, whatever it holds.
fn present<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    IgnoredAny::deserialize(deserializer).map(|_| true)
}

/// `None` for a change a replay would refuse.
fn apply(line: &[u8], last: &mut LastAssignment) -> Option<()> {
    let set = serde_json::from_slice::<Line<Set>>(line).ok()?.event;
    if set.settled {
        if !last.open {
            return None;
        }
        last.open = false;
    }
    if set.opened {
        if last.open {
            return None;
        }
        last.open = true;
        last.number = last.number.saturating_add(1);
    }
    Some(())
}

#[cfg(test)]
#[path = "assignments_tests.rs"]
mod tests;
