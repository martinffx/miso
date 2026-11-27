use super::*;
use crate::agent::types::{apply_certain_decider, apply_decider};

#[test]
fn select_ready_user_turns_transitions_all_ready_turns_in_order() {
    let mut session = Session::default();
    let first = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("first"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.mark_user_turn_ready(first)).unwrap();
    let second = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("second"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.mark_user_turn_ready(second)).unwrap();

    assert_eq!(
        apply_certain_decider(&mut session, |s| s.select_ready_user_turns()),
        vec![first, second]
    );
    assert_eq!(session.pending_user_turn_id(), None);
}

#[test]
fn append_to_user_turn_accumulates_an_exact_open_turn() {
    let mut session = Session::default();
    let first = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("first"))
    })
    .unwrap();
    apply_decider(&mut session, |s| {
        s.append_to_user_turn(first, UserMessage::new("second"))
    })
    .unwrap();

    assert_eq!(session.turns.len(), 1);
    assert_eq!(session.pending_user_turn_id(), Some(first));
    assert_eq!(
        user_turn_items(&session.turns[0]),
        Some(vec!["first", "second"])
    );
}

#[test]
fn materialization_attaches_snapshots_atomically_and_marks_ready() {
    let mut session = Session::default();
    let id = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("hello"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.start_user_turn_materialization(id)).unwrap();

    apply_decider(&mut session, |s| {
        s.attach_user_turn_snapshots(id, vec![user_read_tool_item("read_1")])
    })
    .unwrap();

    assert_eq!(
        user_turn_status(&session.turns[0]),
        Some(UserTurnStatus::Ready)
    );
}

#[test]
fn selecting_ready_batch_preserves_unselected_materializing_accumulation() {
    let mut session = Session::default();
    let ready = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("ready"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.mark_user_turn_ready(ready)).unwrap();
    let preparing = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("@context.txt"))
    })
    .unwrap();
    apply_decider(&mut session, |s| {
        s.start_user_turn_materialization(preparing)
    })
    .unwrap();
    assert_eq!(
        apply_certain_decider(&mut session, |s| s.select_ready_user_turns()),
        vec![ready]
    );
    assert_eq!(session.open_accumulation_turn_id(), Some(preparing));
    apply_decider(&mut session, |s| {
        s.append_to_user_turn(preparing, UserMessage::new("more context"))
    })
    .unwrap();
}

#[test]
fn submitting_batch_transitions_to_done_without_merging_turns() {
    let mut session = Session::default();
    let first = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("first"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.mark_user_turn_ready(first)).unwrap();
    let second = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("second"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.mark_user_turn_ready(second)).unwrap();
    let batch = apply_certain_decider(&mut session, |s| s.select_ready_user_turns());

    apply_decider(&mut session, |s| s.mark_submitting_user_turns_done(&batch)).unwrap();

    assert!(!session.has_submitting_user_turn());
    assert_eq!(user_turn_items(&session.turns[0]), Some(vec!["first"]));
    assert_eq!(user_turn_items(&session.turns[1]), Some(vec!["second"]));
}

#[test]
fn submitting_batch_rolls_back_to_ready_without_merging_turns() {
    let mut session = Session::default();
    let first = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("first"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.mark_user_turn_ready(first)).unwrap();
    let second = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("second"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.mark_user_turn_ready(second)).unwrap();
    let batch = apply_certain_decider(&mut session, |s| s.select_ready_user_turns());

    apply_decider(&mut session, |s| {
        s.revert_submitting_user_turns_to_ready(&batch)
    })
    .unwrap();

    assert_eq!(
        user_turn_status(&session.turns[0]),
        Some(UserTurnStatus::Ready)
    );
    assert_eq!(
        user_turn_status(&session.turns[1]),
        Some(UserTurnStatus::Ready)
    );
}

#[test]
fn selected_turn_remains_closed_after_startup_rollback() {
    let mut session = Session::default();
    let turn_id = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("first"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.mark_user_turn_ready(turn_id)).unwrap();
    let batch = apply_certain_decider(&mut session, |s| s.select_ready_user_turns());
    apply_decider(&mut session, |s| {
        s.revert_submitting_user_turns_to_ready(&batch)
    })
    .unwrap();

    let result = apply_decider(&mut session, |s| {
        s.append_to_user_turn(turn_id, UserMessage::new("second"))
    });

    assert_eq!(result, Err(UserTurnUpdateError::ClosedUserTurn));
}

#[test]
fn submitting_batch_transition_rejects_a_nonmatching_batch() {
    let mut session = Session::default();
    let first = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("first"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.mark_user_turn_ready(first)).unwrap();
    let batch = apply_certain_decider(&mut session, |s| s.select_ready_user_turns());
    let second = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("second"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.mark_user_turn_ready(second)).unwrap();

    let result = apply_decider(&mut session, |s| {
        s.mark_submitting_user_turns_done(&[batch[0], second])
    });

    assert_eq!(result, Err(UserTurnUpdateError::InvalidUserTurnBatch));
}

#[test]
fn appendable_ready_turn_returns_to_materializing_for_incremental_preparation() {
    let mut session = Session::default();
    let turn_id = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("first"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.mark_user_turn_ready(turn_id)).unwrap();
    apply_decider(&mut session, |s| {
        s.append_to_user_turn(turn_id, UserMessage::new("second"))
    })
    .unwrap();

    apply_decider(&mut session, |s| s.start_user_turn_materialization(turn_id)).unwrap();

    assert_eq!(
        user_turn_status(&session.turns[0]),
        Some(UserTurnStatus::Materializing)
    );
}

#[test]
fn snapshot_attachment_leaves_turn_unchanged_when_any_snapshot_is_invalid() {
    let mut session = Session::default();
    let turn_id = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("hello"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.start_user_turn_materialization(turn_id)).unwrap();
    let mut invalid = user_read_tool_item("read_2");
    // A still-open lifecycle (no result yet) is invalid for a user-owned
    // snapshot, the same as the pre-lifecycle `output = None` it replaces:
    // `is_user_context_result` requires a settled `Completed` result.
    invalid.lifecycle = ToolLifecycle::pending();

    let result = apply_decider(&mut session, |s| {
        s.attach_user_turn_snapshots(turn_id, vec![user_read_tool_item("read_1"), invalid])
    });

    assert_eq!(result, Err(UserTurnUpdateError::InvalidUserSnapshot));
    let Turn::User(user) = &*session.turns[0] else {
        panic!("expected user turn");
    };
    assert!(user.tool_items().is_empty());
    assert_eq!(user.status(), UserTurnStatus::Materializing);
}

#[test]
fn snapshot_attachment_rejects_duplicate_call_ids_atomically() {
    let mut session = Session::default();
    let turn_id = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("hello"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.start_user_turn_materialization(turn_id)).unwrap();

    let result = apply_decider(&mut session, |s| {
        s.attach_user_turn_snapshots(
            turn_id,
            vec![user_read_tool_item("read_1"), user_read_tool_item("read_1")],
        )
    });

    assert_eq!(result, Err(UserTurnUpdateError::InvalidUserSnapshot));
    let Turn::User(user) = &*session.turns[0] else {
        panic!("expected user turn");
    };
    assert!(user.tool_items().is_empty());
    assert_eq!(user.status(), UserTurnStatus::Materializing);
}

#[test]
fn snapshot_attachment_rejects_call_ids_already_in_session_history() {
    let mut session = Session::default();
    let first = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("first"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.start_user_turn_materialization(first)).unwrap();
    apply_decider(&mut session, |s| {
        s.attach_user_turn_snapshots(first, vec![user_read_tool_item("read_1")])
    })
    .unwrap();
    let second = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("second"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.start_user_turn_materialization(second)).unwrap();

    let result = apply_decider(&mut session, |s| {
        s.attach_user_turn_snapshots(second, vec![user_read_tool_item("read_1")])
    });

    assert_eq!(result, Err(UserTurnUpdateError::InvalidUserSnapshot));
    let Turn::User(user) = &*session.turns[1] else {
        panic!("expected user turn");
    };
    assert!(user.tool_items().is_empty());
    assert_eq!(user.status(), UserTurnStatus::Materializing);
}

#[test]
fn rejection_removes_the_complete_materializing_turn_and_returns_its_items() {
    let mut session = Session::default();
    let turn_id = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("first"))
    })
    .unwrap();
    apply_decider(&mut session, |s| {
        s.append_to_user_turn(turn_id, UserMessage::new("second"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.start_user_turn_materialization(turn_id)).unwrap();

    let items = apply_decider(&mut session, |s| s.reject_user_turn(turn_id)).unwrap();

    assert_eq!(
        items
            .into_iter()
            .map(|item| item.text().to_string())
            .collect::<Vec<_>>(),
        ["first", "second"]
    );
    assert!(session.turns.is_empty());
}

#[test]
fn recovery_removes_materializing_turns_and_returns_their_items_in_order() {
    let first = user_turn(UserTurnStatus::Materializing);
    let second = user_turn(UserTurnStatus::Materializing);
    let Turn::User(first_user) = &first else {
        unreachable!();
    };
    let Turn::User(second_user) = &second else {
        unreachable!();
    };
    let first_id = first_user.id();
    let second_id = second_user.id();
    let mut session = Session {
        turns: arcs(vec![first, user_turn(UserTurnStatus::Ready), second]),
        ..Session::default()
    };

    let restored = apply_certain_decider(&mut session, |s| s.recover_materializing_user_turns());

    assert_eq!(
        restored,
        vec![
            RestoredUserTurn {
                turn_id: first_id,
                items: vec!["hello".to_string()],
            },
            RestoredUserTurn {
                turn_id: second_id,
                items: vec!["hello".to_string()],
            },
        ]
    );
    assert_eq!(session.turns.len(), 1);
    assert_eq!(
        user_turn_status(&session.turns[0]),
        Some(UserTurnStatus::Ready)
    );
}

#[test]
fn invalid_batch_does_not_partially_transition_submitting_turns() {
    let mut session = Session::default();
    let turn_id = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("hello"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.mark_user_turn_ready(turn_id)).unwrap();
    let batch = apply_certain_decider(&mut session, |s| s.select_ready_user_turns());

    let result = apply_decider(&mut session, |s| {
        s.mark_submitting_user_turns_done(&[batch[0], Uuid::new_v4()])
    });

    assert_eq!(result, Err(UserTurnUpdateError::InvalidUserTurnBatch));
    assert_eq!(
        user_turn_status(&session.turns[0]),
        Some(UserTurnStatus::Submitting)
    );
}

#[test]
fn validate_rejects_multiple_pending_user_turns() {
    let session = Session {
        turns: arcs(vec![
            user_turn(UserTurnStatus::Pending),
            user_turn(UserTurnStatus::Pending),
        ]),
        ..Session::default()
    };

    assert!(matches!(
        session.validate(),
        Err(SessionValidationError::MultiplePendingUserTurns)
    ));
}

#[test]
fn validate_accepts_multiple_submitting_user_turns() {
    let session = Session {
        turns: arcs(vec![
            user_turn(UserTurnStatus::Submitting),
            user_turn(UserTurnStatus::Submitting),
        ]),
        ..Session::default()
    };

    assert!(session.validate().is_ok());
}
