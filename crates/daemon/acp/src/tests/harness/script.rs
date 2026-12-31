//! Building what a Daemon's root writes, through the real deciders.

use chrono::Utc;

use miso_client::{Update, feed_commit};
use miso_core::protocol::RequestId;
use miso_core::session_log::LogLine;
use miso_core::types::event::{SessionDraft, SessionEvent};
use miso_core::types::{Session, UserMessage};
use miso_session::test_origin;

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

    /// The root was loaded again as `session`; its log goes on from here.
    pub(crate) fn load(&mut self, session: Session) {
        self.session = session;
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
        feed_commit(&mut self.session, &mut self.seq, request, steps)
    }
}
