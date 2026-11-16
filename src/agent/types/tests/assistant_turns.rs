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
    let assistant = AssistantTurn::for_test(
        TurnStatus::Finalized,
        Utc::now(),
        vec![response_item("hello"), response_item(" world")],
    );

    assert_eq!(assistant.response_text(), "hello world");
}

fn assert_refused_leaves_same(session: &Session, act: impl FnOnce(&mut Session)) {
    let mut after = session.clone();
    act(&mut after);
    assert!(session.same(&after));
}

#[test]
fn await_resume_and_finalize_walk_the_legal_transitions() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();

    assert!(session.await_tool_response());
    assert!(session.has_active_assistant_turn());
    assert!(!session.is_in_flight());
    assert!(session.resume_assistant_continuation());
    assert!(session.is_in_flight());
    session.finalize_assistant_turn().unwrap();

    assert_eq!(
        session.turns()[0].as_assistant().unwrap().status(),
        TurnStatus::Finalized
    );
}

#[test]
fn refused_transitions_leave_the_session_same() {
    let empty = Session::default();
    assert_refused_leaves_same(&empty, |s| assert!(!s.await_tool_response()));
    assert_refused_leaves_same(&empty, |s| assert!(!s.resume_assistant_continuation()));
    assert_refused_leaves_same(&empty, |s| {
        assert_eq!(
            s.finalize_assistant_turn(),
            Err(AssistantTurnUpdateError::NoStreamingAssistantTurn)
        );
    });
    assert_refused_leaves_same(&empty, |s| s.interrupt_assistant_turn());
    assert_refused_leaves_same(&empty, |s| assert!(!s.recover_open_tool_response_turns()));

    let mut streaming = Session::default();
    streaming.start_assistant_turn().unwrap();
    assert_refused_leaves_same(&streaming, |s| assert!(!s.resume_assistant_continuation()));
    assert_refused_leaves_same(&streaming, |s| {
        assert_eq!(
            s.start_assistant_turn(),
            Err(AssistantTurnUpdateError::AssistantTurnActive)
        );
    });

    let mut awaiting = streaming.clone();
    awaiting.await_tool_response();
    assert_refused_leaves_same(&awaiting, |s| assert!(!s.await_tool_response()));
    assert_refused_leaves_same(&awaiting, |s| {
        assert_eq!(
            s.finalize_assistant_turn(),
            Err(AssistantTurnUpdateError::NoStreamingAssistantTurn)
        );
    });

    let mut ended = streaming.clone();
    ended.finalize_assistant_turn().unwrap();
    assert_refused_leaves_same(&ended, |s| s.interrupt_assistant_turn());
    assert_refused_leaves_same(&ended, |s| assert!(!s.recover_open_tool_response_turns()));
}

#[test]
fn final_answer_is_the_response_after_the_last_tool_call() {
    let tool = || {
        Item::Tool(ToolItem::fixture(
            "bash",
            "pwd",
            ToolItemStatus::Completed,
            Some(fixture_tool_result(ToolItemStatus::Completed, "ok".into())),
        ))
    };
    let turn = |items| AssistantTurn::for_test(TurnStatus::Finalized, Utc::now(), items);

    let narrated = turn(vec![
        response_item("Let me look. "),
        tool(),
        response_item("The "),
        tool(),
        response_item("answer"),
    ]);
    assert_eq!(narrated.final_answer(), "answer");

    let nothing_after = turn(vec![response_item("Let me look."), tool()]);
    assert_eq!(nothing_after.final_answer(), "Let me look.");

    let blank_after = turn(vec![response_item("Done."), tool(), response_item("  ")]);
    assert_eq!(blank_after.final_answer(), "Done.  ");

    let no_tools = turn(vec![response_item("just "), response_item("text")]);
    assert_eq!(no_tools.final_answer(), "just text");
}
