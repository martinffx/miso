//! The status rules of a User Turn, driven through the Session methods, and the guarantee that
//! a refused or no-op transition publishes nothing (`Same`).
use super::*;
use crate::identity::Same;

const ALL: [UserTurnStatus; 6] = [
    UserTurnStatus::Pending,
    UserTurnStatus::Materializing,
    UserTurnStatus::Ready,
    UserTurnStatus::Recorded,
    UserTurnStatus::Submitting,
    UserTurnStatus::Done,
];

/// A Session holding one User Turn in `status`, accumulation open on it.
fn session_with(status: UserTurnStatus) -> (Session, TurnId) {
    let turn = user_turn(status);
    let id = turn.as_user().unwrap().id();
    let mut session = Session::with_turns_for_test(vec![turn]);
    apply_certain_decider(&mut session, |s| s.reopen_accumulation(id));
    (session, id)
}

/// Which statuses `apply` accepts, in `ALL` order. Each accepted run must change the Session;
/// each refused one must leave it `Same`.
fn accepted_from(apply: impl Fn(&mut Session, TurnId) -> bool) -> Vec<UserTurnStatus> {
    ALL.into_iter()
        .filter(|&status| {
            let (mut session, id) = session_with(status);
            let before = session.clone();
            let accepted = apply(&mut session, id);
            assert_eq!(
                !session.same(&before),
                accepted,
                "{status:?}: a Session changes exactly when the transition is accepted"
            );
            accepted
        })
        .collect()
}

#[test]
fn append_is_accepted_only_before_submission() {
    let accepted = accepted_from(|session, id| {
        apply_decider(session, |s| {
            s.append_to_user_turn(id, UserMessage::new("more"))
        })
        .is_ok()
    });
    assert_eq!(
        accepted,
        [
            UserTurnStatus::Pending,
            UserTurnStatus::Materializing,
            UserTurnStatus::Ready
        ]
    );
}

#[test]
fn append_to_a_closed_or_unknown_turn_is_refused_without_a_change() {
    let (mut session, id) = session_with(UserTurnStatus::Pending);
    apply_certain_decider(&mut session, |s| s.recover_submitting_user_turns());
    let before = session.clone();
    assert_eq!(
        apply_decider(&mut session, |s| s
            .append_to_user_turn(id, UserMessage::new("x"))),
        Err(UserTurnUpdateError::ClosedUserTurn)
    );
    assert!(session.same(&before));

    apply_certain_decider(&mut session, |s| s.reopen_accumulation(id));
    let before = session.clone();
    assert_eq!(
        apply_decider(&mut session, |s| s
            .append_to_user_turn(TurnId::new_v4(), UserMessage::new("x"))),
        Err(UserTurnUpdateError::ClosedUserTurn)
    );
    assert!(session.same(&before));
}

#[test]
fn start_materialization_is_accepted_from_pending_and_ready() {
    let accepted = accepted_from(|session, id| {
        apply_decider(session, |s| s.start_user_turn_materialization(id)).is_ok()
    });
    assert_eq!(accepted, [UserTurnStatus::Pending, UserTurnStatus::Ready]);
}

#[test]
fn mark_ready_is_accepted_from_pending_and_materializing() {
    let accepted =
        accepted_from(|session, id| apply_decider(session, |s| s.mark_user_turn_ready(id)).is_ok());
    assert_eq!(
        accepted,
        [UserTurnStatus::Pending, UserTurnStatus::Materializing]
    );
}

#[test]
fn attach_snapshots_is_accepted_only_while_materializing() {
    let accepted = accepted_from(|session, id| {
        apply_decider(session, |s| {
            s.attach_user_turn_snapshots(id, vec![user_read_tool_item("read_1")])
        })
        .is_ok()
    });
    assert_eq!(accepted, [UserTurnStatus::Materializing]);
}

#[test]
fn reject_is_accepted_from_pending_and_materializing_and_records_a_restoration() {
    let accepted = accepted_from(|session, id| {
        let accepted = apply_decider(session, |s| s.reject_user_turn(id)).is_ok();
        assert_eq!(session.pending_restorations().len(), usize::from(accepted));
        accepted
    });
    assert_eq!(
        accepted,
        [UserTurnStatus::Pending, UserTurnStatus::Materializing]
    );
}

#[test]
fn submission_batches_finish_or_revert_only_submitting_turns() {
    for finish in [true, false] {
        let accepted = accepted_from(|session, id| {
            let ids = [id];
            if finish {
                apply_decider(session, |s| s.mark_submitting_user_turns_done(&ids)).is_ok()
            } else {
                apply_decider(session, |s| s.revert_submitting_user_turns_to_ready(&ids)).is_ok()
            }
        });
        assert_eq!(accepted, [UserTurnStatus::Submitting], "finish: {finish}");
    }
}

#[test]
fn select_ready_submits_only_ready_and_recorded_turns_and_is_a_no_op_without_one() {
    let accepted = accepted_from(|session, _| {
        !apply_certain_decider(session, |s| s.select_ready_user_turns()).is_empty()
    });
    assert_eq!(accepted, [UserTurnStatus::Ready, UserTurnStatus::Recorded]);
}

#[test]
fn select_ready_refuses_while_a_batch_is_submitting() {
    let mut session = Session::with_turns_for_test(vec![
        user_turn(UserTurnStatus::Submitting),
        user_turn(UserTurnStatus::Ready),
    ]);
    let before = session.clone();
    assert!(apply_certain_decider(&mut session, |s| s.select_ready_user_turns()).is_empty());
    assert!(session.same(&before));
}

#[test]
fn recovering_submitting_turns_returns_them_to_ready_and_closes_accumulation() {
    let (mut session, _) = session_with(UserTurnStatus::Submitting);
    apply_certain_decider(&mut session, |s| s.recover_submitting_user_turns());
    assert_eq!(
        user_turn_status(&session.turns[0]),
        Some(UserTurnStatus::Ready)
    );
    assert_eq!(session.open_accumulation_turn_id(), None);
}

#[test]
fn recovery_with_nothing_to_recover_is_a_no_op() {
    for status in [
        UserTurnStatus::Pending,
        UserTurnStatus::Ready,
        UserTurnStatus::Done,
    ] {
        // A staged Session starts with accumulation closed.
        let mut session = Session::with_turns_for_test(vec![user_turn(status)]);
        let before = session.clone();
        apply_certain_decider(&mut session, |s| s.recover_submitting_user_turns());
        assert!(
            apply_certain_decider(&mut session, |s| s.recover_materializing_user_turns())
                .is_empty()
        );
        assert!(session.same(&before), "{status:?}");
    }
}

#[test]
fn acknowledging_an_unknown_restoration_is_a_no_op() {
    let (mut session, id) = session_with(UserTurnStatus::Pending);
    apply_decider(&mut session, |s| s.reject_user_turn(id)).unwrap();
    let before = session.clone();
    apply_certain_decider(&mut session, |s| {
        s.acknowledge_restorations(&[TurnId::new_v4()])
    });
    assert!(session.same(&before));
    apply_certain_decider(&mut session, |s| s.acknowledge_restorations(&[id]));
    assert!(session.pending_restorations().is_empty());
}

#[test]
fn a_pending_turn_is_refused_while_another_is_pending() {
    let mut session = Session::default();
    apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("a"))
    })
    .unwrap();
    let before = session.clone();
    assert_eq!(
        apply_decider(&mut session, |s| s
            .create_pending_user_turn(UserMessage::new("b"))),
        Err(UserTurnUpdateError::PendingUserTurnExists)
    );
    assert!(session.same(&before));
}

#[test]
fn an_unknown_turn_is_refused_by_every_transition() {
    let mut session = Session::default();
    let unknown = TurnId::new_v4();
    assert_eq!(
        apply_decider(&mut session, |s| s.start_user_turn_materialization(unknown)),
        Err(UserTurnUpdateError::UnknownUserTurn)
    );
    assert_eq!(
        apply_decider(&mut session, |s| s.mark_user_turn_ready(unknown)),
        Err(UserTurnUpdateError::UnknownUserTurn)
    );
    assert_eq!(
        apply_decider(&mut session, |s| s.reject_user_turn(unknown)),
        Err(UserTurnUpdateError::UnknownUserTurn)
    );
}
