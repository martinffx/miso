use super::*;

#[test]
fn assistant_turn_start_append_finalize_and_in_flight_detection() {
    let mut session = Session::default();

    assert!(!session.is_in_flight());
    session.start_assistant_turn().unwrap();
    assert!(session.is_in_flight());

    let Turn::Assistant(assistant) = &*session.turns[0] else {
        panic!("expected assistant turn");
    };
    assert_eq!(assistant.status(), TurnStatus::Streaming);
    assert_eq!(assistant.response_text(), "");
    assert!(assistant.ended_at().is_none());

    session.append_response_text("hello");
    session.append_response_text(" world");
    session.finalize_assistant_turn().unwrap();

    let Turn::Assistant(assistant) = &*session.turns[0] else {
        panic!("expected assistant turn");
    };
    assert_eq!(assistant.response_text(), "hello world");
    assert_eq!(assistant.status(), TurnStatus::Finalized);
    assert!(assistant.ended_at().is_some());
    assert!(!session.is_in_flight());
}

#[test]
fn interrupt_keeps_partial_text_even_when_pending_user_turns_follow() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();
    session.append_response_text("partial");
    let user_turn_id = session
        .create_pending_user_turn(UserMessage::new("follow up"))
        .unwrap();

    session.interrupt_assistant_turn();

    let Turn::Assistant(assistant) = &*session.turns[0] else {
        panic!("expected assistant turn");
    };
    assert_eq!(assistant.response_text(), "partial");
    assert_eq!(assistant.status(), TurnStatus::Interrupted);
    assert!(assistant.ended_at().is_some());
    assert!(session.last_turn_interrupted());
    assert_eq!(session.pending_user_turn_id(), Some(user_turn_id));
}

#[test]
fn multiple_response_items_concatenate_without_separator() {
    let assistant = AssistantTurn {
        id: Uuid::new_v4(),
        started_at: Utc::now(),
        items: arcs(vec![response_item("hello"), response_item(" world")]),
        status: AssistantTurnStatus::Finalized {
            ended_at: Utc::now(),
        },
    };

    assert_eq!(assistant.response_text(), "hello world");
}
