//! Transition guards: each `Session` transition refuses (or repairs) the input
//! that would otherwise leave the session in a state `validate()` rejects.

use super::*;
use crate::types::apply_certain_decider;
use crate::types::apply_decider;
use crate::types::event::ApplyError;
use chrono::Duration;

fn assert_session_valid(session: &Session) {
    session.assert_round_trips_for_test();
}

#[test]
fn second_pending_user_turn_is_refused() {
    let mut session = Session::default();
    let first = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("first"))
    })
    .unwrap();

    assert_eq!(
        apply_decider(&mut session, |s| s
            .create_pending_user_turn(UserMessage::new("second"))),
        Err(UserTurnUpdateError::PendingUserTurnExists)
    );

    assert_eq!(session.turns().len(), 1);
    assert_eq!(session.pending_user_turn_id(), Some(first));
    assert_session_valid(&session);
    // Once the first is no longer Pending a new one is accepted.
    apply_decider(&mut session, |s| s.mark_user_turn_ready(first)).unwrap();
    apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("second"))
    })
    .unwrap();
    assert_session_valid(&session);
}

#[test]
fn second_active_assistant_turn_is_refused() {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();

    assert_eq!(
        apply_start_assistant_turn(&mut session),
        Err(AssistantTurnUpdateError::AssistantTurnActive)
    );
    apply_certain_decider(&mut session, |s| s.await_tool_response());
    assert_eq!(
        apply_start_assistant_turn(&mut session),
        Err(AssistantTurnUpdateError::AssistantTurnActive)
    );

    assert_eq!(session.turns().len(), 1);
    assert_session_valid(&session);
    apply_certain_decider(&mut session, |s| {
        s.interrupt_assistant_turn(Default::default())
    });
    apply_start_assistant_turn(&mut session).unwrap();
    assert_session_valid(&session);
}

#[test]
fn finalizing_a_turn_settles_its_open_tool_items() {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let tool = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("fc_1", "call_1", "read", "{}")
    })
    .unwrap();

    apply_decider(&mut session, |s| s.finalize_assistant_turn()).unwrap();

    assert_eq!(
        session.tool_item_status(tool),
        Some(ToolItemStatus::Cancelled)
    );
    assert!(!session.has_open_tool_item());
    assert_session_valid(&session);
}

#[test]
fn interrupting_a_turn_settles_its_open_tool_items() {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let tool = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("fc_1", "call_1", "read", "{}")
    })
    .unwrap();
    apply_certain_decider(&mut session, |s| s.await_tool_response());

    apply_certain_decider(&mut session, |s| {
        s.interrupt_assistant_turn(Default::default())
    });

    assert_eq!(
        session.tool_item_status(tool),
        Some(ToolItemStatus::Cancelled)
    );
    assert_session_valid(&session);
}

#[test]
fn invalid_checklists_are_refused_and_leave_the_current_one() {
    use super::super::todo::{TodoItem, TodoStatus};
    let item = |content: &str, status| TodoItem {
        content: content.to_string(),
        status,
    };
    let mut session = Session::default();
    apply_decider(&mut session, |s| {
        s.replace_todos(vec![item("keep", TodoStatus::Todo)])
    })
    .unwrap();

    let blank = vec![item("  ", TodoStatus::Todo)];
    let two_in_progress = vec![
        item("a", TodoStatus::InProgress),
        item("b", TodoStatus::InProgress),
    ];
    let too_many = (0..21)
        .map(|n| item(&format!("t{n}"), TodoStatus::Todo))
        .collect::<Vec<_>>();
    for invalid in [blank, two_in_progress, too_many] {
        assert!(matches!(
            apply_decider(&mut session, |s| s.replace_todos(invalid)),
            Err(ApplyError::Invalid(SessionValidationError::InvalidTodos(_)))
        ));
    }

    assert_eq!(
        session.todos().iter().cloned().collect::<Vec<_>>(),
        [item("keep", TodoStatus::Todo)]
    );
    assert_session_valid(&session);
}

#[test]
fn end_times_are_clamped_to_the_turn_start() {
    let future = Utc::now() + Duration::hours(1);
    let mut session = Session::default();
    let user = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("first"))
    })
    .unwrap();
    Arc::make_mut(&mut session.turns[0])
        .as_user_mut()
        .unwrap()
        .set_started_at_for_test(future);
    apply_decider(&mut session, |s| {
        s.append_to_user_turn(user, UserMessage::new("more"))
    })
    .unwrap();
    assert_eq!(session.turns[0].as_user().unwrap().ended_at(), future);
    apply_decider(&mut session, |s| s.mark_user_turn_ready(user)).unwrap();
    apply_certain_decider(&mut session, |s| s.select_ready_user_turns());
    apply_decider(&mut session, |s| s.mark_submitting_user_turns_done(&[user])).unwrap();

    apply_start_assistant_turn(&mut session).unwrap();
    Arc::make_mut(&mut session.turns[1])
        .as_assistant_mut()
        .unwrap()
        .set_started_at_for_test(future);
    apply_decider(&mut session, |s| s.finalize_assistant_turn()).unwrap();
    assert_eq!(
        session.turns[1].as_assistant().unwrap().ended_at(),
        Some(future)
    );

    apply_start_assistant_turn(&mut session).unwrap();
    Arc::make_mut(&mut session.turns[2])
        .as_assistant_mut()
        .unwrap()
        .set_started_at_for_test(future);
    apply_certain_decider(&mut session, |s| {
        s.interrupt_assistant_turn(Default::default())
    });
    assert_eq!(
        session.turns[2].as_assistant().unwrap().ended_at(),
        Some(future)
    );
    assert_session_valid(&session);
}
