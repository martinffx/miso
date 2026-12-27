use super::*;

#[test]
fn an_asked_question_is_offered_once_the_response_is_complete() {
    let (mut session, id) = session_asking(QUESTION_INPUT);

    // It is open and in progress, but nothing is offered while the response streams.
    assert_eq!(session.tool_item_status(id), Some(ToolItemStatus::Running));
    assert!(session.has_open_tool_item());
    assert!(session.asked_questions().is_empty());

    assert!(apply_certain_decider(&mut session, |s| s.await_tool_response()));
    let asked = session.asked_questions();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].0, id);
    assert_eq!(asked[0].1.questions[0].id, "q");
}

#[test]
fn an_asked_question_is_listed_while_an_approval_waits() {
    let (mut session, question) = session_asking(QUESTION_INPUT);
    let shell = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("fc_s", "call_s", "shell", r#"{"command":"pwd"}"#)
    })
    .unwrap();
    apply_decider(&mut session, |s| {
        s.prepare_provider_tool(shell, gate_request())
    })
    .unwrap();
    assert!(apply_certain_decider(&mut session, |s| s.await_tool_response()));

    // Which to show first is the UI's rule; the Session lists both.
    assert_eq!(session.awaiting_approvals().len(), 1);
    let listed = |session: &Session| -> Vec<ItemId> {
        session
            .asked_questions()
            .iter()
            .map(|(id, _)| *id)
            .collect()
    };
    assert_eq!(listed(&session), vec![question]);

    apply_decider(&mut session, |s| {
        s.approve_provider_tool(shell, Approver::Auto)
    })
    .unwrap();
    assert!(session.awaiting_approvals().is_empty());
    assert_eq!(listed(&session), vec![question]);
}

#[test]
fn answering_settles_the_question_and_interrupting_withdraws_it() {
    let (mut answered, id) = session_asking(QUESTION_INPUT);
    assert!(apply_certain_decider(&mut answered, |s| s.await_tool_response()));
    apply_decider(&mut answered, |s| {
        s.settle_provider_tool(
            id,
            crate::miso_core::tool::ToolResult::Completed {
                output: crate::miso_core::tool::ToolOutput::from("answer"),
            },
        )
    })
    .unwrap();
    assert_eq!(
        answered.tool_item_status(id),
        Some(ToolItemStatus::Completed)
    );
    assert!(answered.asked_questions().is_empty());
    assert!(!answered.has_open_tool_item());

    let (mut withdrawn, id) = session_asking(QUESTION_INPUT);
    assert!(apply_certain_decider(&mut withdrawn, |s| s.await_tool_response()));
    apply_certain_decider(&mut withdrawn, |s| {
        s.interrupt_assistant_turn(Default::default())
    });
    assert_eq!(
        withdrawn.tool_item_status(id),
        Some(ToolItemStatus::Interrupted)
    );
    assert!(withdrawn.asked_questions().is_empty());
}

#[test]
fn only_a_question_call_can_be_asked_and_a_stored_one_must_be_a_question() {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let shell = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("fc_s", "call_s", "shell", "{}")
    })
    .unwrap();
    assert!(apply_decider(&mut session, |s| s.ask_provider_question(shell)).is_err());

    // A Question lifecycle on another tool is rejected when a stored session is parsed.
    let (mut stored, id) = session_asking(QUESTION_INPUT);
    let Some(Turn::Assistant(turn)) = stored.turns.back_mut().map(Arc::make_mut) else {
        unreachable!()
    };
    let Item::Tool(tool) = Arc::make_mut(&mut turn.items_mut_for_test()[0]) else {
        unreachable!()
    };
    assert_eq!(tool.id, id);
    tool.name = "shell".into();
    assert!(stored.validate().is_err());
}

#[test]
fn every_asked_question_is_listed_whatever_else_waits_and_a_withdrawn_one_is_not() {
    let (mut session, question) = session_asking(QUESTION_INPUT);
    let second = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("fc_q2", "call_q2", "question", QUESTION_INPUT)
    })
    .unwrap();
    apply_decider(&mut session, |s| s.ask_provider_question(second)).unwrap();
    let shell = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("fc_s", "call_s", "shell", r#"{"command":"pwd"}"#)
    })
    .unwrap();
    apply_decider(&mut session, |s| {
        s.prepare_provider_tool(shell, gate_request())
    })
    .unwrap();

    // Nothing is offered while the response streams.
    assert!(session.asked_questions().is_empty());
    assert!(apply_certain_decider(&mut session, |s| s.await_tool_response()));

    // An approval is waiting, yet both questions can be answered, in call order.
    assert_eq!(session.awaiting_approvals().len(), 1);
    let listed: Vec<_> = session
        .asked_questions()
        .iter()
        .map(|(id, _)| *id)
        .collect();
    assert_eq!(listed, vec![question, second]);

    apply_certain_decider(&mut session, |s| {
        s.interrupt_assistant_turn(Default::default())
    });
    assert!(session.asked_questions().is_empty());
}
