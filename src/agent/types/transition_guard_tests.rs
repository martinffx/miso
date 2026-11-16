//! Transition guards: each `Session` transition refuses (or repairs) the input
//! that would otherwise leave the session in a state `validate()` rejects.

use super::*;
use chrono::Duration;

fn assert_session_valid(session: &Session) {
    session.assert_round_trips_for_test();
}

#[test]
fn second_pending_user_turn_is_refused() {
    let mut session = Session::default();
    let first = session
        .create_pending_user_turn(UserMessage::new("first"))
        .unwrap();

    assert_eq!(
        session.create_pending_user_turn(UserMessage::new("second")),
        Err(UserTurnUpdateError::PendingUserTurnExists)
    );

    assert_eq!(session.turns().len(), 1);
    assert_eq!(session.pending_user_turn_id(), Some(first));
    assert_session_valid(&session);
    // Once the first is no longer Pending a new one is accepted.
    session.mark_user_turn_ready(first).unwrap();
    session
        .create_pending_user_turn(UserMessage::new("second"))
        .unwrap();
    assert_session_valid(&session);
}

#[test]
fn second_active_assistant_turn_is_refused() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();

    assert_eq!(
        session.start_assistant_turn(),
        Err(AssistantTurnUpdateError::AssistantTurnActive)
    );
    session.await_tool_response();
    assert_eq!(
        session.start_assistant_turn(),
        Err(AssistantTurnUpdateError::AssistantTurnActive)
    );

    assert_eq!(session.turns().len(), 1);
    assert_session_valid(&session);
    session.interrupt_assistant_turn();
    session.start_assistant_turn().unwrap();
    assert_session_valid(&session);
}

#[test]
fn finalizing_a_turn_settles_its_open_tool_items() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();
    let tool = session
        .append_provider_tool_call("fc_1", "call_1", "read", "{}")
        .unwrap();

    session.finalize_assistant_turn().unwrap();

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
    session.start_assistant_turn().unwrap();
    let tool = session
        .append_provider_tool_call("fc_1", "call_1", "read", "{}")
        .unwrap();
    session.await_tool_response();

    session.interrupt_assistant_turn();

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
    session
        .replace_todos(vec![item("keep", TodoStatus::Todo)])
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
            session.replace_todos(invalid),
            Err(SessionValidationError::InvalidTodos(_))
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
    let user = session
        .create_pending_user_turn(UserMessage::new("first"))
        .unwrap();
    Arc::make_mut(&mut session.turns[0])
        .as_user_mut()
        .unwrap()
        .set_started_at_for_test(future);
    session
        .append_to_user_turn(user, UserMessage::new("more"))
        .unwrap();
    assert_eq!(session.turns[0].as_user().unwrap().ended_at(), future);

    session.start_assistant_turn().unwrap();
    Arc::make_mut(&mut session.turns[1])
        .as_assistant_mut()
        .unwrap()
        .set_started_at_for_test(future);
    session.finalize_assistant_turn().unwrap();
    assert_eq!(
        session.turns[1].as_assistant().unwrap().ended_at(),
        Some(future)
    );

    session.start_assistant_turn().unwrap();
    Arc::make_mut(&mut session.turns[2])
        .as_assistant_mut()
        .unwrap()
        .set_started_at_for_test(future);
    session.interrupt_assistant_turn();
    assert_eq!(
        session.turns[2].as_assistant().unwrap().ended_at(),
        Some(future)
    );
    assert_session_valid(&session);
}
