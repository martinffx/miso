//! What tests that stand in for the Daemon share.

use chrono::Utc;
use miso_core::protocol::RequestId;
use miso_core::session_log::{LogLine, Seq, SessionUpdate};
use miso_core::types::Session;
use miso_core::types::event::SessionDraft;

use crate::protocol::{MAX_LINE_BYTES, ServerMessage, ServerResult, TurnsParams, TurnsReply};
use crate::{Answered, ClientCall, Replicas, Snapshot, Update};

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

/// The Daemon's answer to `turns` call `id` about `session`, whose last line is `seq`.
pub fn turns_reply(
    id: RequestId,
    params: &TurnsParams,
    seq: Seq,
    session: &Session,
) -> ServerMessage {
    match TurnsReply::of(id, seq, session, params.range, MAX_LINE_BYTES) {
        Ok(reply) => ServerMessage::ok(id, ServerResult::Turns(Box::new(reply))),
        Err(error) => ServerMessage::error(Some(id), error),
    }
}

/// `snapshot` as `attach` answers with it: its Session with no turns.
pub fn without_turns(snapshot: Snapshot) -> Snapshot {
    Snapshot {
        session: snapshot.session.without_turns(),
        ..snapshot
    }
}

/// Loads `children`, which `replicas` lists, each given as its last line and Session, as a Client
/// does: asks for each and takes the answers.
pub fn load_subagents(replicas: &mut Replicas, children: impl IntoIterator<Item = (Seq, Session)>) {
    let mut running = replicas.ask_running();
    for (seq, child) in children {
        let asked = running.iter().position(|(id, _)| *id == child.id());
        let mut call = match asked {
            Some(at) => running.swap_remove(at).1,
            None => replicas
                .ask_finished(child.id())
                .expect("a listed Subagent"),
        };
        loop {
            let ClientCall::Turns(params) = &call.call else {
                panic!("a Subagent is asked for with `turns`");
            };
            let ServerMessage::Result {
                result: ServerResult::Turns(reply),
                ..
            } = turns_reply(call.id, params, seq, &child)
            else {
                panic!("the turns are read");
            };
            match replicas.answered(call.id, *reply) {
                Answered::Ask(next) => call = next,
                Answered::Loaded(_) => break,
                Answered::Not => panic!("the answer is waited for"),
            }
        }
    }
}
