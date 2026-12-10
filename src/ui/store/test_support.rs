//! Test fixture: a real `LiveSession` over a throwaway store, standing in for the Agent.

use crate::agent::live_session::{LiveSession, SessionView, StartupSessionMode};
use crate::agent::types::apply_certain_decider;
use crate::agent::types::{
    AssignmentProvenance, AssistantTurn, DelegatedAssignment, DelegationMetadata, Item, RunOutcome,
    Session, ToolItem, ToolItemStatus, Turn, TurnStatus,
};
use crate::ui::store::AgentStore;
use crate::ui::store::agent::children_slice;
use std::sync::Arc;

pub(crate) struct LiveFixture {
    pub live: LiveSession,
    pub view: SessionView,
    _dir: tempfile::TempDir,
}

impl LiveFixture {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let project =
            crate::project::Project::from_cwd(std::path::Path::new("/tmp/projects/miso")).unwrap();
        let store = crate::session_store::SessionStore::for_test(dir.path().into(), project);
        let (mut live, view) = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
        // Pin the starting provider: the UI tests that pick models assume the OpenAI one.
        let mut session = live.session().clone();
        crate::agent::types::apply_model(&mut session, crate::config::Config::on_openai().model);
        live.publish_for_test(&session);
        Self {
            live,
            view,
            _dir: dir,
        }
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
    fixture
        .live
        .edit_for_test(|root| root.live_mut().put_child(child));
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
    assert!(
        fixture
            .live
            .edit_for_test(|root| apply_certain_decider(root, |s| s.import_child_result(settled)))
    );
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
            shell: None,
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
    let metadata = child_with_outcome(root, definition, None)
        .delegation()
        .expect("a delegated child")
        .clone();
    Session::delegated_from(approving(1).0, metadata)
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

/// What the Agent receives from a test UI: each request's Action, with the Session it names.
/// The receiver keeps each request's reply sender, so a request stays pending until the test
/// answers it with `reply_to` (a dropped sender would settle it as failed).
pub(crate) struct ActionReceiver {
    commands: tokio::sync::mpsc::UnboundedReceiver<crate::agent::protocol::Command>,
    held: Vec<(
        crate::agent::protocol::RequestId,
        Option<uuid::Uuid>,
        crate::agent::protocol::ReplySender,
        PromptTarget,
    )>,
}

impl ActionReceiver {
    /// The next request's target Session and Action.
    pub(crate) fn try_recv_to(
        &mut self,
    ) -> Result<(uuid::Uuid, crate::agent::protocol::Action), tokio::sync::mpsc::error::TryRecvError>
    {
        match self.commands.try_recv()? {
            crate::agent::protocol::Command::Request {
                request_id,
                session_id,
                reply,
                action,
            } => {
                let submission_id = match &action {
                    crate::agent::protocol::Action::SubmitComposer { submission_id, .. } => {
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
                self.held.push((request_id, submission_id, reply, prompt));
                Ok((session_id, action))
            }
            other => panic!("the UI sent {other:?}, not a request"),
        }
    }

    /// The next request's Action.
    pub(crate) fn try_recv(
        &mut self,
    ) -> Result<crate::agent::protocol::Action, tokio::sync::mpsc::error::TryRecvError> {
        self.try_recv_to().map(|(_, action)| action)
    }

    /// The Request Id of the request received last.
    pub(crate) fn last_request_id(&self) -> Option<crate::agent::protocol::RequestId> {
        self.held.last().map(|(id, ..)| *id)
    }

    /// Answers the received request `id` with `reply`.
    pub(crate) fn reply_to(
        &self,
        id: crate::agent::protocol::RequestId,
        reply: crate::agent::protocol::Reply,
    ) {
        for (held, _, sender, _) in &self.held {
            if *held == id {
                sender.send(reply.clone());
            }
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
        let (_, _, sender, _) = self
            .held
            .iter()
            .rev()
            .find(|(_, _, _, prompt)| *prompt == Some((session_id, tool_item_id)))
            .unwrap_or_else(|| panic!("no received request answered prompt {tool_item_id}"));
        sender.send(reply);
    }

    /// Answers the received request that carried submission `id`; panics if none did.
    pub(crate) fn reply_to_submission(&self, id: uuid::Uuid, reply: crate::agent::protocol::Reply) {
        let (_, _, sender, _) = self
            .held
            .iter()
            .find(|(_, held, ..)| *held == Some(id))
            .unwrap_or_else(|| panic!("no received request carried submission {id}"));
        sender.send(reply);
    }
}

/// The Cancel the UI sends for `session`: it names the Session's latest turn.
pub(crate) fn cancel_of(session: &Session) -> crate::agent::protocol::Action {
    crate::agent::protocol::Action::Cancel {
        turn_id: session.current_turn_id(),
    }
}

/// A command sink for an Agent Store and the receiver a test reads its requests from.
pub(crate) fn command_channel() -> (crate::ui::store::agent::AgentCommandSink, ActionReceiver) {
    let (sink, receiver) = tokio::sync::mpsc::unbounded_channel();
    (
        sink,
        ActionReceiver {
            commands: receiver,
            held: Vec::new(),
        },
    )
}
