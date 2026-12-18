//! Building what a Daemon's root writes, through the real deciders.

use chrono::Utc;

use crate::agent::protocol::RequestId;
use crate::agent::types::event::{DraftUpdate, SessionDraft, SessionEvent};
use crate::agent::types::{Session, UserMessage};
use crate::protocol::Update;
use crate::session_store::log::LogLine;
use crate::session_store::test_origin;

/// The lines a User Turn from another Client takes, numbered from `after`, and the Session they
/// leave.
pub(crate) fn submitted(session: &Session, after: u64, text: &str) -> (Session, Vec<LogLine>) {
    let mut draft = SessionDraft::new(session.clone());
    take_up(&mut draft, text);
    let events = draft.events().to_vec();
    let last = events.len() - 1;
    let lines = events
        .into_iter()
        .enumerate()
        .map(|(index, event)| LogLine {
            seq: after + 1 + index as u64,
            at: Utc::now(),
            request_id: None,
            event,
            end: index == last,
        })
        .collect();
    (draft.into_parts().0, lines)
}

/// The root takes up a User Turn from another Client with `text`, in one commit.
pub(crate) fn take_up(draft: &mut SessionDraft, text: &str) {
    let turn = draft
        .apply_decider(|s| s.create_pending_user_turn(UserMessage::new(text)))
        .unwrap();
    draft
        .apply_decider(|s| s.mark_user_turn_ready(turn))
        .unwrap();
    draft.apply_certain_decider(|s| s.select_ready_user_turns());
    draft
        .apply_decider(|s| s.mark_submitting_user_turns_done(&[turn]))
        .unwrap();
}

/// What a Daemon's root writes, built through the real deciders. Each commit is sent as the Feed
/// sends one: its lines in pieces around the deltas it streamed, the last carrying `end`.
pub(crate) struct Script {
    session: Session,
    seq: u64,
}

impl Script {
    pub(crate) fn new(session: &Session) -> Self {
        Self {
            session: session.clone(),
            seq: 0,
        }
    }

    pub(crate) fn session(&self) -> &Session {
        &self.session
    }

    /// The seq of the last line written.
    pub(crate) fn seq(&self) -> u64 {
        self.seq
    }

    /// The first line of a Subagent's feed, which carries the whole Session as it is now.
    pub(crate) fn created(&mut self) -> Update {
        self.seq += 1;
        let event = SessionEvent::Created {
            id: self.session.id(),
            kind: self.session.kind().clone(),
            origin: test_origin(),
            branch: None,
            created_at: Utc::now(),
            session: Box::new(self.session.clone()),
        };
        Update::Committed {
            lines: vec![LogLine {
                seq: self.seq,
                at: Utc::now(),
                request_id: None,
                event,
                end: true,
            }],
        }
    }

    /// Runs `steps` on a draft and returns what the Feed sends for them; their lines carry
    /// `request`.
    pub(crate) fn commit(
        &mut self,
        request: Option<RequestId>,
        steps: impl FnOnce(&mut SessionDraft),
    ) -> Vec<Update> {
        let mut draft = SessionDraft::new(self.session.clone());
        steps(&mut draft);
        let (after, events, deltas) = draft.into_parts();
        self.session = after;
        let last = events.len().saturating_sub(1);
        let lines: Vec<LogLine> = events
            .into_iter()
            .enumerate()
            .map(|(index, event)| LogLine {
                seq: self.seq + 1 + index as u64,
                at: Utc::now(),
                request_id: request,
                event,
                end: index == last,
            })
            .collect();
        let after_seq = |sent: usize| self.seq + sent as u64;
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
            out.push(match delta.update {
                DraftUpdate::Delta(delta) => Update::Delta {
                    after_seq: after_seq(sent),
                    delta,
                },
                DraftUpdate::Live(change) => Update::Live {
                    after_seq: after_seq(sent),
                    change,
                },
            });
        }
        if sent < lines.len() {
            out.push(Update::Committed {
                lines: lines[sent..].to_vec(),
            });
        }
        self.seq += lines.len() as u64;
        out
    }
}
