//! What tests that stand in for the Daemon share.

use chrono::Utc;
use miso_core::protocol::RequestId;
use miso_core::session_log::{LogLine, Seq, SessionUpdate};
use miso_core::types::Session;
use miso_core::types::event::SessionDraft;

use crate::Update;

/// Runs `steps` on a draft of `session`, whose last line is `seq`, moves both past the commit, and
/// returns what the Daemon's Feed sends for it: the lines, carrying `request`, in pieces around the
/// deltas the draft streamed, the last line carrying `end`.
pub fn feed_commit(
    session: &mut Session,
    seq: &mut Seq,
    request: Option<RequestId>,
    steps: impl FnOnce(&mut SessionDraft),
) -> Vec<Update> {
    let mut draft = SessionDraft::new(session.clone());
    steps(&mut draft);
    let (after, events, deltas) = draft.into_parts();
    *session = after;
    let last = events.len().saturating_sub(1);
    let lines: Vec<LogLine> = events
        .into_iter()
        .enumerate()
        .map(|(index, event)| LogLine {
            seq: *seq + 1 + index as Seq,
            at: Utc::now(),
            request_id: request,
            event,
            end: index == last,
        })
        .collect();
    let mut out = Vec::new();
    let mut sent = 0;
    for delta in deltas {
        let upto = delta.after_events.min(lines.len());
        if upto > sent {
            out.push(Update::Committed {
                lines: lines[sent..upto].to_vec(),
            });
            sent = upto;
        }
        out.push(Update::from(SessionUpdate::from_draft(
            *seq + sent as Seq,
            delta.update,
        )));
    }
    if sent < lines.len() {
        out.push(Update::Committed {
            lines: lines[sent..].to_vec(),
        });
    }
    *seq += lines.len() as Seq;
    out
}
