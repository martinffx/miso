use super::*;
use crate::types::apply_decider;

#[test]
fn assistant_turn_start_append_finalize_and_in_flight_detection() {
    let mut session = Session::default();

    assert!(!session.is_in_flight());
    apply_start_assistant_turn(&mut session).unwrap();
    assert!(session.is_in_flight());

    let Turn::Assistant(assistant) = &*session.turns[0] else {
        panic!("expected assistant turn");
    };
    assert_eq!(assistant.status(), TurnStatus::Streaming);
    assert_eq!(assistant.response_text(), "");
    assert!(assistant.ended_at().is_none());

    apply_response_text(&mut session, "hello").unwrap();
    apply_response_text(&mut session, " world").unwrap();
    apply_decider(&mut session, |s| s.finalize_assistant_turn()).unwrap();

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
    apply_start_assistant_turn(&mut session).unwrap();
    apply_response_text(&mut session, "partial").unwrap();
    let user_turn_id = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("follow up"))
    })
    .unwrap();

    apply_certain_decider(&mut session, |s| {
        s.interrupt_assistant_turn(Default::default())
    });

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
    apply_start_assistant_turn(&mut session).unwrap();

    assert!(apply_certain_decider(&mut session, |s| s.await_tool_response()));
    assert!(session.has_active_assistant_turn());
    assert!(!session.is_in_flight());
    assert!(apply_certain_decider(&mut session, |s| s.resume_assistant_continuation()));
    assert!(session.is_in_flight());
    apply_decider(&mut session, |s| s.finalize_assistant_turn()).unwrap();

    assert_eq!(
        session.turns()[0].as_assistant().unwrap().status(),
        TurnStatus::Finalized
    );
}

#[test]
fn refused_transitions_leave_the_session_same() {
    let empty = Session::default();
    assert_refused_leaves_same(&empty, |s| {
        assert!(!apply_certain_decider(s, |x| x.await_tool_response()));
    });
    assert_refused_leaves_same(&empty, |s| {
        assert!(!apply_certain_decider(s, |x| x.resume_assistant_continuation()));
    });
    assert_refused_leaves_same(&empty, |s| {
        assert_eq!(
            apply_decider(s, |x| x.finalize_assistant_turn()),
            Err(AssistantTurnUpdateError::NoStreamingAssistantTurn)
        );
    });
    assert_refused_leaves_same(&empty, |s| {
        apply_certain_decider(s, |x| x.interrupt_assistant_turn(Default::default()));
    });
    assert_refused_leaves_same(&empty, |s| {
        apply_certain_decider(s, |x| x.interrupt_assistant_turn(InterruptCause::Restart));
    });

    let mut streaming = Session::default();
    apply_start_assistant_turn(&mut streaming).unwrap();
    assert_refused_leaves_same(&streaming, |s| {
        assert!(!apply_certain_decider(s, |x| x.resume_assistant_continuation()));
    });
    assert_refused_leaves_same(&streaming, |s| {
        assert_eq!(
            apply_start_assistant_turn(s),
            Err(AssistantTurnUpdateError::AssistantTurnActive)
        );
    });

    let mut awaiting = streaming.clone();
    apply_certain_decider(&mut awaiting, |s| s.await_tool_response());
    assert_refused_leaves_same(&awaiting, |s| {
        assert!(!apply_certain_decider(s, |x| x.await_tool_response()));
    });
    assert_refused_leaves_same(&awaiting, |s| {
        assert_eq!(
            apply_decider(s, |x| x.finalize_assistant_turn()),
            Err(AssistantTurnUpdateError::NoStreamingAssistantTurn)
        );
    });

    let mut ended = streaming.clone();
    apply_decider(&mut ended, |s| s.finalize_assistant_turn()).unwrap();
    assert_refused_leaves_same(&ended, |s| {
        apply_certain_decider(s, |x| x.interrupt_assistant_turn(Default::default()));
    });
    assert_refused_leaves_same(&ended, |s| {
        apply_certain_decider(s, |x| x.interrupt_assistant_turn(InterruptCause::Restart));
    });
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
