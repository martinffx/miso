//! Test fixture: a real `LiveSession` over a throwaway store, standing in for the Agent.

use crate::agent::live_session::{LiveSession, StartupSessionMode};
use crate::agent::types::{
    AssignmentProvenance, AssistantTurn, DelegatedAssignment, DelegationMetadata, Item, RunOutcome,
    Session, ToolItem, ToolItemStatus, Turn, TurnStatus,
};
use crate::agent::types::{UserMessage, apply_certain_decider, apply_decider};
use crate::client::Inbound;
use crate::identity::Same;
use crate::protocol::{
    ChildSnapshot, ClientCall, OpenParams, OpenStart, ServerMessage, ServerResult, Snapshot, Update,
};
use crate::session_store::log::Seq;
use crate::ui::store::AgentStore;
use crate::ui::store::agent::children_slice;
use crate::ui::store::agent::remote::fake::FakeConnection;
use std::sync::Arc;

/// Rejects a user turn `text` back to the user, leaving it a Pending Restoration.
pub(crate) fn rejected_turn(session: &mut Session, text: &str) -> crate::agent::types::TurnId {
    let id = apply_decider(session, |s| {
        s.create_pending_user_turn(UserMessage::new(text))
    })
    .unwrap();
    apply_decider(session, |s| s.reject_user_turn(id)).unwrap();
    id
}

/// The open a test Client made.
pub(crate) fn open_params() -> OpenParams {
    OpenParams {
        start: OpenStart::New,
        cwd: std::path::PathBuf::from("/tmp/projects/miso"),
        env: Default::default(),
    }
}

/// `result` arriving as the Daemon's answer to call `id`.
pub(crate) fn answered(id: uuid::Uuid, result: ServerResult) -> Inbound {
    Inbound::Message(ServerMessage::Result { id, result })
}

/// A store whose Agent is a fake Daemon connection holding an empty Session: it sees that
/// Session and sends over `wire`.
pub(crate) fn detached_over(wire: &FakeConnection) -> AgentStore {
    let snapshot = Snapshot::of(0, Session::default(), Vec::new());
    AgentStore::remote(Box::new(wire.clone()), open_params(), snapshot)
}

/// A store over a fake Daemon connection nobody reads or answers, for the tests whose Agent
/// does nothing.
pub(crate) fn detached() -> AgentStore {
    detached_over(&FakeConnection::default())
}

/// The connection drops: sends fail, and the store sees the stream end on its next drain, finds
/// it cannot connect again and is lost.
pub(crate) fn disconnect(wire: &FakeConnection, store: &mut AgentStore) {
    wire.stop();
    wire.arrive(Inbound::Disconnected(None));
    store.drain_inbound();
}

/// The Agent stood in for by a real `LiveSession`. `store()` is a Client over a fake Daemon
/// connection: each `edit`/`publish` reaches it as one protocol Snapshot, which the store folds
/// on its next `drain_inbound` and shows on the next `pin_root`. A test edit is not a log line,
/// so the Snapshot is the message that carries it.
pub(crate) struct LiveFixture {
    pub live: LiveSession,
    pub wire: FakeConnection,
    seq: Seq,
    _dir: tempfile::TempDir,
}

impl LiveFixture {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let project =
            crate::project::Project::from_cwd(std::path::Path::new("/tmp/projects/miso")).unwrap();
        let store = crate::session_store::SessionStore::for_test(dir.path().into(), project);
        let mut live = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
        // Pin the starting provider: the UI tests that pick models assume the OpenAI one.
        let mut session = live.session().clone();
        crate::agent::types::apply_model(&mut session, crate::config::Config::on_openai().model);
        live.publish_for_test(&session);
        Self {
            live,
            wire: FakeConnection::default(),
            seq: 0,
            _dir: dir,
        }
    }

    /// A store over the fake connection, attached to the Session as it is now.
    pub fn store(&self) -> AgentStore {
        AgentStore::remote(Box::new(self.wire.clone()), open_params(), self.snapshot())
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
    pub fn live_change(&mut self, change: crate::agent::types::LiveChange) {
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
    pub fn stream(&mut self, delta: crate::agent::types::event::LiveDelta) {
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
    pub fn child_live_change(
        &mut self,
        child: uuid::Uuid,
        change: crate::agent::types::LiveChange,
    ) {
        let updated = self
            .live
            .session()
            .live()
            .children()
            .iter()
            .find(|(id, _)| *id == child)
            .map(|(_, listed)| listed.apply_live(&change))
            .expect("the root lists the child");
        self.live
            .edit_for_test(|root| root.live_mut().put_child(updated));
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
    pub fn child_stream(
        &mut self,
        child: uuid::Uuid,
        delta: crate::agent::types::event::LiveDelta,
    ) {
        let updated = self
            .live
            .session()
            .live()
            .children()
            .iter()
            .find(|(id, _)| *id == child)
            .map(|(_, listed)| listed.stream(&delta).expect("a delta the child takes"))
            .expect("the root lists the child");
        self.live
            .edit_for_test(|root| root.live_mut().put_child(updated));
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
            .edit_for_test(|current| current.live_mut().reset_for_new_session());
        self.live.publish_for_test(session);
        self.seq += 1;
        self.wire.reconnects_with(Ok(self.snapshot()));
        self.wire.arrive(Inbound::Disconnected(None));
        self.queue_progress();
    }

    /// The Session as a Snapshot, as a Client receives it: its live state as Live Changes and a
    /// snapshot per child listed, sent as JSON so what the wire drops (the live state a Snapshot
    /// does not carry, a child that is not delegated) never reaches the store.
    fn snapshot(&self) -> Snapshot {
        let session = self.live.session().clone();
        let children = session
            .live()
            .children()
            .iter()
            .map(|(id, child)| ChildSnapshot::of(*id, 0, child.clone(), child.live()))
            .collect();
        let snapshot = Snapshot::of(self.seq, session, children);
        serde_json::from_value(serde_json::to_value(&snapshot).unwrap()).unwrap()
    }

    /// Queues the tool progress the Daemon sends right after a Snapshot, which is the only way
    /// it reaches a Client: the root's, then each listed child's.
    fn queue_progress(&self) {
        let session = self.live.session();
        let root = (session.id(), crate::protocol::progress(session, self.seq));
        let children = session
            .live()
            .children()
            .iter()
            .map(|(id, child)| (*id, crate::protocol::progress(child, 0)));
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
    fn send_snapshot(&mut self) {
        self.seq += 1;
        let snapshot = self.snapshot();
        self.wire.arrive(answered(
            uuid::Uuid::new_v4(),
            ServerResult::Snapshot(Box::new(snapshot)),
        ));
        self.queue_progress();
    }
}

/// A delegated child of `root` running `definition`, settled with `outcome` if given.
pub(crate) fn child_with_outcome(
    root: &Session,
    definition: &str,
    outcome: Option<RunOutcome>,
) -> Session {
    Session::delegated(
        Default::default(),
        DelegationMetadata::new(
            root.id(),
            "spawn".into(),
            definition.into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "assignment".into(),
            },
            format!("{definition} label"),
        )
        .with_outcome(outcome),
    )
}

/// A clone of `session` with its delegation outcome replaced, keeping the same session id: the
/// shape a later published version of the same child arrives in.
pub(crate) fn with_outcome(session: &Session, outcome: Option<RunOutcome>) -> Session {
    let metadata = session
        .delegation()
        .expect("session under test is always delegated")
        .clone()
        .with_outcome(outcome);
    Session::delegated_from(session.clone(), metadata)
}

/// Plays the Agent: lists `child` in the root's live state and publishes, then has `store` pin
/// the root and read its children. Reports whether the children slice moved, read through `children_slice`.
pub(crate) fn publish_child(
    fixture: &mut LiveFixture,
    store: &mut AgentStore,
    child: Session,
) -> bool {
    fixture.edit(|root| root.live_mut().put_child(child));
    store.drain_inbound();
    store.pin_root();
    let before = children_slice(store.state());
    store.observe_children();
    !Arc::ptr_eq(&before, &children_slice(store.state()))
}

/// Plays the Agent: the root's turns now carry `settled`'s result, published; `store` pins the
/// root and reconciles its children. Reports whether the children slice moved, read through `children_slice`.
pub(crate) fn deliver(
    fixture: &mut LiveFixture,
    store: &mut AgentStore,
    settled: &Session,
) -> bool {
    assert!(fixture.edit(|root| apply_certain_decider(root, |s| s.import_child_result(settled))));
    store.drain_inbound();
    store.pin_root();
    let before = children_slice(store.state());
    store.record_delivered_results();
    !Arc::ptr_eq(&before, &children_slice(store.state()))
}

/// An assistant turn still streaming, with one running shell call `item_id`.
pub(crate) fn running_tool_turn(item_id: uuid::Uuid) -> Turn {
    Turn::Assistant(AssistantTurn::for_test(
        TurnStatus::Streaming,
        chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
        vec![Item::Tool(
            ToolItem::fixture("shell", "{}", ToolItemStatus::Running, None).with_id(item_id),
        )],
    ))
}

/// The input of a question call asking one question.
pub(crate) const QUESTION_INPUT: &str =
    r#"{"questions":[{"id":"q","question":"Choose?","options":[{"label":"Yes"}]}]}"#;

/// A gate request for `pwd`, waiting on approval.
pub(crate) fn gate_request() -> crate::tool::GateRequest {
    crate::tool::GateRequest {
        arguments: serde_json::json!({"command": "pwd"}),
        approval: Some(crate::tool::ApprovalRequest {
            subject: crate::tool::ApprovalSubject::Other,
            title: "Run shell command".into(),
            details: serde_json::json!({"command": "pwd"}),
        }),
        exclusive_resource: None,
    }
}

/// A Session whose response is complete with `calls` shell calls waiting for approval.
pub(crate) fn approving(calls: usize) -> (Session, Vec<uuid::Uuid>) {
    use crate::agent::types::{apply_certain_decider, apply_decider, apply_start_assistant_turn};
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
pub(crate) fn ask(session: &mut Session, index: usize) -> uuid::Uuid {
    use crate::agent::types::apply_decider;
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
pub(crate) fn asking(questions: usize) -> (Session, Vec<uuid::Uuid>) {
    use crate::agent::types::{apply_certain_decider, apply_start_assistant_turn};
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let ids = (0..questions).map(|i| ask(&mut session, i)).collect();
    assert!(apply_certain_decider(&mut session, |s| s.await_tool_response()));
    (session, ids)
}

/// A delegated child of `root` running `definition`, waiting on one shell call's approval.
pub(crate) fn waiting_child(root: &Session, definition: &str) -> Session {
    approving_child(root, definition).0
}

/// A delegated child of `root` running `definition` with one shell call awaiting approval, and
/// that call's id.
pub(crate) fn approving_child(root: &Session, definition: &str) -> (Session, Vec<uuid::Uuid>) {
    let metadata = child_with_outcome(root, definition, None)
        .delegation()
        .expect("a delegated child")
        .clone();
    let (session, ids) = approving(1);
    (Session::delegated_from(session, metadata), ids)
}

/// A Skill catalog discovered from `SKILL.md` packages written under `root`: each is `(name,
/// extra front matter lines)`, the extra ending in a line break when present.
pub(crate) fn skill_catalog(
    root: &std::path::Path,
    packages: &[(&str, &str)],
) -> crate::skills::SkillCatalog {
    for (name, extra) in packages {
        let package = root.join(".agents/skills").join(name);
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(
            package.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: Review code\n{extra}---\nBody"),
        )
        .unwrap();
    }
    crate::skills::SkillCatalog::discover(None, root, None, &crate::config::ToolLimits::default())
}

/// The reply to a request that took effect and changed nothing durable, with `outcome`.
pub(crate) fn accepted(outcome: crate::agent::protocol::Outcome) -> crate::agent::protocol::Reply {
    crate::agent::protocol::Reply::Accepted {
        seqs: std::ops::RangeInclusive::new(1, 0),
        outcome: Some(outcome),
    }
}

/// The prompt a received request answers: the Session that owns it and the tool item.
type PromptTarget = Option<(uuid::Uuid, uuid::Uuid)>;

/// A request received and not yet answered.
struct Held {
    id: crate::agent::protocol::RequestId,
    submission: Option<uuid::Uuid>,
    prompt: PromptTarget,
}

/// What the Agent receives from a test UI: each request's Action, with the Session it names.
/// A request stays pending until the test answers it with `reply_to`; the answer arrives at the
/// store's next drain, as a Daemon's does.
pub(crate) struct ActionReceiver {
    wire: FakeConnection,
    /// How many of the calls sent have been read.
    read: usize,
    held: Vec<Held>,
}

impl ActionReceiver {
    /// A receiver of the requests a store sent over `wire`.
    pub(crate) fn over(wire: FakeConnection) -> Self {
        Self {
            wire,
            read: 0,
            held: Vec::new(),
        }
    }

    /// The Daemon answers the latest file search with `paths`; it arrives at the store's next
    /// drain.
    pub(crate) fn finds_files(&self, paths: &[&str]) {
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
                    .map(crate::file_search::FileReference::from_path)
                    .collect(),
            ),
        ));
    }

    /// Has the Client asked the Daemon to shut down.
    pub(crate) fn shutdown_asked(&self) -> bool {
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
            crate::agent::protocol::RequestId,
            uuid::Uuid,
            crate::agent::protocol::Action,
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
    pub(crate) fn try_recv_to(
        &mut self,
    ) -> Result<(uuid::Uuid, crate::agent::protocol::Action), tokio::sync::mpsc::error::TryRecvError>
    {
        let (id, session_id, action) = self.next_request()?;
        let submission = match &action {
            crate::agent::protocol::Action::SubmitComposer { submission_id, .. }
            | crate::agent::protocol::Action::SubmitShell { submission_id, .. } => {
                Some(*submission_id)
            }
            _ => None,
        };
        let prompt = match &action {
            crate::agent::protocol::Action::ToolApproval { tool_item_id, .. } => {
                Some((session_id, *tool_item_id))
            }
            crate::agent::protocol::Action::QuestionResponse(response) => {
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
    pub(crate) fn try_recv(
        &mut self,
    ) -> Result<crate::agent::protocol::Action, tokio::sync::mpsc::error::TryRecvError> {
        self.try_recv_to().map(|(_, action)| action)
    }

    /// The Request Id of the request received last.
    pub(crate) fn last_request_id(&self) -> Option<crate::agent::protocol::RequestId> {
        self.held.last().map(|held| held.id)
    }

    /// Answers `held` with `reply`.
    fn answer(&self, held: &Held, reply: crate::agent::protocol::Reply) {
        self.wire
            .arrive(answered(held.id, ServerResult::Reply(reply)));
    }

    /// Answers the received request `id` with `reply`.
    pub(crate) fn reply_to(
        &self,
        id: crate::agent::protocol::RequestId,
        reply: crate::agent::protocol::Reply,
    ) {
        for held in self.held.iter().filter(|held| held.id == id) {
            self.answer(held, reply.clone());
        }
    }

    /// Answers the latest received decision or answer for tool item `tool_item_id` of Session
    /// `session_id`; panics if none was received.
    pub(crate) fn reply_to_prompt(
        &self,
        session_id: uuid::Uuid,
        tool_item_id: uuid::Uuid,
        reply: crate::agent::protocol::Reply,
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
    pub(crate) fn reply_to_submission(&self, id: uuid::Uuid, reply: crate::agent::protocol::Reply) {
        let held = self
            .held
            .iter()
            .find(|held| held.submission == Some(id))
            .unwrap_or_else(|| panic!("no received request carried submission {id}"));
        self.answer(held, reply);
    }
}

/// The Cancel the UI sends for `session`: it names the Session's latest turn.
pub(crate) fn cancel_of(session: &Session) -> crate::agent::protocol::Action {
    crate::agent::protocol::Action::Cancel {
        turn_id: session.current_turn_id(),
    }
}
