use super::*;
use crate::types::{
    ApprovalNote, ApprovedPlan, apply_certain_decider, apply_decider, apply_start_assistant_turn,
};

fn plan() -> ApprovedPlan {
    ApprovedPlan {
        path: "/plans/draft.md".into(),
        markdown: "# Plan".into(),
        note: Some(ApprovalNote::parse("small steps").unwrap()),
    }
}

fn plan_message() -> UserMessage {
    let mut message = UserMessage::new(plan().instruction());
    message.plan = Some(plan());
    message
}

/// A Session holding one plan turn in `status`.
fn session_with_plan_turn(status: UserTurnStatus) -> (Session, TurnId) {
    let mut session = Session::default();
    let turn = apply_decider(&mut session, |s| s.create_pending_user_turn(plan_message())).unwrap();
    if status == UserTurnStatus::Materializing {
        apply_decider(&mut session, |s| s.start_user_turn_materialization(turn)).unwrap();
    } else {
        apply_decider(&mut session, |s| s.mark_user_turn_ready(turn)).unwrap();
        if status == UserTurnStatus::Submitting {
            apply_certain_decider(&mut session, Session::select_ready_user_turns);
        }
    }
    assert_eq!(session.user_turn(turn).unwrap().status(), status);
    (session, turn)
}

#[test]
fn a_user_item_round_trips_with_a_plan_and_one_without_it_is_unchanged() {
    let legacy = serde_json::json!({"text": "hello"});
    let item: UserItem = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(item.plan(), None);
    assert_eq!(serde_json::to_value(item).unwrap(), legacy);

    let stored = serde_json::json!({"text": "build", "plan": plan()});
    let item: UserItem = serde_json::from_value(stored.clone()).unwrap();
    assert_eq!(item.plan(), Some(&plan()));
    assert_eq!(serde_json::to_value(item).unwrap(), stored);
}

#[test]
fn the_wire_form_of_a_user_message_carries_no_plan() {
    let wire = serde_json::to_value(plan_message()).unwrap();
    assert!(wire.get("plan").is_none(), "{wire}");
}

#[test]
fn a_plan_turn_takes_no_later_message() {
    let (mut session, turn) = session_with_plan_turn(UserTurnStatus::Ready);
    assert_eq!(
        apply_decider(&mut session, |s| {
            s.append_to_user_turn(turn, UserMessage::new("and more"))
        }),
        Err(UserTurnUpdateError::ClosedUserTurn)
    );
}

#[test]
fn a_cancel_records_an_unsent_plan_turn_instead_of_restoring_it() {
    for status in [
        UserTurnStatus::Materializing,
        UserTurnStatus::Ready,
        UserTurnStatus::Submitting,
    ] {
        let (mut session, turn) = session_with_plan_turn(status);
        let typed = apply_decider(&mut session, |s| {
            s.create_pending_user_turn(UserMessage::new("typed"))
        })
        .unwrap();
        apply_decider(&mut session, |s| s.mark_user_turn_ready(typed)).unwrap();

        apply_certain_decider(&mut session, Session::restore_unsent_user_turns);

        let kept = session.user_turn(turn).map(UserTurn::status);
        assert_eq!(kept, Some(UserTurnStatus::Recorded), "{status:?}");
        assert!(session.user_turn(typed).is_none(), "{status:?}");
        assert_eq!(
            session
                .pending_restorations()
                .iter()
                .map(|turn| turn.turn_id)
                .collect::<Vec<_>>(),
            [typed],
            "{status:?}"
        );
    }
}

#[test]
fn a_finished_stop_records_a_plan_turn_it_takes_back() {
    let (mut session, turn) = session_with_plan_turn(UserTurnStatus::Submitting);
    apply_certain_decider(&mut session, Session::recover_submitting_user_turns);
    assert_eq!(
        session.user_turn(turn).unwrap().status(),
        UserTurnStatus::Recorded
    );

    let (mut session, turn) = session_with_plan_turn(UserTurnStatus::Materializing);
    apply_certain_decider(&mut session, Session::recover_materializing_user_turns);
    assert_eq!(
        session.user_turn(turn).map(UserTurn::status),
        Some(UserTurnStatus::Recorded)
    );
    assert!(session.pending_restorations().is_empty());
}

#[test]
fn an_unsent_plan_turn_goes_only_with_a_ready_one() {
    type Unsend = fn(&mut Session);
    let ways: [(&str, Unsend); 3] = [
        ("cancel", |session| {
            apply_certain_decider(session, Session::restore_unsent_user_turns);
        }),
        ("failed call", |session| {
            apply_decider(session, |s| s.revert_all_submitting_user_turns_to_ready()).unwrap();
        }),
        ("finished stop", |session| {
            apply_certain_decider(session, Session::recover_submitting_user_turns);
        }),
    ];
    for (way, unsend) in ways {
        let (mut session, turn) = session_with_plan_turn(UserTurnStatus::Submitting);
        unsend(&mut session);
        assert!(!session.has_recorded_shell_call(), "{way}: it ends no turn");
        apply_certain_decider(&mut session, Session::select_ready_user_turns);
        assert!(session.submitting_user_turn_ids().is_empty(), "{way}");

        let follow_up = apply_decider(&mut session, |s| {
            s.create_pending_user_turn(UserMessage::new("carry on"))
        })
        .unwrap();
        apply_decider(&mut session, |s| s.mark_user_turn_ready(follow_up)).unwrap();
        apply_certain_decider(&mut session, Session::select_ready_user_turns);

        assert_eq!(
            session.submitting_user_turn_ids(),
            [turn, follow_up],
            "{way}"
        );
    }
}

#[test]
fn a_cut_off_build_is_sent_again_and_a_stopped_one_is_not() {
    let (mut session, turn) = session_with_plan_turn(UserTurnStatus::Submitting);
    apply_certain_decider(&mut session, Session::recover_cut_off_work);
    let status = |session: &Session| session.user_turn(turn).map(UserTurn::status);
    assert_eq!(status(&session), Some(UserTurnStatus::Ready));

    let (mut session, turn) = session_with_plan_turn(UserTurnStatus::Submitting);
    apply_certain_decider(&mut session, Session::record_stop);
    apply_certain_decider(&mut session, Session::recover_cut_off_work);
    let status = session.user_turn(turn).map(UserTurn::status);
    assert_eq!(status, Some(UserTurnStatus::Recorded));
}

/// The plan waits, and the reply to a later `!` command answers the command, not the plan.
#[test]
fn a_reply_stands_below_what_its_call_took_past_a_held_plan() {
    let (mut session, plan_turn) = session_with_plan_turn(UserTurnStatus::Submitting);
    apply_certain_decider(&mut session, Session::recover_submitting_user_turns);
    let (shell, _) = apply_certain_decider(&mut session, |s| s.begin_user_shell_call("ls"));
    apply_decider(&mut session, |s| {
        s.settle_user_shell_call(shell, crate::tool::ToolResult::Interrupted { output: None })
    })
    .unwrap();
    apply_certain_decider(&mut session, Session::select_ready_user_turns);
    apply_decider(&mut session, |s| {
        s.mark_submitting_user_turns_done(&[shell])
    })
    .unwrap();

    apply_start_assistant_turn(&mut session).unwrap();

    let order: Vec<_> = session.turns().iter().map(|turn| turn.id()).collect();
    assert_eq!(order[..2], [plan_turn, shell]);
    assert!(session.turns().last().unwrap().as_assistant().is_some());
}
