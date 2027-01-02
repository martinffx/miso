//! The remote transport, driven through a fake Daemon connection: what arrives is queued, what the
//! store sends is recorded, and the assertions read the store's selectors and its actions.

use super::fake::FakeConnection;
use super::*;
use crate::agent::{AgentStore, SubmissionSource, awaiting, mode, model_name, replies_settled};
use chrono::Utc;
use miso_client::{Opened, ServerError};
use miso_core::config::{ConfigState, ModelId, SavedDefaults, ToolLimits};
use miso_core::identity::Same;
use miso_core::project::SessionOrigin;
use miso_core::protocol::{PreparationFailure, PreparationFailureReason};
use miso_core::session_log::{LogLine, Seq};
use miso_core::todo::{TodoItem, TodoStatus};
use miso_core::types::event::LiveDelta;
use miso_core::types::event::{SessionDraft, SessionEvent};
use miso_core::types::{Effort, Item, RawSession, Session};
use std::collections::BTreeMap;
use std::num::{NonZeroU64, NonZeroUsize};
use std::path::PathBuf;
use std::sync::Arc;

/// A store over a fake Daemon connection, attached to `root`.
pub(super) struct Rig {
    pub(super) store: AgentStore,
    pub(super) wire: FakeConnection,
    pub(super) root: Uuid,
}

impl Rig {
    pub(super) fn new() -> Self {
        Self::over(snapshot(Session::default()))
    }

    pub(super) fn over(snapshot: Snapshot) -> Self {
        let wire = FakeConnection::default();
        let root = snapshot.session.id();
        let store = AgentStore::remote(Box::new(wire.clone()), open(), snapshot);
        Self { store, wire, root }
    }

    /// The next reconnect succeeds with an empty Snapshot of the root.
    pub(super) fn reconnects(&self) {
        let mut session = Session::default();
        session.set_id_for_test(self.root);
        self.wire.reconnects_with(Ok(snapshot(session)));
    }

    /// Delivers `inbound` and runs the frame's drain and pin.
    pub(super) fn receive(&mut self, inbound: Inbound) {
        self.wire.arrive(inbound);
        crate::test_support::drain_load(&mut self.store);
        self.store.pin_root();
    }

    pub(super) fn update(&mut self, update: Update) {
        self.receive(updated(self.root, update));
    }

    fn commit(&mut self, lines: Vec<LogLine>) {
        self.update(Update::Committed { lines });
    }

    pub(super) fn session(&self) -> Excerpt {
        self.store.root().expect("pinned").clone()
    }

    /// The calls the store sent, oldest first.
    pub(super) fn calls(&self) -> Vec<ClientMessage> {
        self.wire.sent()
    }

    /// Answers call `id` with `reply`.
    fn reply(&mut self, id: RequestId, reply: Reply) {
        self.receive(answer(id, ServerResult::Reply(reply)));
    }
}

fn open() -> OpenParams {
    OpenParams {
        start: OpenStart::New,
        cwd: PathBuf::from("/work"),
        env: BTreeMap::new(),
    }
}

pub(super) fn snapshot(session: Session) -> Snapshot {
    Snapshot {
        seq: 0,
        session,
        live: Vec::new(),
        context_breakdown: None,
        subagents: Vec::new(),
        mcp: None,
        project_servers: None,
        sandbox: None,
        provider_pause: None,
    }
}

fn updated(session_id: Uuid, update: Update) -> Inbound {
    Inbound::Message(ServerMessage::SessionUpdate { session_id, update })
}

fn answer(id: RequestId, result: ServerResult) -> Inbound {
    Inbound::Message(ServerMessage::Result { id, result })
}

fn line(seq: Seq, event: SessionEvent) -> LogLine {
    LogLine {
        seq,
        at: Utc::now(),
        request_id: None,
        event,
        end: true,
    }
}

fn todos(texts: &[&str]) -> SessionEvent {
    SessionEvent::SessionSet(SessionField::Todos(
        texts
            .iter()
            .map(|text| TodoItem {
                content: (*text).to_owned(),
                status: TodoStatus::Todo,
            })
            .collect(),
    ))
}

fn todo_texts(session: &Excerpt) -> Vec<String> {
    session
        .todos()
        .iter()
        .map(|todo| todo.content.clone())
        .collect()
}

fn restoration(text: &str) -> RestoredUserTurn {
    RestoredUserTurn {
        turn_id: Uuid::new_v4(),
        items: vec![text.to_owned()],
    }
}

fn restorations(turns: &[RestoredUserTurn]) -> SessionEvent {
    SessionEvent::SessionSet(SessionField::Restorations(turns.iter().cloned().collect()))
}

/// The session as a Client receives it: the stored form, with no runtime settings.
/// A root with one user turn: it has a Session Log, so a reconnect resumes it.
fn with_a_turn(mut session: Session) -> Session {
    session
        .turns_mut_for_test()
        .push(miso_core::types::Turn::User(
            miso_core::types::UserTurn::for_test(
                Uuid::new_v4(),
                Utc::now(),
                &["hi"],
                miso_core::types::UserTurnStatus::Done,
            ),
        ));
    session
}

fn over_the_wire(session: &Session) -> Session {
    let raw: RawSession = serde_json::from_value(serde_json::to_value(session).unwrap()).unwrap();
    Session::try_from(raw).unwrap()
}

/// The Saved Defaults a config load starts from, with the built-in defaults.
pub(super) fn saved_defaults() -> SavedDefaults {
    (*saved("openai/gpt-5.5", None).saved).clone()
}

fn saved(model: &str, effort: Option<Effort>) -> Arc<ConfigState> {
    let saved = SavedDefaults {
        theme: "default".into(),
        model: model.parse().unwrap(),
        mode: "code".into(),
        reasoning_effort: effort,
        log_level: "info".into(),
        max_concurrent_agents: NonZeroUsize::new(2).unwrap(),
        file_reference_git_timeout_ms: NonZeroU64::new(2000).unwrap(),
        tool_limits: ToolLimits::default(),
        shell_rules: Vec::new(),
        read_roots: Vec::new(),
        decision_model: None,
        auto_approval: false,
        verbosity: Default::default(),
        cursor: Default::default(),
        flush_on_exit: false,
        update: Default::default(),
        sandbox_mode: Default::default(),
        projects: Default::default(),
        project_servers: Default::default(),
        disabled_servers: Default::default(),
    };
    Arc::new(ConfigState::new(
        saved,
        BTreeMap::new(),
        std::path::Path::new("/tmp/miso.toml"),
    ))
}

fn spell(model: &ModelId) -> String {
    model.to_string()
}

/// The request a call carries, and its Request Id.
fn request(call: &ClientMessage) -> (RequestId, &RequestParams) {
    match &call.call {
        ClientCall::Request(params) => (call.id, params),
        other => panic!("expected a request, got {other:?}"),
    }
}

// ---- folding ----

#[test]
fn the_snapshot_the_store_starts_from_is_its_root() {
    let mut session = Session::default();
    session = session
        .fold(&todos(&["first"]))
        .expect("a Session folds a checklist");
    let rig = Rig::over(Snapshot {
        seq: 4,
        session,
        live: vec![LiveChange::Mode("plan".into())],
        context_breakdown: None,
        subagents: Vec::new(),
        mcp: None,
        project_servers: None,
        sandbox: None,
        provider_pause: None,
    });

    assert_eq!(rig.store.root().map(Excerpt::id), Some(rig.root));
    assert_eq!(todo_texts(rig.store.root().unwrap()), ["first"]);
    assert_eq!(mode(&rig.store, "startup"), "plan");
}

#[test]
fn an_update_that_changes_nothing_publishes_nothing() {
    let mut rig = Rig::new();
    rig.commit(vec![line(1, todos(&["a"]))]);
    rig.update(Update::Live {
        after_seq: 1,
        change: LiveChange::Mode("plan".into()),
    });
    let before = rig.session();

    // The same checklist again, a new line; the same mode again.
    rig.commit(vec![line(2, todos(&["a"]))]);
    rig.update(Update::Live {
        after_seq: 2,
        change: LiveChange::Mode("plan".into()),
    });

    assert!(before.same(&rig.session()));
}

#[test]
fn the_model_comes_from_the_stored_settings_and_the_effort_from_the_saved_config() {
    let mut stored = Session::default();
    stored = stored
        .fold(&SessionEvent::SessionSet(SessionField::Model(Some(
            "openai/gpt-5.5".parse().unwrap(),
        ))))
        .unwrap();
    let mut rig = Rig::over(snapshot(over_the_wire(&stored)));
    assert_eq!(model_name(&rig.store, "startup", spell), "openai/gpt-5.5");

    // A switch is a committed line; the effort arrives with the config.
    rig.commit(vec![line(
        1,
        SessionEvent::SessionSet(SessionField::Model(Some(
            "openai/gpt-6.1-sol".parse().unwrap(),
        ))),
    )]);
    rig.update(Update::Live {
        after_seq: 1,
        change: LiveChange::Config(saved("openai/gpt-5.5", Some(Effort::High))),
    });

    assert_eq!(
        model_name(&rig.store, "startup", spell),
        "openai/gpt-6.1-sol"
    );
    assert_eq!(
        rig.session().settings().reasoning_effort,
        Some(Effort::High)
    );
}

#[test]
fn a_session_with_no_stored_model_takes_the_saved_one() {
    let mut rig = Rig::new();

    rig.update(Update::Live {
        after_seq: 0,
        change: LiveChange::Config(saved("openai/gpt-6.1-sol", None)),
    });

    assert_eq!(
        model_name(&rig.store, "startup", spell),
        "openai/gpt-6.1-sol"
    );
}

// ---- closed and lagged ----

#[test]
fn lagged_attaches_again_and_the_snapshot_replaces_the_copy() {
    let mut rig = Rig::new();
    rig.commit(vec![line(1, todos(&["stale"]))]);

    rig.update(Update::Lagged);

    let calls = rig.calls();
    let [attach] = calls.as_slice() else {
        panic!("expected one call, got {calls:?}");
    };
    assert_eq!(
        attach.call,
        ClientCall::Attach(AttachParams {
            plan_reviews: true,
            session_id: rig.root
        })
    );
    // What was queued behind the lag is older than the Snapshot.
    rig.commit(vec![line(2, todos(&["older"]))]);
    assert_eq!(todo_texts(&rig.session()), ["stale"]);

    let fresh = Session::default()
        .fold(&todos(&["fresh"]))
        .map(|mut session| {
            session.set_id_for_test(rig.root);
            session
        })
        .unwrap();
    rig.receive(answer(
        attach.id,
        ServerResult::Snapshot(Box::new(Snapshot {
            seq: 9,
            session: fresh,
            live: vec![LiveChange::Mode("plan".into())],
            context_breakdown: None,
            subagents: Vec::new(),
            mcp: None,
            project_servers: None,
            sandbox: None,
            provider_pause: None,
        })),
    ));
    assert_eq!(todo_texts(&rig.session()), ["fresh"]);
    assert_eq!(mode(&rig.store, "startup"), "plan");

    // The copy follows again, from the Snapshot's line.
    rig.commit(vec![line(9, todos(&["again"])), line(10, todos(&["next"]))]);
    assert_eq!(todo_texts(&rig.session()), ["next"]);
}

#[test]
fn closed_opens_the_root_again_then_attaches() {
    let mut rig = Rig::new();

    rig.update(Update::Closed);

    let calls = rig.calls();
    let [open_call] = calls.as_slice() else {
        panic!("expected one call, got {calls:?}");
    };
    let ClientCall::Open(params) = &open_call.call else {
        panic!("expected an open, got {open_call:?}");
    };
    assert_eq!(params.start, OpenStart::Resume { id: rig.root });
    assert_eq!(params.cwd, PathBuf::from("/work"));

    let origin = SessionOrigin::new("/work".into(), "/work".into()).unwrap();
    rig.receive(answer(
        open_call.id,
        ServerResult::Opened(Opened {
            session_id: rig.root,
            origin,
            catalogs: Box::default(),
        }),
    ));
    let calls = rig.calls();
    let attach = calls.last().unwrap();
    assert!(matches!(&attach.call, ClientCall::Attach(a) if a.session_id == rig.root));

    let reopened = Session::default()
        .fold(&todos(&["back"]))
        .map(|mut session| {
            session.set_id_for_test(rig.root);
            session
        })
        .unwrap();
    rig.receive(answer(
        attach.id,
        ServerResult::Snapshot(Box::new(snapshot(reopened))),
    ));
    assert_eq!(todo_texts(&rig.session()), ["back"]);
}

#[test]
fn a_reopen_the_daemon_refuses_ends_the_store() {
    let mut rig = Rig::new();
    rig.update(Update::Closed);
    let open_id = rig.calls()[0].id;

    rig.receive(Inbound::Message(ServerMessage::Error {
        id: Some(open_id),
        error: RpcError::Server(ServerError::NotFound {
            message: "no such Session".into(),
        }),
    }));

    assert!(rig.store.is_closed());
}

#[test]
fn lines_that_do_not_fold_attach_again() {
    let mut rig = Rig::new();

    rig.commit(unfoldable(1));

    let calls = rig.calls();
    assert!(matches!(
        calls.as_slice(),
        [ClientMessage {
            call: ClientCall::Attach(_),
            ..
        }]
    ));
}

#[test]
fn a_streamed_delta_reaches_the_shown_session() {
    let mut rig = Rig::new();
    let (turn_id, item_id) = (Uuid::new_v4(), Uuid::new_v4());

    for delta in [
        LiveDelta::AssistantTurnStarted {
            turn_id,
            started_at: Utc::now(),
        },
        LiveDelta::TextChunk {
            item_id,
            text: "hel".into(),
        },
        LiveDelta::TextChunk {
            item_id,
            text: "lo".into(),
        },
    ] {
        rig.update(Update::Delta {
            after_seq: 0,
            delta,
        });
    }

    let session = rig.session();
    let turn = session.turns().back().expect("the assistant turn started");
    assert_eq!(turn.id(), turn_id);
    let text: String = turn
        .as_assistant()
        .expect("an assistant turn")
        .items()
        .iter()
        .filter_map(|item| match &**item {
            Item::Response(response) => Some(response.text().into_owned()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "hello");
    assert!(rig.calls().is_empty(), "a delta that folds does not attach");
}

#[test]
fn a_client_folding_the_same_updates_keeps_the_agents_turn_output_tally() {
    use miso_core::provider::types::TokenCounts;
    use miso_core::types::event::SessionEvent;
    use miso_core::types::{CallCost, CallUsage, ContextFill};
    let (mut rig, mut agent) = (Rig::new(), Session::default());
    let (turn_id, item_id) = (Uuid::new_v4(), Uuid::new_v4());
    let usage = SessionEvent::UsageRecorded {
        model: None,
        usage: CallUsage {
            tokens: TokenCounts {
                output: 10,
                ..Default::default()
            },
            cost: CallCost::Unknown,
            context: ContextFill {
                used: 1,
                window: None,
            },
        },
    };
    let text = |text: &str| LiveDelta::TextChunk {
        item_id,
        text: text.into(),
    };

    for delta in [
        LiveDelta::AssistantTurnStarted {
            turn_id,
            started_at: Utc::now(),
        },
        text("12345678"),
    ] {
        agent = agent.stream(&delta).unwrap();
        rig.update(Update::Delta {
            after_seq: 0,
            delta,
        });
    }
    agent = agent.update(&usage).unwrap();
    rig.commit(vec![line(1, usage)]);
    let delta = text("1234");
    agent = agent.stream(&delta).unwrap();
    rig.update(Update::Delta {
        after_seq: 1,
        delta,
    });

    assert_eq!(agent.live().turn_output().tokens_for(turn_id), Some(11));
    assert_eq!(
        rig.session().live().turn_output(),
        agent.live().turn_output()
    );
}

#[test]
fn another_sessions_updates_are_not_the_roots() {
    let mut rig = Rig::new();
    let before = rig.session();

    rig.receive(updated(Uuid::new_v4(), Update::Closed));
    rig.receive(updated(
        Uuid::new_v4(),
        Update::Committed {
            lines: vec![line(1, todos(&["child"]))],
        },
    ));

    assert!(before.same(&rig.session()));
    assert!(rig.calls().is_empty());
}

// ---- the Client's own events ----

#[test]
fn a_dropped_connection_connects_again_resuming_the_root_and_takes_its_snapshot() {
    let mut rig = Rig::over(snapshot(with_a_turn(Session::default())));
    let mut session = Session::default().fold(&todos(&["kept"])).unwrap();
    session.set_id_for_test(rig.root);
    rig.wire.reconnects_with(Ok(snapshot(session)));

    rig.receive(Inbound::Disconnected(None));

    assert!(!rig.store.is_closed());
    assert_eq!(todo_texts(&rig.session()), ["kept"]);
    let reopened = rig.wire.reopened();
    assert_eq!(reopened.len(), 1);
    assert_eq!(reopened[0].start, OpenStart::Resume { id: rig.root });
    assert_eq!(reopened[0].cwd, open().cwd);
}

#[test]
fn a_request_unanswered_when_the_connection_drops_is_failed_and_not_sent_again() {
    let mut rig = Rig::new();
    assert!(
        rig.store
            .submit("hi".into(), SubmissionSource::Picker)
            .is_some()
    );
    assert!(rig.store.cancel(None));
    let sent = rig.calls().len();
    rig.reconnects();

    rig.receive(Inbound::Disconnected(None));

    assert!(!rig.store.is_closed());
    rig.store.drain_replies();
    assert_eq!(replies_settled(rig.store.state()), 1);
    assert_eq!(rig.calls().len(), sent, "nothing was sent again");
}

#[test]
fn a_dropped_connection_on_a_root_without_turns_opens_a_new_one() {
    let mut rig = Rig::new();
    rig.reconnects();

    rig.receive(Inbound::Disconnected(None));

    assert!(!rig.store.is_closed());
    let reopened = rig.wire.reopened();
    assert_eq!(reopened.len(), 1);
    assert_eq!(reopened[0].start, OpenStart::New);
    assert_eq!(reopened[0].cwd, open().cwd);
}

#[test]
fn a_restart_on_a_root_without_turns_reconnects_to_a_new_root() {
    let mut rig = Rig::new();
    rig.store.restart();
    let new = Session::default();
    let new_id = new.id();
    rig.wire.reconnects_with(Ok(snapshot(new)));

    rig.receive(Inbound::Disconnected(None));
    rig.receive(updated(new_id, Update::Committed { lines: Vec::new() }));

    assert!(!rig.store.is_closed());
    assert_eq!(rig.wire.reopened()[0].start, OpenStart::New);
    assert_eq!(rig.session().id(), new_id, "the store follows the new root");
}

#[test]
fn a_dropped_connection_on_a_root_with_a_pending_restoration_resumes_it() {
    let mut session = Session::default()
        .fold(&restorations(&[restoration("back")]))
        .unwrap();
    let mut rig = Rig::over(snapshot(session.clone()));
    session.set_id_for_test(rig.root);
    rig.wire.reconnects_with(Ok(snapshot(session)));

    rig.receive(Inbound::Disconnected(None));

    assert_eq!(
        rig.wire.reopened()[0].start,
        OpenStart::Resume { id: rig.root }
    );
}

#[test]
fn a_request_sent_on_a_dead_connection_is_failed_by_the_reconnect_and_the_agent_stays() {
    let mut rig = Rig::new();
    rig.wire.stop();
    // The drop has not been drained yet: the write fails, and the request waits for the reconnect.
    assert!(
        rig.store
            .submit("hi".into(), SubmissionSource::Picker)
            .is_some()
    );
    assert!(!crate::agent::agent_gone(rig.store.state()));
    rig.reconnects();

    rig.receive(Inbound::Disconnected(None));

    rig.store.drain_replies();
    assert_eq!(replies_settled(rig.store.state()), 1);
    assert!(!crate::agent::agent_gone(rig.store.state()));
    assert!(
        rig.store
            .submit("again".into(), SubmissionSource::Picker)
            .is_some()
    );
    assert_eq!(rig.calls().len(), 1, "the new request went out");
}

#[test]
fn a_restart_reports_the_build_it_reconnected_on() {
    let mut rig = Rig::new();
    let mut session = Session::default();
    session.set_id_for_test(rig.root);
    rig.wire.reconnects_with_version(
        Ok(snapshot(session)),
        semver::Version::parse("0.10.4+abc1234").unwrap(),
    );

    assert!(rig.store.restart());
    rig.receive(Inbound::Disconnected(None));

    assert_eq!(
        rig.store.take_notice(),
        Some(TurnSummary::Notice(
            "Restarted on miso 0.10.4+abc1234".into()
        ))
    );
    assert_eq!(rig.store.take_notice(), None);
}

#[test]
fn a_reconnect_that_fails_ends_the_store_with_the_error() {
    let mut rig = Rig::new();
    rig.wire
        .reconnects_with(Err("the daemon would not start".into()));

    rig.receive(Inbound::Disconnected(None));

    assert!(rig.store.is_closed());
    let error = rig.session().live().error().map(|error| error.to_string());
    assert!(
        error.is_some_and(|error| error.contains("the daemon would not start")),
        "the error is shown"
    );
}

#[test]
fn a_reconnect_after_clear_resumes_the_root_the_reply_named() {
    let mut rig = Rig::new();
    rig.store
        .submit("/clear".into(), SubmissionSource::Picker)
        .unwrap();
    let call_id = rig.calls()[0].id;
    let new = Uuid::new_v4();
    rig.reply(
        call_id,
        crate::test_support::accepted(Outcome::NewSession {
            session_id: Some(new),
        }),
    );
    let mut session = Session::default();
    session.set_id_for_test(new);
    rig.wire.reconnects_with(Ok(snapshot(session)));

    rig.receive(Inbound::Disconnected(None));

    assert_eq!(rig.wire.reopened()[0].start, OpenStart::Resume { id: new });
}

// ---- requests and replies ----

#[test]
fn an_action_goes_out_as_a_request_and_its_reply_settles_the_submission() {
    let mut rig = Rig::new();

    let id = rig
        .store
        .submit("hi".into(), SubmissionSource::Picker)
        .unwrap();

    let calls = rig.calls();
    let [call] = calls.as_slice() else {
        panic!("expected one call, got {calls:?}");
    };
    let (request_id, params) = request(call);
    assert_eq!(params.session_id, rig.root);
    assert_eq!(
        params.action,
        Action::SubmitComposer {
            submission_id: id,
            text: "hi".into()
        }
    );
    assert!(awaiting(rig.store.state()).is_some());

    let reply = Reply::Accepted {
        seqs: 1..=1,
        outcome: Some(Outcome::UserTurn),
    };
    rig.reply(request_id, reply.clone());

    let settled = rig.store.drain_replies();
    assert_eq!(settled.submission, Some((id, reply)));
    assert!(settled.moved);
}

#[test]
fn a_second_answer_to_a_request_changes_nothing() {
    let mut rig = Rig::new();
    let id = rig
        .store
        .submit("hi".into(), SubmissionSource::Picker)
        .unwrap();
    let call_id = rig.calls()[0].id;
    let accepted = Reply::Accepted {
        seqs: 1..=1,
        outcome: Some(Outcome::UserTurn),
    };
    rig.reply(call_id, accepted.clone());
    assert_eq!(rig.store.drain_replies().submission, Some((id, accepted)));

    rig.reply(
        call_id,
        Reply::Rejected {
            reason: Rejection::NotIdle,
        },
    );

    assert!(rig.store.drain_replies().submission.is_none());
}

#[test]
fn a_request_the_daemon_refuses_is_rejected() {
    let mut rig = Rig::new();
    let id = rig
        .store
        .submit("hi".into(), SubmissionSource::Picker)
        .unwrap();
    let call_id = rig.calls()[0].id;

    rig.receive(Inbound::Message(ServerMessage::Error {
        id: Some(call_id),
        error: RpcError::Server(ServerError::NotLive),
    }));

    assert_eq!(
        rig.store.drain_replies().submission,
        Some((
            id,
            Reply::Rejected {
                reason: Rejection::UnknownSession
            }
        ))
    );
}

#[test]
fn a_store_whose_client_stopped_does_not_reach_the_agent() {
    let mut rig = Rig::new();
    rig.wire.stop();
    // The connection dropped and connecting again failed: the store is lost.
    rig.receive(Inbound::Disconnected(None));

    assert!(!rig.store.set_mode("plan".into()));
    assert!(crate::agent::agent_gone(rig.store.state()));
}

#[test]
fn clear_moves_the_store_to_the_root_the_reply_names() {
    let mut rig = Rig::new();
    let old = rig.root;
    rig.store
        .submit("/clear".into(), SubmissionSource::Picker)
        .unwrap();
    let call_id = rig.calls()[0].id;
    let new = Uuid::new_v4();

    rig.reply(
        call_id,
        crate::test_support::accepted(Outcome::NewSession {
            session_id: Some(new),
        }),
    );

    let calls = rig.calls();
    let attach = calls.last().unwrap();
    assert!(matches!(&attach.call, ClientCall::Attach(a) if a.session_id == new));
    // The old root's feed no longer counts.
    rig.receive(updated(
        old,
        Update::Committed {
            lines: vec![line(1, todos(&["old"]))],
        },
    ));
    assert!(todo_texts(&rig.session()).is_empty());

    let mut fresh = Session::default();
    fresh.set_id_for_test(new);
    rig.receive(answer(
        attach.id,
        ServerResult::Snapshot(Box::new(snapshot(fresh))),
    ));
    assert_eq!(rig.session().id(), new);
    assert!(rig.store.drain_replies().submission.is_some());
}

fn shown_error(rig: &Rig) -> Option<String> {
    rig.store
        .select(|session| session.live().error().map(ToString::to_string))
        .flatten()
}

#[test]
fn a_refused_request_to_turn_yolo_on_shows_that_yolo_is_off() {
    let refusals = [
        Inbound::Message(ServerMessage::Error {
            id: Some(Uuid::nil()),
            error: RpcError::Server(ServerError::NotLive),
        }),
        answer(
            Uuid::nil(),
            ServerResult::Reply(Reply::Rejected {
                reason: Rejection::NotIdle,
            }),
        ),
    ];
    for mut refusal in refusals {
        let mut rig = Rig::new();
        assert!(rig.store.set_yolo(true));
        let call_id = rig.calls()[0].id;
        match &mut refusal {
            Inbound::Message(ServerMessage::Error { id, .. }) => *id = Some(call_id),
            Inbound::Message(ServerMessage::Result { id, .. }) => *id = call_id,
            _ => unreachable!(),
        }

        rig.receive(refusal);

        assert_eq!(
            shown_error(&rig).as_deref(),
            Some("yolo is off: the daemon refused it")
        );
    }
}

#[test]
fn an_accepted_request_to_turn_yolo_on_shows_no_error() {
    let mut rig = Rig::new();
    assert!(rig.store.set_yolo(true));
    let call_id = rig.calls()[0].id;

    rig.reply(
        call_id,
        Reply::Accepted {
            seqs: 1..=1,
            outcome: None,
        },
    );

    assert_eq!(shown_error(&rig), None);
}

#[test]
fn a_refused_request_to_turn_yolo_off_shows_no_error() {
    let mut rig = Rig::new();
    assert!(rig.store.set_yolo(false));
    let call_id = rig.calls()[0].id;

    rig.reply(
        call_id,
        Reply::Rejected {
            reason: Rejection::NotIdle,
        },
    );

    assert_eq!(shown_error(&rig), None);
}

#[test]
fn a_request_to_turn_yolo_on_lost_to_a_reconnect_shows_that_yolo_is_off() {
    let mut rig = Rig::new();
    assert!(rig.store.set_yolo(true));
    rig.reconnects();

    rig.receive(Inbound::Disconnected(None));

    assert_eq!(
        shown_error(&rig).as_deref(),
        Some("yolo is off: the daemon refused it")
    );
}

#[test]
fn a_request_to_turn_yolo_on_that_landed_before_a_reconnect_shows_no_error() {
    let mut rig = Rig::new();
    assert!(rig.store.set_yolo(true));
    let mut session = Session::default();
    session.set_id_for_test(rig.root);
    miso_core::types::apply_decider(&mut session, |session| session.set_yolo(true)).unwrap();
    rig.wire.reconnects_with(Ok(snapshot(session)));

    rig.receive(Inbound::Disconnected(None));

    assert_eq!(shown_error(&rig), None);
}

mod additive;
mod assembly;
mod children;
mod errors;
mod files;
mod git;
mod on_demand;
mod reload;
mod restorations;
mod stop;
mod stop_subagents;
mod windows;
use windows::unfoldable;

/// The Subagents whose turns the store asked for, once for each time.
fn asked_subagents(wire: &FakeConnection) -> Vec<Uuid> {
    let sent = wire.sent();
    let roots: Vec<Uuid> = sent
        .iter()
        .filter_map(|message| match &message.call {
            ClientCall::Attach(params) => Some(params.session_id),
            _ => None,
        })
        .collect();
    sent.iter()
        .filter_map(|message| match &message.call {
            ClientCall::Turns(params) if !roots.contains(&params.session_id) => {
                Some(params.session_id)
            }
            _ => None,
        })
        .collect()
}
