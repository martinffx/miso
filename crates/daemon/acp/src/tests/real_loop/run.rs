//! A real loop between an editor and a thread: the Daemon's end of the thread's connection is
//! pumped by hand. What the thread sends the Daemon is forwarded to the loop as the request it is,
//! with its own id and Action, and the loop's updates and replies go back to the thread one at a
//! time, as a Server sends them. The editor is the SDK client of the other end.

use std::sync::mpsc;
use std::time::Duration;

use agent_client_protocol::Error;
use agent_client_protocol::v1::schema::{SessionId, SessionUpdate, StopReason};
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::tests::harness::{
    Asked, Conn, Daemon, Editor, Prompted, Seen, Stored, WAIT, chunk_text,
};
use crate::threads::Threads;
use miso_agent::{LoopFeed, Scenario};
use miso_client::{
    ClientCall, ClientMessage, Replicas, ServerMessage, ServerResult, Snapshot, Update,
};
use miso_core::protocol::{Action, Reply, RequestId};
use miso_core::types::{ResultDeliveryState, Session, Turn, TurnStatus, UserTurnStatus};

/// How long the loop may take to send the next update before a step gives up.
const STEP: Duration = Duration::from_millis(20);

/// How long the editor must be sent nothing for the thread to have folded an update.
const QUIET: Duration = Duration::from_millis(15);

/// How a `session/prompt` ended, as the editor was told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Ended {
    Finished,
    Cancelled,
    Failed(String),
}

impl From<Result<StopReason, Error>> for Ended {
    fn from(answer: Result<StopReason, Error>) -> Self {
        match answer {
            Ok(StopReason::EndTurn) => Self::Finished,
            Ok(StopReason::Cancelled) => Self::Cancelled,
            Ok(other) => panic!("a prompt never ends as {other:?}"),
            Err(error) => Self::Failed(error.message),
        }
    }
}

pub(super) struct Run {
    daemon: Daemon,
    _threads: Threads,
    editor: Editor,
    session: SessionId,
    conn: Conn,
    calls: mpsc::Receiver<ClientMessage>,
    feed: LoopFeed,
    /// The root as the Daemon has sent it so far.
    reference: Replicas,
    /// The loop's replies to the requests forwarded, to be sent back.
    replies: Vec<(RequestId, oneshot::Receiver<Reply>)>,
    /// Every request the thread sent, in order.
    pub(super) forwarded: Vec<Action>,
    prompts: Vec<Prompted>,
    ended: Vec<Option<Ended>>,
    /// Everything the editor was sent, in order.
    seen: Vec<Seen>,
}

impl Run {
    pub(super) async fn start(scenario: Scenario) -> Self {
        let feed = LoopFeed::start(scenario);
        let daemon = Daemon::start();
        daemon.seat_next(feed.snapshot().session);
        let threads = Threads::new(daemon.target());
        let editor = Editor::connect(&threads).await;
        let session = editor
            .new_session(tempfile::tempdir().unwrap().path())
            .await;
        let mut conn = daemon.seated();
        let calls = conn.calls();
        let reference = Replicas::new(feed.snapshot());
        Self {
            daemon,
            _threads: threads,
            editor,
            session,
            conn,
            calls,
            feed,
            reference,
            replies: Vec::new(),
            forwarded: Vec::new(),
            prompts: Vec::new(),
            ended: Vec::new(),
            seen: Vec::new(),
        }
    }

    /// The root as the Daemon has sent it so far.
    pub(super) fn root(&self) -> &Session {
        self.reference.root()
    }

    /// Steps the loop until the root satisfies `reached`, and the thread hears none of it, nor any
    /// reply: its connection is about to drop.
    pub(super) async fn unheard_until(&mut self, reached: impl Fn(&Session) -> bool) {
        let deadline = tokio::time::Instant::now() + 2 * WAIT;
        while !reached(self.root()) {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the root never was as expected: {:#?}",
                self.root().turns()
            );
            if let Some((id, update)) = self.feed.next_within(STEP).await {
                self.reference.apply(id, update).unwrap();
            }
        }
        self.replies.clear();
    }

    /// The connection drops, and the thread connects again to the same loop, whose Snapshot it is
    /// sent. What it asked before it had that reaches the loop after.
    pub(super) async fn reconnect(&mut self) {
        self.daemon.store(vec![Stored {
            session: self.root().clone(),
            children: Vec::new(),
        }]);
        self.conn.hang_up();
        self.conn = self.daemon.seated();
        // The scripted Daemon numbers its Snapshot from nothing, so the thread is sent another.
        self.conn.update(Update::Lagged);
        let mut asked = Vec::new();
        let attach = loop {
            let call = self.conn.next_call();
            if matches!(call.call, ClientCall::Attach(_)) {
                break call.id;
            }
            asked.push(call);
        };
        let snapshot = Snapshot {
            seq: self.reference.seq(),
            session: self.root().clone(),
            live: Vec::new(),
            context_breakdown: None,
            subagents: Vec::new(),
            mcp: None,
            project_servers: None,
            sandbox: None,
            provider_pause: None,
        };
        let result = ServerResult::Snapshot(Box::new(snapshot));
        self.conn.send(&ServerMessage::ok(attach, result));
        self.calls = self.conn.calls();
        for call in asked {
            self.forward(call);
        }
    }

    /// Lets a held or stalled call go on.
    pub(super) fn release(&self) {
        self.feed.release();
    }

    /// The editor sends a prompt, and the request the thread makes of it reaches the loop.
    pub(super) async fn submit(&mut self, text: &str) -> usize {
        self.prompts.push(self.editor.prompt(&self.session, text));
        self.ended.push(None);
        self.forward_next().await;
        self.prompts.len() - 1
    }

    /// The editor stops the thread's work, and the Cancel the thread makes of it reaches the loop.
    pub(super) async fn cancel(&mut self) {
        self.editor.cancel(&self.session);
        self.forward_next().await;
    }

    /// Another Client's Cancel: a request that is none of the thread's, naming the latest turn.
    pub(super) fn cancel_by_another_client(&mut self) {
        let turn_id = self
            .root()
            .turns()
            .last()
            .map_or(Uuid::nil(), |turn| turn.id());
        self.another_client(Action::Cancel { turn_id });
    }

    /// Steps until the editor is asked about a call, and returns the request.
    pub(super) async fn asked(&mut self) -> Asked {
        let deadline = tokio::time::Instant::now() + 2 * WAIT;
        loop {
            if let Some(at) = self
                .seen
                .iter()
                .position(|seen| matches!(seen, Seen::Asked(_)))
            {
                let Seen::Asked(asked) = self.seen.remove(at) else {
                    unreachable!("it was found asking");
                };
                return *asked;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the editor was never asked"
            );
            self.step().await;
        }
    }

    /// Another Client's request `action`, which no reply tells the thread of.
    pub(super) fn another_client(&mut self, action: Action) {
        // Its reply is dropped with the receiver: nobody sends it back.
        drop(self.feed.request(Uuid::new_v4(), action));
    }

    /// A terminal approves the plan of review `review_id` into a clean context.
    pub(super) fn build_fresh(&self, review_id: Uuid) {
        self.feed.build_fresh(review_id);
    }

    /// Waits for the next call of the thread and forwards it.
    async fn forward_next(&mut self) {
        let call = tokio::task::block_in_place(|| self.calls.recv_timeout(WAIT))
            .expect("the thread sent a call to the Daemon");
        self.forward(call);
    }

    fn forward(&mut self, ClientMessage { id, call }: ClientMessage) {
        let ClientCall::Request(request) = call else {
            panic!("the thread sends only requests: {call:?}");
        };
        assert_eq!(request.session_id, self.root().id());
        self.forwarded.push(request.action.clone());
        let reply = self.feed.request(id, request.action);
        self.replies.push((id, reply));
    }

    /// Forwards the calls the thread has sent, and sends back the replies that are ready.
    fn exchange(&mut self) {
        while let Ok(call) = self.calls.try_recv() {
            self.forward(call);
        }
        let mut waiting = Vec::new();
        for (id, mut reply) in std::mem::take(&mut self.replies) {
            match reply.try_recv() {
                Ok(reply) => self.conn.reply(id, reply),
                Err(oneshot::error::TryRecvError::Empty) => waiting.push((id, reply)),
                Err(oneshot::error::TryRecvError::Closed) => {}
            }
        }
        self.replies = waiting;
    }

    /// Takes the next update of the loop to the thread, then lets the editor be sent what the thread
    /// makes of it.
    pub(super) async fn step(&mut self) {
        self.exchange();
        let Some((id, update)) = self.feed.next_within(STEP).await else {
            self.hear().await;
            return;
        };
        if !matches!(update, Update::Closed) {
            self.reference.apply(id, update.clone()).unwrap();
        }
        self.conn.update_of(id, update);
        self.exchange();
        self.hear().await;
    }

    /// Reads what the editor was sent until nothing more comes for a moment, and notes the prompts
    /// that were answered. A prompt that finishes does so with the loop idle.
    async fn hear(&mut self) {
        while let Some(seen) = self.editor.next_within(QUIET).await {
            self.seen.push(seen);
        }
        for (index, prompt) in self.prompts.iter_mut().enumerate() {
            if self.ended[index].is_some() {
                continue;
            }
            let Some(answer) = prompt.answered() else {
                continue;
            };
            let ended = Ended::from(answer);
            if ended == Ended::Finished {
                assert!(
                    idle(self.reference.root()) && !self.reference.subagents_unfinished(),
                    "prompt {index} finished before the loop was idle: {:#?}",
                    self.reference.root().turns()
                );
            }
            self.ended[index] = Some(ended);
        }
    }

    /// Steps until `count` prompts have been answered.
    pub(super) async fn until_answered(&mut self, count: usize) {
        let deadline = tokio::time::Instant::now() + 2 * WAIT;
        while self.ended.iter().flatten().count() < count {
            assert!(
                tokio::time::Instant::now() < deadline,
                "{count} prompts were not answered: {:?}",
                self.ended
            );
            self.step().await;
        }
    }

    /// Steps until the root satisfies `reached`.
    pub(super) async fn until(&mut self, reached: impl Fn(&Session) -> bool) {
        let deadline = tokio::time::Instant::now() + 2 * WAIT;
        while !reached(self.root()) {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the root never was as expected: {:#?}",
                self.root().turns()
            );
            self.step().await;
        }
    }

    /// How the prompts answered so far were answered, in the order they were sent.
    pub(super) fn answers(&self) -> Vec<Ended> {
        self.ended.iter().flatten().cloned().collect()
    }

    /// What the editor was told the agent said, in one text.
    pub(super) fn said(&self) -> String {
        self.seen
            .iter()
            .filter_map(|seen| match seen {
                Seen::Update(update)
                    if matches!(update.update, SessionUpdate::AgentMessageChunk(_)) =>
                {
                    chunk_text(&update.update)
                }
                _ => None,
            })
            .collect()
    }

    /// Whether the editor was sent an answer to a prompt before it was sent the agent's `text`.
    pub(super) fn answered_before_hearing(&self, text: &str) -> bool {
        for seen in &self.seen {
            match seen {
                Seen::Answered(_) => return true,
                Seen::Update(update) if chunk_text(&update.update) == Some(text) => return false,
                _ => {}
            }
        }
        false
    }
}

/// Nothing of the root is still to run.
fn idle(root: &Session) -> bool {
    root.turns().iter().all(|turn| match &**turn {
        Turn::User(user) => matches!(
            user.status(),
            UserTurnStatus::Done | UserTurnStatus::Recorded
        ),
        Turn::Assistant(assistant) => matches!(
            assistant.status(),
            TurnStatus::Finalized | TurnStatus::Interrupted
        ),
        Turn::DelegatedResult(result) => {
            result.attribution().delivery == ResultDeliveryState::Accepted
                || !result.attribution().outcome.delivers_without_prompt()
        }
        // The root is never sent a Delegated Message: only a Subagent is.
        Turn::DelegatedMessage(_) | Turn::Summary(_) => true,
    })
}
