//! What the store holds of a long Session: its last turns, and all that decides work, asks or
//! settles.

use super::*;
use crate::agent::WaitingKind;
use crate::test_support::{ask, ask_plan_review, gate_request};
use miso_client::{OPENING_TURNS, TurnRange};
use miso_core::types::{
    ExternalPermission, RuntimeCapabilities, SummaryTurn, Turn, TurnHeader, UserMessage,
    apply_certain_decider, apply_decider, apply_start_assistant_turn,
};

/// Two lines that give one turn two kinds, which no Session takes.
pub(super) fn unfoldable(from: Seq) -> Vec<LogLine> {
    use miso_core::types::{SummaryTurn, TurnHeader, UserTurn, UserTurnStatus};
    let summary = SummaryTurn::for_test(Utc::now(), "summary");
    let id = miso_core::types::Turn::Summary(summary.clone()).id();
    let user = UserTurn::for_test(id, Utc::now(), &["user"], UserTurnStatus::Ready);
    [TurnHeader::Summary(summary), TurnHeader::from(&user)]
        .into_iter()
        .zip(from..)
        .map(|(turn, seq)| line(seq, SessionEvent::TurnUpserted { turn, after: None }))
        .collect()
}

/// A Session with `count` finished turns.
pub(super) fn long_session(count: usize) -> Session {
    let turns = (0..count)
        .map(|n| Turn::Summary(SummaryTurn::for_test(Utc::now(), &format!("turn {n}"))))
        .collect();
    Session::with_turns_for_test(turns)
}

pub(super) fn over(session: Session) -> Rig {
    let wire = FakeConnection::default();
    let root = session.id();
    wire.holding_root(0, session.clone());
    let store = AgentStore::remote(Box::new(wire.clone()), open(), snapshot(session));
    let mut rig = Rig { store, wire, root };
    rig.store.pin_root();
    rig
}

#[test]
fn opening_a_long_session_asks_for_its_last_30_turns() {
    let session = long_session(40);
    let mut rig = Rig::new();
    let mut root = session.clone();
    root.set_id_for_test(rig.root);
    rig.wire.holding_root(0, root.clone());

    rig.update(Update::Lagged);
    let attach = rig.calls().last().expect("an attach").id;
    rig.receive(answer(
        attach,
        ServerResult::Snapshot(Box::new(snapshot(root))),
    ));

    let ranges: Vec<_> = rig
        .calls()
        .iter()
        .filter_map(|message| match &message.call {
            ClientCall::Turns(params) => Some(params.range),
            _ => None,
        })
        .collect();
    assert_eq!(ranges, [TurnRange::Last { n: OPENING_TURNS }]);
}

#[test]
fn a_long_session_is_held_as_its_last_30_turns() {
    let session = long_session(40);

    let rig = over(session.clone());

    let held = rig.session();
    let ids: Vec<_> = held.turns().iter().map(|turn| turn.id()).collect();
    let last: Vec<_> = session.turns().iter().skip(10).map(|t| t.id()).collect();
    assert_eq!(ids, last);
    assert!(held.missing_before());
}

#[test]
fn approvals_questions_queued_messages_and_restorations_of_a_long_session_show() {
    let mut session = long_session(40);
    apply_start_assistant_turn(&mut session).unwrap();
    let call = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("fc", "call", "shell", r#"{"command":"pwd"}"#)
    })
    .unwrap();
    apply_decider(&mut session, |s| {
        s.prepare_provider_tool(call, gate_request())
    })
    .unwrap();
    let question = ask(&mut session, 0);
    assert!(apply_certain_decider(&mut session, |s| s.await_tool_response()));
    let queued = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("queued message"))
    })
    .unwrap();

    let restored = restoration("a draft");
    let session = session
        .fold(&restorations(std::slice::from_ref(&restored)))
        .unwrap();

    let mut rig = over(session);
    rig.store.observe_prompts();

    let held = rig.session();
    assert_eq!(held.turns().len(), OPENING_TURNS.get());
    assert_eq!(held.turns().back().map(|turn| turn.id()), Some(queued));
    let approvals: Vec<_> = held.awaiting_approvals().iter().map(|t| t.id()).collect();
    assert_eq!(approvals, [call]);
    let questions: Vec<_> = held.asked_questions().iter().map(|(id, _)| *id).collect();
    assert_eq!(questions, [question]);
    assert_eq!(
        crate::agent::waiting_kind(rig.store.state()),
        Some(WaitingKind::Approval)
    );

    let drafts: Vec<_> = held.pending_restorations().iter().cloned().collect();
    assert_eq!(drafts, [restored]);
}

#[test]
fn the_plan_review_of_a_long_session_shows() {
    let mut session = long_session(40);
    ask_plan_review(&mut session, "plan.md", "# Plan");

    let mut rig = over(session);
    rig.store.observe_prompts();

    assert!(rig.session().plan_review().is_some());
    assert_eq!(
        crate::agent::waiting_kind(rig.store.state()),
        Some(WaitingKind::PlanReview)
    );
}

/// Scrolls back past the first turn held.
pub(super) fn load_older(rig: &mut Rig) {
    let held = rig.session().turns().len();
    let gap = rig.session().turns()[0].id();
    rig.store.load_edge(rig.root, gap, false);
    crate::test_support::drain_load(&mut rig.store);
    rig.store.pin_root();
    assert!(rig.session().turns().len() > held, "older turns came");
}

fn turn_ids(session: &Excerpt) -> Vec<TurnId> {
    session.turns().iter().map(|turn| turn.id()).collect()
}

/// A store reading the oldest turn it loaded of `session`, and that turn.
fn reading_back(session: &Session) -> (Rig, TurnId) {
    let mut rig = over(session.clone());
    load_older(&mut rig);
    load_older(&mut rig);
    let anchor = rig.session().turns()[0].id();
    rig.store.view_from(Some(anchor));
    (rig, anchor)
}

#[test]
fn a_reconnect_keeps_the_turns_being_read() {
    let session = long_session(100);
    let (mut rig, anchor) = reading_back(&session);
    assert!(rig.store.set_yolo(true));
    rig.wire.reconnects_with(Ok(snapshot(session.clone())));

    rig.receive(Inbound::Disconnected(None));

    let held = turn_ids(&rig.session());
    assert!(held.contains(&anchor), "the turn being read is held");
    assert_eq!(held.last(), turn_ids(&(&session).into()).last());
    assert_eq!(
        shown_error(&rig).as_deref(),
        Some("yolo is off: the daemon refused it")
    );
}

#[test]
fn a_reconnect_without_the_turn_being_read_opens_on_the_last_turns() {
    let session = long_session(100);
    let (mut rig, _) = reading_back(&session);
    let mut other = long_session(40);
    other.set_id_for_test(rig.root);
    rig.wire.reconnects_with(Ok(snapshot(other.clone())));
    let before = rig.calls().len();

    rig.receive(Inbound::Disconnected(None));

    let last: Vec<_> = turn_ids(&(&other).into()).split_off(10);
    assert_eq!(turn_ids(&rig.session()), last);
    assert_eq!(
        rig.calls().len(),
        before + 2,
        "around the turn, then the last"
    );
}

/// A long root bound to an ACP agent, with its capabilities and a permission it waits on.
fn acp_session() -> Session {
    let mut session = Session::default();
    apply_decider(&mut session, |s| {
        let id = "external".to_owned().try_into().expect("an ID");
        s.bind_acp(s.settings().model.provider(), id)
    })
    .unwrap();
    let mut after = None;
    for turn in long_session(100).turns() {
        let Turn::Summary(summary) = &**turn else {
            unreachable!("only summaries");
        };
        let upsert = SessionEvent::TurnUpserted {
            turn: TurnHeader::Summary(summary.clone()),
            after,
        };
        session = session.fold(&upsert).unwrap();
        after = Some(turn.id());
    }
    apply_start_assistant_turn(&mut session).unwrap();
    session
        .apply_live(&capabilities("one"))
        .apply_live(&LiveChange::ExternalPermissions(Arc::new(vec![
            ExternalPermission {
                id: Uuid::new_v4(),
                call_id: "call".into(),
                title: "write a file".into(),
                options: Vec::new(),
            },
        ])))
}

fn capabilities(model: &str) -> LiveChange {
    LiveChange::RuntimeCapabilities(Some(Arc::new(RuntimeCapabilities {
        current_model: Some(model.into()),
        ..Default::default()
    })))
}

#[track_caller]
fn shows_the_agent(rig: &mut Rig, session: &Session, model: &str) {
    rig.store.observe_prompts();
    let held = rig.session();
    assert_eq!(held.runtime(), session.runtime());
    assert_eq!(
        held.live()
            .runtime_capabilities()
            .and_then(|caps| caps.current_model.as_deref()),
        Some(model)
    );
    assert_eq!(
        held.live().external_permissions(),
        session.live().external_permissions()
    );
    assert_eq!(
        crate::agent::waiting_kind(rig.store.state()),
        Some(WaitingKind::Approval)
    );
}

#[test]
fn an_acp_agents_binding_capabilities_and_permissions_stay_with_the_window() {
    let session = acp_session();
    let attach_answer = |session: &Session| Snapshot::of(0, session.clone(), Vec::new());

    let mut rig = over(session.clone());
    shows_the_agent(&mut rig, &session, "one");
    assert!(rig.session().missing_before());

    rig.update(Update::Live {
        after_seq: 0,
        change: capabilities("two"),
    });
    shows_the_agent(&mut rig, &session, "two");

    load_older(&mut rig);
    shows_the_agent(&mut rig, &session, "two");

    let session = session.apply_live(&capabilities("two"));
    rig.update(Update::Lagged);
    let attach = rig.calls().last().expect("an attach").id;
    rig.receive(answer(
        attach,
        ServerResult::Snapshot(Box::new(attach_answer(&session))),
    ));
    shows_the_agent(&mut rig, &session, "two");

    load_older(&mut rig);
    let anchor = rig.session().turns()[0].id();
    rig.store.view_from(Some(anchor));
    rig.wire.reconnects_with(Ok(attach_answer(&session)));
    rig.receive(Inbound::Disconnected(None));
    assert!(turn_ids(&rig.session()).contains(&anchor));
    shows_the_agent(&mut rig, &session, "two");
}
