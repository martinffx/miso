use super::*;

#[test]
fn user_block_lines_are_padded_and_styled_to_stream_width() {
    let blocks = RenderedBlocks {
        blocks: vec![RenderBlock::UserBlock(UserBlock {
            texts: vec!["ship".to_string()],
            state: UserBlockState::Sent,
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
            texts: vec!["first\nsecond".to_string()],
            state: UserBlockState::Sent,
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
                texts: vec!["123456789".to_string()],
                state: UserBlockState::Sent,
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
                texts: vec!["ab界cd".to_string()],
                state: UserBlockState::Sent,
            })],
        },
        &default_theme(),
        8,
        Verbosity::Verbose,
    );

    assert_eq!(line_texts(&lines), ["> ab界c ", "  d     "]);
}

#[test]
fn a_streaming_answer_wraps_under_its_gutter() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn(
        TurnStatus::Streaming,
        &["123456789\npartial"],
    ));

    let rendered = render_session_lines_with_style(&(&session).into(), &default_theme(), 10);

    assert_eq!(
        line_texts(&rendered.to_vec()),
        ["⏺ 1234567 ", "  89      ", "  partial "]
    );
}

#[test]
fn a_running_tool_card_draws_in_a_streaming_turn() {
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

    let lines = line_texts(&render_session_lines(&(&session).into()).to_vec());

    assert!(
        lines.iter().any(|line| line.contains("shell(ls)")),
        "{lines:?}"
    );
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
        let rendered = render_session_lines_with_style(&(&session).into(), &theme, 20);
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
