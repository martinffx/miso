use super::*;

#[test]
fn finalized_user_and_assistant_turns_render_in_order() {
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(user_turn(Uuid::new_v4(), "hello"));
    session
        .turns_mut_for_test()
        .push(assistant_turn(TurnStatus::Finalized, &["hi\nthere"]));

    let rendered = render_session_lines(&(&session).into());

    assert_eq!(
        line_texts(&rendered.to_vec()),
        ["> hello", "", "⏺ hi", "  there"]
    );
}

#[test]
fn finalized_exchanges_are_separated_by_blank_lines() {
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(user_turn(Uuid::new_v4(), "hello"));
    session.turns_mut_for_test().push(assistant_turn(
        TurnStatus::Finalized,
        &["Hello! How can I help?"],
    ));
    session
        .turns_mut_for_test()
        .push(user_turn(Uuid::new_v4(), "hi!"));
    session.turns_mut_for_test().push(assistant_turn(
        TurnStatus::Finalized,
        &["Hi! What would you like to work on?"],
    ));

    let rendered = render_session_lines(&(&session).into());

    assert_eq!(
        line_texts(&rendered.to_vec()),
        [
            "> hello",
            "",
            "⏺ Hello! How can I help?",
            "",
            "> hi!",
            "",
            "⏺ Hi! What would you like to work on?",
        ]
    );
}

#[test]
fn multi_item_user_turns_render_in_submission_order() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(user_turn_with_items(
        Uuid::new_v4(),
        &["first", "second", "third"],
        UserTurnStatus::Done,
    ));

    let rendered = render_session_lines(&(&session).into());

    assert_eq!(
        line_texts(&rendered.to_vec()),
        ["> first", "", "> second", "", "> third"]
    );
}

#[test]
fn a_streaming_answer_draws_its_complete_and_partial_lines() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn(
        TurnStatus::Streaming,
        &["complete one\ncomplete two\npartial"],
    ));

    let rendered = render_session_lines(&(&session).into());

    assert_eq!(
        line_texts(&rendered.to_vec()),
        ["⏺ complete one", "  complete two", "  partial"]
    );
}

#[test]
fn a_queued_user_turn_after_a_streaming_answer_is_laid_out_in_order() {
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(user_turn(Uuid::new_v4(), "first"));
    session
        .turns_mut_for_test()
        .push(assistant_turn(TurnStatus::Streaming, &["stable\npartial"]));
    session
        .turns_mut_for_test()
        .push(user_turn(Uuid::new_v4(), "follow up"));

    let rendered = render_session_lines(&(&session).into());

    assert_eq!(
        line_texts(&rendered.to_vec()),
        ["> first", "", "⏺ stable", "  partial", "", "> follow up"]
    );
}

#[test]
fn multi_item_queued_user_turns_after_a_streaming_answer_render_each_message() {
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(user_turn(Uuid::new_v4(), "first"));
    session
        .turns_mut_for_test()
        .push(assistant_turn(TurnStatus::Streaming, &["stable\npartial"]));
    session.turns_mut_for_test().push(user_turn_with_items(
        Uuid::new_v4(),
        &["follow up", "with detail"],
        UserTurnStatus::Pending,
    ));

    let rendered = render_session_lines(&(&session).into());

    assert_eq!(
        line_texts(&rendered.to_vec()),
        [
            "> first",
            "",
            "⏺ stable",
            "  partial",
            "",
            "> follow up",
            "",
            "> with detail",
        ]
    );
}

#[test]
fn an_empty_streaming_answer_does_not_break_the_turns_around_it() {
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(user_turn(Uuid::new_v4(), "first"));
    session
        .turns_mut_for_test()
        .push(assistant_turn(TurnStatus::Streaming, &[""]));
    session
        .turns_mut_for_test()
        .push(user_turn(Uuid::new_v4(), "follow up"));

    let rendered = render_session_lines(&(&session).into());

    assert_eq!(
        line_texts(&rendered.to_vec()),
        ["> first", "", "> follow up"]
    );
}

#[test]
fn rendered_lines_are_sanitized() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn(
        TurnStatus::Finalized,
        &["safe\u{1b}[31munsafe"],
    ));

    let rendered = render_session_lines(&(&session).into());

    assert_eq!(line_texts(&rendered.to_vec()), ["⏺ safeunsafe"]);
}

#[test]
fn a_running_answer_grows_in_place_as_more_text_arrives() {
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(user_turn(Uuid::new_v4(), "first"));
    session
        .turns_mut_for_test()
        .push(assistant_turn(TurnStatus::Streaming, &["stable\npartial"]));
    session
        .turns_mut_for_test()
        .push(user_turn(Uuid::new_v4(), "follow up"));

    let Turn::Assistant(assistant) = &mut session.turns_mut_for_test()[1] else {
        panic!("expected assistant turn");
    };
    let Item::Response(response) = std::sync::Arc::make_mut(&mut assistant.items_mut_for_test()[0])
    else {
        panic!("expected response item");
    };
    response.push_text_for_test(" more");

    let rendered = render_session_lines(&(&session).into());
    assert_eq!(
        line_texts(&rendered.to_vec()),
        [
            "> first",
            "",
            "⏺ stable",
            "  partial more",
            "",
            "> follow up"
        ]
    );
}

#[test]
fn a_closed_assistant_turn_keeps_its_thinking_card_before_a_user_shell_call() {
    for status in [TurnStatus::Streaming, TurnStatus::AwaitingToolResponse] {
        let mut session = Session::default();
        session
            .turns_mut_for_test()
            .push(user_turn(Uuid::new_v4(), "first"));
        session.turns_mut_for_test().push(assistant_turn_with_items(
            status,
            vec![thinking_item("pondered", ReasoningItemStatus::Completed)],
        ));
        session.turns_mut_for_test().push(user_shell_turn(
            Uuid::new_v4(),
            "ls",
            UserTurnStatus::Recorded,
            ToolItemStatus::Completed,
        ));

        let lines = line_texts(&render_session_lines(&(&session).into()).to_vec());
        assert!(
            lines.iter().any(|line| line.contains("shell(ls)")),
            "{status:?}: {lines:?}"
        );
        assert!(
            lines.iter().any(|line| line.contains("pondered")),
            "{status:?}: {lines:?}"
        );
    }
}

/// A User Turn holding one user-context `shell` call, as `SubmitShell` records it.
fn user_shell_turn(
    tool_id: Uuid,
    command: &str,
    status: UserTurnStatus,
    tool_status: ToolItemStatus,
) -> Turn {
    let tool = ToolItem::fixture(
        "shell",
        format!(r#"{{"command":"{command}"}}"#),
        tool_status,
        (tool_status == ToolItemStatus::Completed).then(|| {
            miso_core::types::fixture_tool_result(ToolItemStatus::Completed, "out".to_string())
        }),
    )
    .with_id(tool_id)
    .with_origin(ToolItemOrigin::user_context("user-shell"));
    Turn::User(
        UserTurn::for_test(
            Uuid::new_v4(),
            timestamp(),
            &[&format!("!{command}")],
            status,
        )
        .with_tool_item(tool),
    )
}

#[test]
fn a_running_user_shell_call_renders_a_shell_card_with_live_output() {
    let tool_id = Uuid::new_v4();
    let mut session = Session::default();
    session.turns_mut_for_test().push(user_shell_turn(
        tool_id,
        "make test",
        UserTurnStatus::Materializing,
        ToolItemStatus::Running,
    ));

    let rendered = render_session_lines_with_live_shell_output(
        &(&session).into(),
        RenderContext {
            theme: &default_theme(),
            width: 80,
            thinking_tick: 0,
            verbosity: Verbosity::Verbose,
            last_queued: None,
        },
        &HashMap::from([(
            tool_id,
            vec![ShellOutputChunk::Stdout("compiling".to_string())].into(),
        )]),
    );

    let lines = line_texts(&rendered.to_vec());
    // The standard shell card, and no separate prompt line.
    assert!(
        lines.iter().any(|line| line.contains("shell(make test)")),
        "{lines:?}"
    );
    assert!(
        !lines.iter().any(|line| line.contains("> !make test")),
        "{lines:?}"
    );
    assert!(
        lines.iter().any(|line| line.contains("compiling")),
        "{lines:?}"
    );
}

#[test]
fn a_user_shell_call_is_one_standard_shell_card_with_its_status_and_output() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(user_shell_turn(
        Uuid::new_v4(),
        "ls",
        UserTurnStatus::Recorded,
        ToolItemStatus::Completed,
    ));

    let lines = line_texts(&render_session_lines(&(&session).into()).to_vec());

    assert_eq!(
        lines
            .iter()
            .filter(|line| line.contains("shell(ls)"))
            .count(),
        1,
        "{lines:?}"
    );
    assert!(
        !lines.iter().any(|line| line.contains("> !ls")),
        "{lines:?}"
    );
}

#[test]
fn a_user_turn_hides_its_read_tool_items_but_shows_its_shell_call() {
    let mut session = Session::default();
    let read = ToolItem::fixture("read", r#"{"path":"a.rs"}"#, ToolItemStatus::Running, None)
        .with_origin(ToolItemOrigin::user_context("user-read"));
    let Turn::User(turn) = user_shell_turn(
        Uuid::new_v4(),
        "ls",
        UserTurnStatus::Materializing,
        ToolItemStatus::Running,
    ) else {
        unreachable!()
    };
    session
        .turns_mut_for_test()
        .push(Turn::User(turn.with_tool_item(read)));

    let lines = line_texts(&render_session_lines(&(&session).into()).to_vec());

    assert!(
        lines.iter().any(|line| line.contains("shell(ls)")),
        "{lines:?}"
    );
    assert!(
        !lines.iter().any(|line| line.contains("read(")),
        "{lines:?}"
    );
}

#[test]
fn a_recorded_user_shell_call_and_the_text_after_it_both_draw() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(user_shell_turn(
        Uuid::new_v4(),
        "ls",
        UserTurnStatus::Recorded,
        ToolItemStatus::Completed,
    ));
    session
        .turns_mut_for_test()
        .push(user_turn(Uuid::new_v4(), "after"));

    let lines = line_texts(&render_session_lines(&(&session).into()).to_vec());

    assert!(
        lines.iter().any(|line| line.contains("shell(ls)")),
        "{lines:?}"
    );
    assert!(
        !lines.iter().any(|line| line.contains("> !ls")),
        "{lines:?}"
    );
    assert!(
        lines.iter().any(|line| line.contains("> after")),
        "{lines:?}"
    );
}

#[test]
fn an_interrupted_assistant_turn_renders_its_partial_output() {
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn(TurnStatus::Interrupted, &["cut off"]));

    let rendered = render_session_lines(&(&session).into());

    assert_eq!(line_texts(&rendered.to_vec()), ["⏺ cut off"]);
}

#[test]
fn interrupted_assistant_tool_output_renders_with_assistant_history() {
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(Turn::Assistant(AssistantTurn::for_test(
            TurnStatus::Interrupted,
            timestamp(),
            vec![
                Item::Response(ResponseItem::for_test("assistant asks:")),
                Item::Tool(ToolItem::fixture(
                    "approval",
                    "Need approval?",
                    ToolItemStatus::Completed,
                    Some(miso_core::types::fixture_tool_result(
                        ToolItemStatus::Completed,
                        "approved".to_string(),
                    )),
                )),
            ],
        )));

    let rendered = render_session_lines(&(&session).into());

    assert_eq!(
        line_texts(&rendered.to_vec()),
        [
            "⏺ assistant asks:",
            "",
            "⏺ approval(Need approval?)",
            "  - Need approval?",
            "    approved",
        ]
    );
}
