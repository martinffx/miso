//! Test fixture: a real `LiveSession` over a throwaway store, standing in for the Agent.

use crate::AgentStore;
use crate::agent::children_slice;
use crate::agent::remote::fake::FakeConnection;
use miso_client::Inbound;
use miso_client::{
    ClientCall, ListedSubagent, OpenParams, OpenStart, ServerMessage, ServerResult, Snapshot,
    Update,
};
use miso_core::identity::Same;
use miso_core::session_log::Seq;
pub use miso_core::test_support::{child_with_outcome, skill_catalog};
use miso_core::types::{
    AssistantTurn, Item, PlanReview, RunOutcome, Session, ToolItem, ToolItemStatus, Turn,
    TurnStatus,
};
use miso_core::types::{UserMessage, apply_certain_decider, apply_decider};
use miso_session::{LiveSession, StartupSessionMode};
use std::sync::Arc;

/// Rejects a user turn `text` back to the user, leaving it a Pending Restoration.
pub fn rejected_turn(session: &mut Session, text: &str) -> miso_core::types::TurnId {
    let id = apply_decider(session, |s| {
        s.create_pending_user_turn(UserMessage::new(text))
    })
    .unwrap();
    apply_decider(session, |s| s.reject_user_turn(id)).unwrap();
    id
}

/// The open a test Client made.
pub fn open_params() -> OpenParams {
    OpenParams {
        start: OpenStart::New,
        cwd: std::path::PathBuf::from("/tmp/projects/miso"),
        env: Default::default(),
    }
}

/// `result` arriving as the Daemon's answer to call `id`.
pub fn answered(id: uuid::Uuid, result: ServerResult) -> Inbound {
    Inbound::Message(ServerMessage::Result { id, result })
}

/// A store whose Agent is a fake Daemon connection holding an empty Session: it sees that
/// Session and sends over `wire`.
pub fn detached_over(wire: &FakeConnection) -> AgentStore {
    let snapshot = Snapshot::of(0, Session::default(), Vec::new());
    AgentStore::remote(Box::new(wire.clone()), open_params(), snapshot)
}

/// A store over a fake Daemon connection nobody reads or answers, for the tests whose Agent
/// does nothing.
pub fn detached() -> AgentStore {
    detached_over(&FakeConnection::default())
}

/// The connection drops: sends fail, and the store sees the stream end on its next drain, finds
/// it cannot connect again and is lost.
pub fn disconnect(wire: &FakeConnection, store: &mut AgentStore) {
    wire.stop();
    wire.arrive(Inbound::Disconnected(None));
    store.drain_inbound();
}

/// The Subagents the fixture's root lists, each with its whole Session, in the order first held.
/// One that is not delegated is ignored, and an Assignment never goes back to running.
#[derive(Clone, Default)]
struct Listed(imbl::Vector<Session>);

impl Listed {
    fn iter(&self) -> impl Iterator<Item = &Session> {
        self.0.iter()
    }

    fn get(&self, id: uuid::Uuid) -> Option<&Session> {
        self.0.iter().find(|held| held.id() == id)
    }

    fn put(&mut self, child: Session) {
        let Some(delegation) = child.delegation() else {
            return;
        };
        match self.0.iter().position(|held| held.id() == child.id()) {
            Some(index) => {
                let stale = self.0[index].delegation().is_some_and(|held| {
                    held.is_settled()
                        && !delegation.is_settled()
                        && delegation.assignment_number() <= held.assignment_number()
                });
                if !stale && !self.0[index].same(&child) {
                    self.0[index] = child;
                }
            }
            None => self.0.push_back(child),
        }
    }

    fn same(&self, other: &Self) -> bool {
        miso_core::identity::same_vec_by(&self.0, &other.0, Same::same)
    }
}

/// The Agent stood in for by a real `LiveSession`. `store()` is a Client over a fake Daemon
/// connection: each `edit`/`publish` reaches it as one protocol Snapshot, which the store folds
/// on its next `drain_inbound` and shows on the next `pin_root`. A test edit is not a log line,
/// so the Snapshot is the message that carries it.
pub struct LiveFixture {
    pub live: LiveSession,
    pub wire: FakeConnection,
    seq: Seq,
    /// The Subagents the root lists, each with its Session.
    children: Listed,
    _dir: tempfile::TempDir,
}

impl Default for LiveFixture {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveFixture {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let project =
            miso_core::project::Project::from_cwd(std::path::Path::new("/tmp/projects/miso"))
                .unwrap();
        let store = miso_session::SessionStore::for_test(dir.path().into(), project);
        let mut live = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
        // Pin the starting provider: the UI tests that pick models assume the OpenAI one.
        let mut session = live.session().clone();
        miso_core::types::apply_model(&mut session, miso_core::config::Config::on_openai().model);
        live.publish_for_test(&session);
        Self {
            live,
            wire: FakeConnection::default(),
            seq: 0,
            children: Listed::default(),
            _dir: dir,
        }
    }

    /// A store over the fake connection, attached to the Session as it is now, with each running
    /// Subagent the root lists already loaded.
    pub fn store(&self) -> AgentStore {
        self.hold_subagents();
        let mut store =
            AgentStore::remote(Box::new(self.wire.clone()), open_params(), self.snapshot());
        // Folds the answers for the running Subagents. With none listed, what the test queued
        // before this store stays queued.
        if self.children.iter().next().is_some() {
            store.drain_inbound();
        }
        store
    }

    /// What the store sent, and a way to answer it.
    pub fn receiver(&self) -> ActionReceiver {
        ActionReceiver::over(self.wire.clone())
    }

    /// Plays the Agent: edits the Session and sends the Snapshot of the result. An edit that
    /// leaves the Session the same publishes nothing, as the Agent's no-ops do.
    pub fn edit<R>(&mut self, f: impl FnOnce(&mut Session) -> R) -> R {
        let before = self.live.session().clone();
        let result = self.live.edit_for_test(f);
        if !before.same(self.live.session()) {
            self.send_snapshot();
        }
        result
    }

    /// Plays the Agent: the root lists `child`, or a new version of it, and sends the Snapshot.
    /// A version that changes nothing publishes nothing.
    pub fn put_child(&mut self, child: Session) {
        let before = self.children.clone();
        self.children.put(child);
        if !before.same(&self.children) {
            self.send_snapshot();
        }
    }

    /// Plays the Agent: the root now lists `children` and no others, and sends the Snapshot when
    /// that changes anything.
    pub fn set_children(&mut self, children: impl IntoIterator<Item = Session>) {
        let before = std::mem::take(&mut self.children);
        for child in children {
            self.children.put(child);
        }
        if !before.same(&self.children) {
            self.send_snapshot();
        }
    }

    /// Plays the Agent: publishes `session` (keeping the live state) and sends the Snapshot.
    pub fn publish(&mut self, session: &Session) {
        self.live.publish_for_test(session);
        self.send_snapshot();
    }

    /// Plays the Agent: replaces the Session whole and sends the Snapshot.
    pub fn replace(&mut self, session: &Session) {
        self.live.replace_session_for_test(session);
        self.send_snapshot();
    }

    /// Plays the Agent: `change` reaches the Client as one incremental Live Update, as a running
    /// Daemon sends it, so the slices it does not touch keep their identity (a Snapshot rebuilds
    /// them).
    pub fn live_change(&mut self, change: miso_core::types::LiveChange) {
        self.live
            .edit_for_test(|session| *session = session.apply_live(&change));
        self.wire
            .arrive(Inbound::Message(ServerMessage::SessionUpdate {
                session_id: self.live.session().id(),
                update: Update::Live {
                    after_seq: self.seq,
                    change,
                },
            }));
    }

    /// Plays the Agent: `delta` reaches the Client as one incremental streaming Update, so the
    /// live state it does not touch keeps its identity (a Snapshot rebuilds it).
    pub fn stream(&mut self, delta: miso_core::types::event::LiveDelta) {
        self.live.edit_for_test(|session| {
            *session = session.stream(&delta).expect("a delta the Session takes");
        });
        self.wire
            .arrive(Inbound::Message(ServerMessage::SessionUpdate {
                session_id: self.live.session().id(),
                update: Update::Delta {
                    after_seq: self.seq,
                    delta,
                },
            }));
    }

    /// Plays the Agent: `change` reaches the Client as one incremental Live Update of the feed of
    /// child `child`, which the root listed in its Snapshot; the other slices of the root keep
    /// their identity.
    pub fn child_live_change(&mut self, child: uuid::Uuid, change: miso_core::types::LiveChange) {
        let updated = self
            .children
            .get(child)
            .map(|listed| listed.apply_live(&change))
            .expect("the root lists the child");
        self.children.put(updated);
        self.wire
            .arrive(Inbound::Message(ServerMessage::SessionUpdate {
                session_id: child,
                update: Update::Live {
                    after_seq: 0,
                    change,
                },
            }));
    }

    /// Plays the Agent: `delta` reaches the Client as one incremental streaming Update of the feed
    /// of child `child`, which the root listed in its Snapshot; the other slices of the root keep
    /// their identity.
    pub fn child_stream(&mut self, child: uuid::Uuid, delta: miso_core::types::event::LiveDelta) {
        let updated = self
            .children
            .get(child)
            .map(|listed| listed.stream(&delta).expect("a delta the child takes"))
            .expect("the root lists the child");
        self.children.put(updated);
        self.wire
            .arrive(Inbound::Message(ServerMessage::SessionUpdate {
                session_id: child,
                update: Update::Delta {
                    after_seq: 0,
                    delta,
                },
            }));
    }

    /// Plays the Agent seating the Client on a new root `session`, as `/clear` does: the live
    /// state starts afresh, and the connection opens again on `session`. A Client follows its
    /// root only; the reopen is how a fresh one reaches it without a request in flight. It takes the
    /// reconnect path, which rejects replies still in flight, unlike `/clear`, which goes through
    /// `Outcome::NewSession` and then attaches.
    pub fn seat_on(&mut self, session: &Session) {
        self.live
            .edit_for_test(|current| *current.live_mut() = Default::default());
        self.children = Listed::default();
        self.live.publish_for_test(session);
        self.seq += 1;
        self.wire.reconnects_with(Ok(self.snapshot()));
        self.wire.arrive(Inbound::Disconnected(None));
        self.queue_progress();
    }

    /// The Session as a Snapshot, as a Client receives it: its live state as Live Changes and the
    /// list of its Subagents, sent as JSON so what the wire drops (the live state a Snapshot does
    /// not carry, a child that is not delegated) never reaches the store.
    fn snapshot(&self) -> Snapshot {
        let session = self.live.session().clone();
        let listed = self
            .children
            .iter()
            .filter_map(ListedSubagent::of)
            .collect();
        let snapshot = Snapshot::of(self.seq, session, listed);
        serde_json::from_value(serde_json::to_value(&snapshot).unwrap()).unwrap()
    }

    /// Has the fake connection answer `turns` calls for each Subagent the root lists.
    fn hold_subagents(&self) {
        for child in self.children.iter() {
            self.wire.holding_subagent(0, child.clone());
        }
    }

    /// Queues the tool progress the Daemon sends right after a Snapshot, which is the only way
    /// it reaches a Client: the root's, then each listed child's.
    fn queue_progress(&self) {
        let session = self.live.session();
        let root = (session.id(), miso_client::progress(session, self.seq));
        let children = self
            .children
            .iter()
            .map(|child| (child.id(), miso_client::progress(child, 0)));
        for (session_id, updates) in std::iter::once(root).chain(children) {
            for update in updates {
                self.wire
                    .arrive(Inbound::Message(ServerMessage::SessionUpdate {
                        session_id,
                        update,
                    }));
            }
        }
    }

    /// Queues the current Session to arrive at the store's next drain, as the answer to an attach.
    /// The fake connection holds its turns and each Subagent it lists, so the `turns` calls the
    /// store then sends are answered.
    fn send_snapshot(&mut self) {
        self.seq += 1;
        self.hold_subagents();
        let snapshot = self.snapshot();
        self.wire.arrive(answered(
            uuid::Uuid::new_v4(),
            ServerResult::Snapshot(Box::new(snapshot)),
        ));
        self.queue_progress();
    }
}

/// Drains three times, for three frames: the first folds an attach and asks for the root's turns,
/// the second folds them and asks for its Subagents, and the third folds those. The fake Daemon
/// answers at once.
pub fn drain_load(store: &mut AgentStore) {
    store.drain_inbound();
    store.drain_inbound();
    store.drain_inbound();
}

/// A clone of `session` with its delegation outcome replaced, keeping the same session id: the
/// shape a later published version of the same child arrives in.
pub fn with_outcome(session: &Session, outcome: Option<RunOutcome>) -> Session {
    let metadata = session
        .delegation()
        .expect("session under test is always delegated")
        .clone()
        .with_outcome(outcome);
    Session::delegated_from(session.clone(), metadata)
}

/// Plays the Agent: the root lists `child` and publishes, then has `store` pin
/// the root and read its children. Reports whether the children slice moved, read through `children_slice`.
pub fn publish_child(fixture: &mut LiveFixture, store: &mut AgentStore, child: Session) -> bool {
    fixture.put_child(child);
    drain_load(store);
    store.pin_root();
    let before = children_slice(store.state());
    store.observe_children();
    !Arc::ptr_eq(&before, &children_slice(store.state()))
}

/// Plays the Agent: the root's turns now carry `settled`'s result and it lists the Subagent as
/// settled, published; `store` pins the root and reads its children. Reports whether the children
/// slice moved, read through `children_slice`.
pub fn deliver(fixture: &mut LiveFixture, store: &mut AgentStore, settled: &Session) -> bool {
    assert!(fixture.edit(|root| apply_certain_decider(root, |s| s.import_child_result(settled))));
    let before = children_slice(store.state());
    fixture.put_child(settled.clone());
    drain_load(store);
    store.pin_root();
    store.observe_children();
    !Arc::ptr_eq(&before, &children_slice(store.state()))
}

/// An assistant turn still streaming, with one running shell call `item_id`.
pub fn running_tool_turn(item_id: uuid::Uuid) -> Turn {
    Turn::Assistant(AssistantTurn::for_test(
        TurnStatus::Streaming,
        chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
        vec![Item::Tool(
            ToolItem::fixture("shell", "{}", ToolItemStatus::Running, None).with_id(item_id),
        )],
    ))
}

/// The input of a question call asking one question.
pub const QUESTION_INPUT: &str =
    r#"{"questions":[{"id":"q","question":"Choose?","options":[{"label":"Yes"}]}]}"#;

/// A gate request for `pwd`, waiting on approval.
pub fn gate_request() -> miso_core::tool::GateRequest {
    miso_core::tool::GateRequest {
        arguments: serde_json::json!({"command": "pwd"}),
        approval: Some(miso_core::tool::ApprovalRequest {
            subject: miso_core::tool::ApprovalSubject::Other,
            title: "Run shell command".into(),
            details: serde_json::json!({"command": "pwd"}),
        }),
        exclusive_resource: None,
    }
}

/// A Session whose response is complete with `calls` shell calls waiting for approval.
pub fn approving(calls: usize) -> (Session, Vec<uuid::Uuid>) {
    use miso_core::types::{apply_certain_decider, apply_decider, apply_start_assistant_turn};
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let ids = (0..calls)
        .map(|index| {
            let id = apply_decider(&mut session, |s| {
                s.append_provider_tool_call(
                    format!("fc_{index}"),
                    format!("call_{index}"),
                    "shell",
                    r#"{"command":"pwd"}"#,
                )
            })
            .unwrap();
            apply_decider(&mut session, |s| {
                s.prepare_provider_tool(id, gate_request())
            })
            .unwrap();
            id
        })
        .collect();
    assert!(apply_certain_decider(&mut session, |s| s.await_tool_response()));
    (session, ids)
}

/// Appends an asked question call to the session's open turn.
pub fn ask(session: &mut Session, index: usize) -> uuid::Uuid {
    use miso_core::types::apply_decider;
    let id = apply_decider(session, |s| {
        s.append_provider_tool_call(
            format!("fq_{index}"),
            format!("call_q{index}"),
            "question",
            QUESTION_INPUT,
        )
    })
    .unwrap();
    apply_decider(session, |s| s.ask_provider_question(id)).unwrap();
    id
}

/// A Session whose response is complete with `questions` asked questions.
pub fn asking(questions: usize) -> (Session, Vec<uuid::Uuid>) {
    use miso_core::types::{apply_certain_decider, apply_start_assistant_turn};
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let ids = (0..questions).map(|i| ask(&mut session, i)).collect();
    assert!(apply_certain_decider(&mut session, |s| s.await_tool_response()));
    (session, ids)
}

/// Appends a new turn whose `plan` call asks for `markdown`, drafted at `path`, to be approved,
/// and returns that call's id.
pub fn ask_plan_review(session: &mut Session, path: &str, markdown: &str) -> uuid::Uuid {
    use miso_core::types::{apply_certain_decider, apply_start_assistant_turn};
    let call = session.turns().len();
    apply_start_assistant_turn(session).unwrap();
    let id = apply_decider(session, |s| {
        s.append_provider_tool_call(
            format!("fp{call}"),
            format!("call_p{call}"),
            "plan",
            r#"{"action":"request_approval"}"#,
        )
    })
    .unwrap();
    apply_decider(session, |s| {
        s.request_plan_review(PlanReview {
            tool_item_id: id,
            review_id: uuid::Uuid::new_v4(),
            path: path.into(),
            markdown: markdown.into(),
        })
    })
    .unwrap();
    assert!(apply_certain_decider(session, |s| s.await_tool_response()));
    id
}

/// A delegated child of `root` running `definition`, waiting on one shell call's approval.
pub fn waiting_child(root: &Session, definition: &str) -> Session {
    approving_child(root, definition).0
}

/// A delegated child of `root` running `definition` with one shell call awaiting approval, and
/// that call's id.
pub fn approving_child(root: &Session, definition: &str) -> (Session, Vec<uuid::Uuid>) {
    let metadata = child_with_outcome(root, definition, None)
        .delegation()
        .expect("a delegated child")
        .clone();
    let (session, ids) = approving(1);
    (Session::delegated_from(session, metadata), ids)
}

/// The reply to a request that took effect and changed nothing durable, with `outcome`.
pub fn accepted(outcome: miso_core::protocol::Outcome) -> miso_core::protocol::Reply {
    miso_core::protocol::Reply::Accepted {
        seqs: std::ops::RangeInclusive::new(1, 0),
        outcome: Some(outcome),
    }
}

/// The prompt a received request answers: the Session that owns it and the tool item.
type PromptTarget = Option<(uuid::Uuid, uuid::Uuid)>;

/// A request received and not yet answered.
struct Held {
    id: miso_core::protocol::RequestId,
    submission: Option<uuid::Uuid>,
    prompt: PromptTarget,
}

/// What the Agent receives from a test UI: each request's Action, with the Session it names.
/// A request stays pending until the test answers it with `reply_to`; the answer arrives at the
/// store's next drain, as a Daemon's does.
pub struct ActionReceiver {
    wire: FakeConnection,
    /// How many of the calls sent have been read.
    read: usize,
    held: Vec<Held>,
}

impl ActionReceiver {
    /// A receiver of the requests a store sent over `wire`.
    pub fn over(wire: FakeConnection) -> Self {
        Self {
            wire,
            read: 0,
            held: Vec::new(),
        }
    }

    /// The Daemon answers the latest file search with `paths`; it arrives at the store's next
    /// drain.
    pub fn finds_files(&self, paths: &[&str]) {
        let call = self
            .wire
            .sent()
            .into_iter()
            .rfind(|message| matches!(message.call, ClientCall::Files(_)))
            .expect("a file search was asked for");
        self.wire.arrive(answered(
            call.id,
            ServerResult::Files(
                paths
                    .iter()
                    .copied()
                    .map(miso_core::file_search::FileReference::from_path)
                    .collect(),
            ),
        ));
    }

    /// Has the Client asked the Daemon to shut down.
    pub fn shutdown_asked(&self) -> bool {
        self.wire
            .sent()
            .iter()
            .any(|message| matches!(message.call, ClientCall::Shutdown(_)))
    }

    /// The next request: its Request Id, target Session and Action.
    fn next_request(
        &mut self,
    ) -> Result<
        (
            miso_core::protocol::RequestId,
            uuid::Uuid,
            miso_core::protocol::Action,
        ),
        tokio::sync::mpsc::error::TryRecvError,
    > {
        let sent = self.wire.sent();
        // Calls that are not requests (a file search, a git probe) are not the Agent's.
        while let Some(message) = sent.get(self.read) {
            self.read += 1;
            if let ClientCall::Request(params) = &message.call {
                return Ok((message.id, params.session_id, params.action.clone()));
            }
        }
        Err(tokio::sync::mpsc::error::TryRecvError::Empty)
    }

    /// The next request's target Session and Action.
    pub fn try_recv_to(
        &mut self,
    ) -> Result<(uuid::Uuid, miso_core::protocol::Action), tokio::sync::mpsc::error::TryRecvError>
    {
        let (id, session_id, action) = self.next_request()?;
        let submission = match &action {
            miso_core::protocol::Action::SubmitComposer { submission_id, .. }
            | miso_core::protocol::Action::SubmitShell { submission_id, .. } => {
                Some(*submission_id)
            }
            _ => None,
        };
        let prompt = match &action {
            miso_core::protocol::Action::ToolApproval { tool_item_id, .. } => {
                Some((session_id, *tool_item_id))
            }
            miso_core::protocol::Action::QuestionResponse(response) => {
                Some((response.id.session_id, response.id.tool_item_id))
            }
            _ => None,
        };
        self.held.push(Held {
            id,
            submission,
            prompt,
        });
        Ok((session_id, action))
    }

    /// The next request's Action.
    pub fn try_recv(
        &mut self,
    ) -> Result<miso_core::protocol::Action, tokio::sync::mpsc::error::TryRecvError> {
        self.try_recv_to().map(|(_, action)| action)
    }

    /// The Request Id of the request received last.
    pub fn last_request_id(&self) -> Option<miso_core::protocol::RequestId> {
        self.held.last().map(|held| held.id)
    }

    /// Answers `held` with `reply`.
    fn answer(&self, held: &Held, reply: miso_core::protocol::Reply) {
        self.wire
            .arrive(answered(held.id, ServerResult::Reply(reply)));
    }

    /// Answers the received request `id` with `reply`.
    pub fn reply_to(&self, id: miso_core::protocol::RequestId, reply: miso_core::protocol::Reply) {
        for held in self.held.iter().filter(|held| held.id == id) {
            self.answer(held, reply.clone());
        }
    }

    /// Answers the latest received decision or answer for tool item `tool_item_id` of Session
    /// `session_id`; panics if none was received.
    pub fn reply_to_prompt(
        &self,
        session_id: uuid::Uuid,
        tool_item_id: uuid::Uuid,
        reply: miso_core::protocol::Reply,
    ) {
        let held = self
            .held
            .iter()
            .rev()
            .find(|held| held.prompt == Some((session_id, tool_item_id)))
            .unwrap_or_else(|| panic!("no received request answered prompt {tool_item_id}"));
        self.answer(held, reply);
    }

    /// Answers the received request that carried submission `id`; panics if none did.
    pub fn reply_to_submission(&self, id: uuid::Uuid, reply: miso_core::protocol::Reply) {
        let held = self
            .held
            .iter()
            .find(|held| held.submission == Some(id))
            .unwrap_or_else(|| panic!("no received request carried submission {id}"));
        self.answer(held, reply);
    }
}

/// The Cancel the UI sends for `session`: it names the Session's latest turn.
pub fn cancel_of(session: &Session) -> miso_core::protocol::Action {
    miso_core::protocol::Action::Cancel {
        turn_id: session.current_turn_id(),
    }
}
