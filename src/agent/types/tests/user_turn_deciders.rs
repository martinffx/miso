//! Each user-turn decider's events, folded by `update`, leave the Session the old `&mut` mutator
//! left, compared by value.

use super::*;
use crate::agent::types::event::{SessionEvent, SessionField};

/// `session` with `decided`'s events folded in one at a time, and the value it decided.
fn fold<T>(session: &Session, decided: Decided<T>) -> (T, Session) {
    let mut next = session.clone();
    for event in &decided.events {
        next = next.update(event).unwrap();
    }
    (decided.value, next)
}

fn only_user_turn(session: &Session) -> &UserTurn {
    assert_eq!(session.turns.len(), 1);
    session.turns[0].as_user().unwrap()
}

/// The Session the mutator left: `base` holding exactly `turn`.
fn expected(base: &Session, turn: UserTurn) -> serde_json::Value {
    let mut expected = Session::with_turns_for_test(vec![Turn::User(turn)]);
    expected.set_id_for_test(base.id);
    expected.durable_value().unwrap()
}

fn pending(session: &mut Session, text: &str) -> TurnId {
    apply_decider(session, |s| {
        s.create_pending_user_turn(UserMessage::new(text))
    })
    .unwrap()
}

fn header_events(decided: &Decided<impl Sized>) -> Vec<&TurnHeader> {
    decided
        .events
        .iter()
        .map(|event| match event {
            SessionEvent::TurnUpserted { turn, .. } => turn,
            other => panic!("expected a header, got {other:?}"),
        })
        .collect()
}

#[test]
fn create_pending_user_turn_decides_a_pending_turn_and_opens_accumulation() {
    let base = Session::default();
    let decided = base
        .create_pending_user_turn(UserMessage::new("hello"))
        .unwrap();
    assert_eq!(header_events(&decided).len(), 1);
    assert_eq!(
        decided.accumulation,
        Some(Accumulation::Open(decided.value))
    );

    let (id, folded) = fold(&base, decided);
    let user = only_user_turn(&folded);
    let turn = UserTurn::for_test(id, user.started_at, &["hello"], UserTurnStatus::Pending);
    assert_eq!(folded.durable_value().unwrap(), expected(&base, turn));
}

#[test]
fn append_to_user_turn_decides_the_turn_with_the_item_added() {
    let mut base = Session::default();
    let id = pending(&mut base, "first");
    let decided = base
        .append_to_user_turn(id, UserMessage::new("second"))
        .unwrap();

    let (_, folded) = fold(&base, decided);
    let user = only_user_turn(&folded);
    let mut turn = UserTurn::for_test(id, user.started_at, &["first", "second"], user.status);
    turn.ended_at = user.ended_at;
    assert_eq!(user.status, UserTurnStatus::Pending);
    assert_eq!(folded.durable_value().unwrap(), expected(&base, turn));
}

#[test]
fn start_user_turn_materialization_decides_a_materializing_turn() {
    let mut base = Session::default();
    let id = pending(&mut base, "hello");
    let started_at = only_user_turn(&base).started_at;

    let (_, folded) = fold(&base, base.start_user_turn_materialization(id).unwrap());

    let turn = UserTurn::for_test(id, started_at, &["hello"], UserTurnStatus::Materializing);
    assert_eq!(folded.durable_value().unwrap(), expected(&base, turn));
}

#[test]
fn attach_user_turn_snapshots_upserts_each_item_once_then_the_ready_header() {
    let mut base = Session::default();
    let id = pending(&mut base, "hello");
    apply_decider(&mut base, |s| s.start_user_turn_materialization(id)).unwrap();
    let started_at = only_user_turn(&base).started_at;
    let snapshots = vec![user_read_tool_item("read_1"), user_read_tool_item("read_2")];

    let decided = base
        .attach_user_turn_snapshots(id, snapshots.clone())
        .unwrap();
    assert!(matches!(
        decided.events.as_slice(),
        [
            SessionEvent::ItemUpserted { after: None, .. },
            SessionEvent::ItemUpserted { after: Some(_), .. },
            SessionEvent::TurnUpserted { .. },
        ]
    ));

    let (_, folded) = fold(&base, decided);
    let mut turn = UserTurn::for_test(id, started_at, &["hello"], UserTurnStatus::Ready);
    for tool in snapshots {
        turn = turn.with_tool_item(tool);
    }
    assert_eq!(folded.durable_value().unwrap(), expected(&base, turn));
}

#[test]
fn mark_user_turn_ready_decides_a_ready_turn() {
    let mut base = Session::default();
    let id = pending(&mut base, "hello");
    let started_at = only_user_turn(&base).started_at;

    let (_, folded) = fold(&base, base.mark_user_turn_ready(id).unwrap());

    let turn = UserTurn::for_test(id, started_at, &["hello"], UserTurnStatus::Ready);
    assert_eq!(folded.durable_value().unwrap(), expected(&base, turn));
}

#[test]
fn rejecting_a_pending_turn_removes_it_and_sets_the_restorations() {
    let mut base = Session::default();
    let id = pending(&mut base, "restore me");

    let decided = base.reject_user_turn(id).unwrap();
    assert!(matches!(
        decided.events.as_slice(),
        [
            SessionEvent::TurnRemoved { turn_id },
            SessionEvent::SessionSet(SessionField::Restorations(_)),
        ] if *turn_id == id
    ));
    assert_eq!(decided.accumulation, None);

    let (items, folded) = fold(&base, decided);
    assert_eq!(folded.intake.accumulation, Accumulation::Closed);
    let mut expected_session = Session::default();
    expected_session.set_id_for_test(base.id);
    expected_session
        .intake
        .pending_restorations
        .push_back(RestoredUserTurn {
            turn_id: id,
            items: vec!["restore me".into()],
        });
    assert_eq!(
        folded.durable_value().unwrap(),
        expected_session.durable_value().unwrap()
    );
    assert_eq!(
        folded.pending_restorations(),
        expected_session.pending_restorations()
    );
    assert_eq!(
        items.iter().map(UserItem::text).collect::<Vec<_>>(),
        ["restore me"]
    );
}

#[test]
fn select_ready_user_turns_decides_submitting_turns_and_closes_accumulation() {
    let mut base = Session::default();
    let id = pending(&mut base, "hello");
    apply_decider(&mut base, |s| s.mark_user_turn_ready(id)).unwrap();
    let started_at = only_user_turn(&base).started_at;

    let decided = base.select_ready_user_turns();
    assert_eq!(decided.accumulation, Some(Accumulation::Closed));
    let (selected, folded) = fold(&base, decided);

    assert_eq!(selected, vec![id]);
    let turn = UserTurn::for_test(id, started_at, &["hello"], UserTurnStatus::Submitting);
    assert_eq!(folded.durable_value().unwrap(), expected(&base, turn));
}

#[test]
fn submitting_batches_decide_done_or_a_revert_to_ready() {
    let mut base = Session::default();
    let id = pending(&mut base, "hello");
    apply_decider(&mut base, |s| s.mark_user_turn_ready(id)).unwrap();
    let selected = apply_certain_decider(&mut base, |s| s.select_ready_user_turns());
    let started_at = only_user_turn(&base).started_at;

    let (_, done) = fold(
        &base,
        base.mark_submitting_user_turns_done(&selected).unwrap(),
    );
    let turn = UserTurn::for_test(id, started_at, &["hello"], UserTurnStatus::Done);
    assert_eq!(done.durable_value().unwrap(), expected(&base, turn));

    let (_, reverted) = fold(
        &base,
        base.revert_submitting_user_turns_to_ready(&selected)
            .unwrap(),
    );
    let turn = UserTurn::for_test(id, started_at, &["hello"], UserTurnStatus::Ready);
    assert_eq!(reverted.durable_value().unwrap(), expected(&base, turn));
}

#[test]
fn reopen_accumulation_decides_no_events() {
    let base = Session::default();
    let id = Uuid::new_v4();
    let decided = base.reopen_accumulation(id);
    assert!(decided.events.is_empty());
    assert_eq!(decided.accumulation, Some(Accumulation::Open(id)));
}

#[test]
fn a_status_change_relogs_only_the_header() {
    let mut base = Session::default();
    let id = pending(&mut base, "hello");
    apply_decider(&mut base, |s| s.start_user_turn_materialization(id)).unwrap();
    apply_decider(&mut base, |s| {
        s.attach_user_turn_snapshots(id, vec![user_read_tool_item("read_1")])
    })
    .unwrap();
    assert_eq!(only_user_turn(&base).tool_items.len(), 1);

    let decided = base.start_user_turn_materialization(id).unwrap();
    let headers = header_events(&decided);

    assert_eq!(headers.len(), 1);
    assert!(matches!(headers[0], TurnHeader::User(_)));
    let (_, folded) = fold(&base, decided);
    assert_eq!(only_user_turn(&folded).tool_items.len(), 1);
    assert_eq!(
        only_user_turn(&folded).status,
        UserTurnStatus::Materializing
    );
}
