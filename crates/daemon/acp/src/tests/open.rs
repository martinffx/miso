//! One editor with one thread open on a scripted Daemon, which the prompt tests share.

use agent_client_protocol::v1::schema::{
    ClientCapabilities, SessionId, SessionNotification, StopReason,
};

use super::harness::{Conn, Daemon, Editor, Prompted, Script, Seen, take_up, with_forms};
use crate::threads::Threads;
use miso_core::protocol::{Reply, RequestId};
use miso_core::types::{InterruptCause, UserMessage, UserTurnStatus};

/// An editor with one thread open on a scripted Daemon, and what the Daemon's root has written.
pub(super) struct Open {
    pub(super) _daemon: Daemon,
    pub(super) threads: Threads,
    pub(super) editor: Editor,
    pub(super) id: SessionId,
    pub(super) conn: Conn,
    pub(super) script: Script,
}

impl Open {
    pub(super) async fn new() -> Self {
        Self::with_capabilities(ClientCapabilities::new()).await
    }

    /// As `new`, with an editor that shows forms.
    pub(super) async fn with_forms() -> Self {
        Self::with_capabilities(with_forms()).await
    }

    /// As `new`, with an editor that says it has `capabilities`.
    pub(super) async fn with_capabilities(capabilities: ClientCapabilities) -> Self {
        Self::on(Daemon::start(), capabilities).await
    }

    /// A thread on `daemon`.
    pub(super) async fn on(daemon: Daemon, capabilities: ClientCapabilities) -> Self {
        let threads = Threads::new(daemon.target());
        let editor = Editor::connect_with(&threads, capabilities).await;
        let id = editor
            .new_session(tempfile::tempdir().unwrap().path())
            .await;
        let conn = daemon.seated();
        let script = Script::new(conn.session());
        Self {
            _daemon: daemon,
            threads,
            editor,
            id,
            conn,
            script,
        }
    }

    /// Sends a prompt and takes the Submission the Daemon is sent for it.
    pub(super) fn prompt(&mut self, text: &str) -> (Prompted, RequestId) {
        let prompted = self.editor.prompt(&self.id, text);
        let (request, submitted) = self.conn.next_prompt();
        assert_eq!(submitted, text);
        (prompted, request)
    }

    pub(super) fn accept(&mut self, request: RequestId) {
        self.conn.reply(
            request,
            Reply::Accepted {
                seqs: 1..=1,
                outcome: Some(miso_core::protocol::Outcome::UserTurn),
            },
        );
    }

    /// The Daemon writes `request`'s User Turn.
    pub(super) fn type_in(&mut self, request: Option<RequestId>, text: &str) {
        let updates = self.script.commit(request, |draft| {
            draft
                .apply_decider(|s| s.create_pending_user_turn(UserMessage::new(text)))
                .unwrap();
        });
        self.conn.feed(updates);
    }

    /// Another Client's message `text` is taken up by the root, which the editor is told.
    pub(super) fn tell(&mut self, text: &str) {
        let updates = self.script.commit(None, |draft| take_up(draft, text));
        self.conn.feed(updates);
    }

    /// The loop takes the queued turns up and starts the reply, as it does with the first event:
    /// the turn goes Done in a line, and the Assistant Turn is a delta after it.
    pub(super) fn take_up(&mut self) {
        self.submit();
        let updates = self.script.commit(None, |draft| {
            let submitting = draft.session().submitting_user_turn_ids();
            draft
                .apply_decider(|s| s.mark_submitting_user_turns_done(&submitting))
                .unwrap();
            start_reply(draft);
        });
        self.conn.feed(updates);
    }

    /// The loop selects the queued turns for a provider call, which has sent nothing yet.
    pub(super) fn submit(&mut self) {
        let updates = self.script.commit(None, |draft| {
            let turns: Vec<_> = draft
                .session()
                .turns()
                .iter()
                .filter_map(|turn| turn.as_user())
                .filter(|user| user.status() == UserTurnStatus::Pending)
                .map(|user| user.id())
                .collect();
            for turn in turns {
                draft
                    .apply_decider(|s| s.mark_user_turn_ready(turn))
                    .unwrap();
            }
            draft.apply_certain_decider(|s| s.select_ready_user_turns());
        });
        self.conn.feed(updates);
    }

    pub(super) fn say(&mut self, text: &str) {
        let updates = self.script.commit(None, |draft| {
            let delta = draft.session().response_text_delta(text).unwrap();
            draft.stream(&delta).unwrap();
        });
        self.conn.feed(updates);
    }

    /// The Daemon sends the commit of a Cancel, or of any other request, that interrupts the turn;
    /// with none, of a stream that failed.
    pub(super) fn interrupt(&mut self, request: Option<RequestId>) {
        let cause = match request {
            Some(_) => InterruptCause::UserStop,
            None => InterruptCause::ProviderFailure,
        };
        let updates = self.script.commit(request, |draft| {
            draft.apply_certain_decider(|s| s.interrupt_assistant_turn(cause));
        });
        self.conn.feed(updates);
    }

    pub(super) fn finish(&mut self) {
        let updates = self.script.commit(None, |draft| {
            draft
                .apply_decider(miso_core::types::Session::finalize_assistant_turn)
                .unwrap();
        });
        self.conn.feed(updates);
    }

    /// What the editor reads up to the answer: the updates, then how the prompt ended.
    pub(super) async fn until_answered(
        &mut self,
    ) -> (
        Vec<SessionNotification>,
        Result<StopReason, agent_client_protocol::Error>,
    ) {
        let mut updates = Vec::new();
        loop {
            match self.editor.next().await {
                Seen::Update(update) => updates.push(*update),
                Seen::Answered(answer) => return (updates, answer),
                Seen::Opened(_) | Seen::Asked(_) | Seen::Form(_) => {}
            }
        }
    }
}

pub(super) fn start_reply(draft: &mut miso_core::types::event::SessionDraft) {
    let delta = draft.session().start_assistant_turn().unwrap();
    draft.stream(&delta).unwrap();
}
