use super::*;

#[test]
fn user_block_lines_are_padded_and_styled_to_stream_width() {
    let blocks = RenderedBlocks {
        blocks: vec![RenderBlock::UserBlock(UserBlock {
            text: "ship".to_string(),
            queued: false,
        })],
    };
    let theme = default_theme();

    let lines = render_blocks_to_lines(&blocks, &theme, 10, Verbosity::Verbose);

    assert_eq!(line_texts(&lines), ["> ship    "]);
    assert_eq!(lines[0].to_string().chars().count(), 10);
    assert_eq!(lines[0].style, theme.user_block);
    assert_eq!(line_background(&lines[0]), None);
    assert_eq!(first_span_style(&lines[0]), theme.user_block_text);
}

#[test]
fn multi_line_user_turns_retain_consistent_indentation() {
    let blocks = RenderedBlocks {
        blocks: vec![RenderBlock::UserBlock(UserBlock {
            text: "first\nsecond".to_string(),
            queued: false,
        })],
    };

    let lines = render_blocks_to_lines(&blocks, &default_theme(), 12, Verbosity::Verbose);

    assert_eq!(line_texts(&lines), ["> first     ", "  second    "]);
}

#[test]
fn wrapped_session_text_reserves_a_right_margin_before_wrapping() {
    let theme = default_theme();

    let user_lines = render_blocks_to_lines(
        &RenderedBlocks {
            blocks: vec![RenderBlock::UserBlock(UserBlock {
                text: "123456789".to_string(),
                queued: false,
            })],
        },
        &theme,
        10,
        Verbosity::Verbose,
    );
    assert_eq!(line_texts(&user_lines), ["> 1234567 ", "  89      "]);

    let answer_lines = render_blocks_to_lines(
        &RenderedBlocks {
            blocks: vec![RenderBlock::AnswerBlock(AnswerBlock {
                blocks: vec![RenderedContentBlock::Paragraph(ParagraphBlock {
                    text: "123456789".to_string(),
                })],
            })],
        },
        &theme,
        10,
        Verbosity::Verbose,
    );
    assert_eq!(line_texts(&answer_lines), ["⏺ 1234567 ", "  89      "]);
}

#[test]
fn wrapped_session_text_uses_terminal_display_width() {
    let lines = render_blocks_to_lines(
        &RenderedBlocks {
            blocks: vec![RenderBlock::UserBlock(UserBlock {
                text: "ab界cd".to_string(),
                queued: false,
            })],
        },
        &default_theme(),
        8,
        Verbosity::Verbose,
    );

    assert_eq!(line_texts(&lines), ["> ab界c ", "  d     "]);
}

#[test]
fn streaming_response_stable_count_matches_wrapped_answer_indent() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn(
        TurnStatus::Streaming,
        &["123456789\npartial"],
    ));

    let rendered = render_session_lines_with_style(&session, &default_theme(), 10);

    assert_eq!(rendered.stable_line_count, 2);
    assert_eq!(
        line_texts(&rendered.to_vec()),
        ["⏺ 1234567 ", "  89      ", "  partial "]
    );
}

#[test]
fn streaming_response_stable_count_counts_the_two_cell_answer_gutter() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn(
        TurnStatus::Streaming,
        &["12345678\npartial"],
    ));

    let rendered = render_session_lines_with_style(&session, &default_theme(), 10);

    assert_eq!(rendered.stable_line_count, 2);
}

#[test]
fn streaming_running_tool_items_remain_unstable() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Streaming,
        vec![Item::Tool(ToolItem::fixture(
            "bash",
            "ls",
            ToolItemStatus::Running,
            None,
        ))],
    ));

    let rendered = render_session_lines(&session);

    assert_eq!(rendered.stable_line_count, 0);
}

#[test]
fn queued_user_turns_are_dimmed_and_other_turns_keep_the_user_text_style() {
    let theme = default_theme();
    let cases = [
        (UserTurnStatus::Pending, true),
        (UserTurnStatus::Ready, true),
        (UserTurnStatus::Submitting, true),
        (UserTurnStatus::Materializing, false),
        (UserTurnStatus::Done, false),
    ];

    for (status, queued) in cases {
        let mut session = Session::default();
        session
            .turns_mut_for_test()
            .push(user_turn_with_items(Uuid::new_v4(), &["ship"], status));
        let rendered = render_session_lines_with_style(&session, &theme, 20);
        let line = &rendered.to_vec()[0];
        let expected = if queued {
            theme.muted
        } else {
            theme.user_block_text
        };
        assert_eq!(line.style, theme.user_block, "{status:?}");
        assert_eq!(first_span_style(line), expected, "{status:?}");
    }
}
