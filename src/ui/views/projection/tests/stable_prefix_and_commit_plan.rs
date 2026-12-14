use super::*;
use crate::agent::types::apply_decider;

#[test]
fn unaccepted_user_turn_blocks_stable_prefix_until_done() {
    for status in [
        crate::agent::types::UserTurnStatus::Pending,
        crate::agent::types::UserTurnStatus::Materializing,
        crate::agent::types::UserTurnStatus::Ready,
        crate::agent::types::UserTurnStatus::Submitting,
    ] {
        let mut session = Session::default();
        apply_decider(&mut session, |s| {
            s.create_pending_user_turn(crate::agent::types::UserMessage::new("rejectable"))
        })
        .unwrap();
        let Turn::User(user) = &mut session.turns_mut_for_test()[0] else {
            panic!("user");
        };
        user.set_status_for_test(status);
        session
            .turns_mut_for_test()
            .push(assistant_turn(TurnStatus::Finalized, &["later"]));
        let rendered = render_session_lines_with_style_and_tick(
            &session,
            &crate::ui::theme::default_theme(),
            80,
            0,
            Verbosity::Verbose,
        );
        assert_eq!(rendered.stable_line_count, 0);
        assert!(rendered.len() > 0);
        session.turns_mut_for_test().remove(0);
        let after = render_session_lines_with_style_and_tick(
            &session,
            &crate::ui::theme::default_theme(),
            80,
            0,
            Verbosity::Verbose,
        );
        assert!(after.stable_line_count > 0);
    }
}

#[test]
fn finalized_user_and_assistant_turns_render_as_stable_lines() {
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(user_turn(Uuid::new_v4(), "hello"));
    session
        .turns_mut_for_test()
        .push(assistant_turn(TurnStatus::Finalized, &["hi\nthere"]));

    let rendered = render_session_lines(&session);

    assert_eq!(
        line_texts(&rendered.to_vec()),
        ["> hello", "", "⏺ hi", "  there"]
    );
    assert_eq!(rendered.stable_line_count, 4);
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

    let rendered = render_session_lines(&session);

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
    assert_eq!(rendered.stable_line_count, 7);
}

#[test]
fn multi_item_user_turns_render_in_submission_order() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(user_turn_with_items(
        Uuid::new_v4(),
        &["first", "second", "third"],
        UserTurnStatus::Done,
    ));

    let rendered = render_session_lines(&session);

    assert_eq!(
        line_texts(&rendered.to_vec()),
        ["> first", "  ", "  second", "  ", "  third"]
    );
    assert_eq!(rendered.stable_line_count, 5);
}

#[test]
fn streaming_assistant_trailing_partial_line_is_not_stable() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn(
        TurnStatus::Streaming,
        &["complete one\ncomplete two\npartial"],
    ));

    let rendered = render_session_lines(&session);

    assert_eq!(
        line_texts(&rendered.to_vec()),
        ["⏺ complete one", "  complete two", "  partial"]
    );
    assert_eq!(rendered.stable_line_count, 2);
}

#[test]
fn streaming_response_separator_stays_with_unstable_partial() {
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(user_turn(Uuid::new_v4(), "hello"));
    session.turns_mut_for_test().push(assistant_turn(
        TurnStatus::Streaming,
        &["Hello! How can I help?"],
    ));

    let rendered = render_session_lines(&session);

    assert_eq!(
        line_texts(&rendered.to_vec()),
        ["> hello", "", "⏺ Hello! How can I help?"]
    );
    assert_eq!(rendered.stable_line_count, 1);

    let plan = plan_line_commit(&rendered, 0);
    let tail = visible_tail(&rendered, plan.next_committed_line_count, 1);

    assert_eq!(line_texts(&plan.newly_committed), ["> hello"]);
    assert_eq!(line_texts(&tail), ["⏺ Hello! How can I help?"]);
}

#[test]
fn rendered_lines_are_sanitized() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn(
        TurnStatus::Finalized,
        &["safe\u{1b}[31munsafe"],
    ));

    let rendered = render_session_lines(&session);

    assert_eq!(line_texts(&rendered.to_vec()), ["⏺ safeunsafe"]);
    assert_eq!(rendered.stable_line_count, 1);
}

#[test]
fn commit_plan_commits_all_stable_lines_immediately() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn(
        TurnStatus::Finalized,
        &["one\ntwo\nthree\nfour"],
    ));
    let rendered = render_session_lines(&session);

    let plan = plan_line_commit(&rendered, 0);
    let tail = visible_tail(&rendered, plan.next_committed_line_count, 2);

    assert_eq!(
        line_texts(&plan.newly_committed),
        ["⏺ one", "  two", "  three", "  four"]
    );
    assert_eq!(plan.next_committed_line_count, 4);
    assert!(tail.is_empty());
}

#[test]
fn commit_plan_never_moves_cursor_backward() {
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn(TurnStatus::Finalized, &["one\ntwo"]));
    let rendered = render_session_lines(&session);

    let plan = plan_line_commit(&rendered, 2);

    assert!(plan.newly_committed.is_empty());
    assert_eq!(plan.next_committed_line_count, 2);
}

#[test]
fn commit_plan_clips_the_viewport_but_retains_unstable_lines_for_later_commit() {
    let mut rendered = RenderedSession::from_lines(
        [
            "stable one",
            "stable two",
            "unstable one",
            "unstable two",
            "partial",
        ]
        .into_iter()
        .map(|line| Line::from(line.to_string()))
        .collect(),
    );
    rendered.stable_line_count = 2;

    let plan = plan_line_commit(&rendered, 0);
    let tail = visible_tail(&rendered, plan.next_committed_line_count, 1);

    assert_eq!(
        line_texts(&plan.newly_committed),
        ["stable one", "stable two"]
    );
    assert_eq!(plan.next_committed_line_count, 2);
    assert_eq!(line_texts(&tail), ["partial"]);
    rendered.stable_line_count = rendered.len();
    let accepted = plan_line_commit(&rendered, plan.next_committed_line_count);
    let accepted_tail = visible_tail(&rendered, accepted.next_committed_line_count, 1);
    assert_eq!(
        line_texts(&accepted.newly_committed),
        ["unstable one", "unstable two", "partial"]
    );
    assert!(accepted_tail.is_empty());
}

#[test]
fn interrupted_assistant_turns_are_stable() {
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn(TurnStatus::Interrupted, &["cut off"]));

    let rendered = render_session_lines(&session);

    assert_eq!(line_texts(&rendered.to_vec()), ["⏺ cut off"]);
    assert_eq!(rendered.stable_line_count, 1);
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
                    Some(crate::agent::types::fixture_tool_result(
                        ToolItemStatus::Completed,
                        "approved".to_string(),
                    )),
                )),
            ],
        )));

    let rendered = render_session_lines(&session);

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
    assert_eq!(rendered.stable_line_count, 5);
}

#[test]
fn pending_user_turns_after_streaming_tail_remain_visible_but_uncommitted() {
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

    let rendered = render_session_lines(&session);

    assert_eq!(
        line_texts(&rendered.to_vec()),
        ["> first", "", "⏺ stable", "  partial", "", "> follow up"]
    );
    assert_eq!(rendered.stable_line_count, 3);
}

#[test]
fn multi_item_pending_user_turns_after_streaming_tail_remain_visible_but_uncommitted() {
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

    let rendered = render_session_lines(&session);

    assert_eq!(
        line_texts(&rendered.to_vec()),
        [
            "> first",
            "",
            "⏺ stable",
            "  partial",
            "",
            "> follow up",
            "  ",
            "  with detail",
        ]
    );
    assert_eq!(rendered.stable_line_count, 3);
}

#[test]
fn pending_user_turns_after_empty_streaming_assistant_remain_uncommitted() {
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

    let rendered = render_session_lines(&session);

    assert_eq!(
        line_texts(&rendered.to_vec()),
        ["> first", "", "> follow up"]
    );
    assert_eq!(rendered.stable_line_count, 1);

    let plan = plan_line_commit(&rendered, 0);
    let tail = visible_tail(&rendered, plan.next_committed_line_count, 1);
    assert_eq!(line_texts(&plan.newly_committed), ["> first"]);
    assert_eq!(line_texts(&tail), ["> follow up"]);
}

#[test]
fn later_assistant_deltas_stay_above_later_pending_user_turns() {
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

    let rendered = render_session_lines(&session);
    assert_eq!(
        line_texts(&rendered.to_vec()),
        ["> first", "", "⏺ stable", "  partial", "", "> follow up"]
    );

    let Turn::Assistant(assistant) = &mut session.turns_mut_for_test()[1] else {
        panic!("expected assistant turn");
    };
    let Item::Response(response) = std::sync::Arc::make_mut(&mut assistant.items_mut_for_test()[0])
    else {
        panic!("expected response item");
    };
    response.push_text_for_test(" more");

    let rendered = render_session_lines(&session);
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
