use super::*;

#[test]
fn a_streaming_thinking_card_draws_its_title() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Streaming,
        vec![thinking_item(
            "done thinking",
            ReasoningItemStatus::Completed,
        )],
    ));

    let lines = line_texts(&render_session_lines(&session).to_vec());

    assert!(
        lines.iter().any(|line| line.contains("done thinking")),
        "{lines:?}"
    );
}

#[test]
fn a_running_thought_draws_its_title() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Streaming,
        vec![thinking_item(
            "inspect the live turn",
            ReasoningItemStatus::Running,
        )],
    ));

    let lines = line_texts(&render_session_lines(&session).to_vec());

    assert!(
        lines
            .iter()
            .any(|line| line.contains("inspect the live turn")),
        "{lines:?}"
    );
}

#[test]
fn an_empty_response_placeholder_still_draws_the_cards_after_it() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Streaming,
        vec![
            Item::Response(ResponseItem::for_test("")),
            Item::Tool(ToolItem::fixture(
                "bash",
                "ls",
                ToolItemStatus::Completed,
                Some(miso_core::types::fixture_tool_result(
                    ToolItemStatus::Completed,
                    "done".to_string(),
                )),
            )),
        ],
    ));

    let lines = line_texts(&render_session_lines(&session).to_vec());

    assert!(
        lines.iter().any(|line| line.contains("shell(ls)")),
        "{lines:?}"
    );
}

#[test]
fn item_card_headers_contain_kind_summary_and_badge_text() {
    let blocks = RenderedBlocks {
        blocks: vec![RenderBlock::ItemCard(ItemCard {
            marker: CardMarker::Item,
            tail: None,
            kind: ItemKind::Shell,
            title: "shell".to_string(),
            summary: Some("cargo test".to_string()),
            badge: Some(BadgeRender::new("completed", BadgeTone::Ok)),
            body: Vec::new(),
            body_in_normal: false,
            repeat: Repeat::Single,
        })],
    };
    let theme = default_theme();

    let lines = render_blocks_to_lines(&blocks, &theme, 40, Verbosity::Verbose);

    assert_eq!(trimmed_line_texts(&lines), ["⏺ shell(cargo test)"]);
    assert_eq!(lines[0].to_string().chars().count(), 40);
    assert_eq!(line_background(&lines[0]), None);
    assert_eq!(first_span_style(&lines[0]), theme.badge_ok);
}

#[test]
fn item_card_bodies_are_indented() {
    let blocks = RenderedBlocks {
        blocks: vec![RenderBlock::ItemCard(ItemCard {
            marker: CardMarker::Item,
            tail: None,
            kind: ItemKind::Read,
            title: "read".to_string(),
            summary: Some("src/ui/theme.rs".to_string()),
            badge: None,
            body: vec![RenderedContentBlock::Paragraph(ParagraphBlock {
                text: "line one\nline two".to_string(),
            })],
            body_in_normal: false,
            repeat: Repeat::Single,
        })],
    };

    let theme = default_theme();
    let lines = render_blocks_to_lines(&blocks, &theme, 40, Verbosity::Verbose);

    assert_eq!(
        trimmed_line_texts(&lines),
        ["⏺ read(src/ui/theme.rs)", "  - line one", "    line two"]
    );
    assert_eq!(lines[0].to_string().chars().count(), 40);
    assert_eq!(lines[1].to_string().chars().count(), 40);
    assert_eq!(line_background(&lines[1]), None);
}

#[test]
fn multiline_tool_input_uses_first_line_header_preview() {
    let blocks = RenderedBlocks {
        blocks: vec![RenderBlock::ItemCard(ItemCard {
            marker: CardMarker::Item,
            tail: None,
            kind: ItemKind::Shell,
            title: "shell".to_string(),
            summary: Some("cargo test\n--all-features".to_string()),
            badge: Some(BadgeRender::new("completed", BadgeTone::Ok)),
            body: vec![RenderedContentBlock::Pre(PreBlock {
                lines: vec![RenderedPreLine {
                    text: "cargo test".to_string(),
                    kind: RenderedPreLineKind::Context,
                }],
            })],
            body_in_normal: false,
            repeat: Repeat::Single,
        })],
    };

    let lines = render_blocks_to_lines(&blocks, &default_theme(), 40, Verbosity::Verbose);

    assert_eq!(trimmed_line_texts(&lines)[0], "⏺ shell(cargo test)");
    assert!(!line_texts(&lines)[0].contains('\n'));
}

#[test]
fn answer_blocks_render_as_plain_prose() {
    let blocks = RenderedBlocks {
        blocks: vec![RenderBlock::AnswerBlock(AnswerBlock {
            blocks: vec![RenderedContentBlock::Paragraph(ParagraphBlock {
                text: "done\nnext".to_string(),
            })],
        })],
    };
    let theme = default_theme();

    let lines = render_blocks_to_lines(&blocks, &theme, 20, Verbosity::Verbose);

    assert_eq!(trimmed_line_texts(&lines), ["⏺ done", "  next"]);
    assert_eq!(lines[0].to_string().chars().count(), 20);
    assert_eq!(line_background(&lines[0]), None);
}

#[test]
fn pre_blocks_preserve_line_order() {
    let blocks = RenderedBlocks {
        blocks: vec![RenderBlock::ItemCard(ItemCard {
            marker: CardMarker::Item,
            tail: None,
            kind: ItemKind::Read,
            title: "read".to_string(),
            summary: None,
            badge: None,
            body: vec![RenderedContentBlock::Pre(PreBlock {
                lines: vec![
                    RenderedPreLine {
                        text: "first".to_string(),
                        kind: RenderedPreLineKind::Context,
                    },
                    RenderedPreLine {
                        text: "second".to_string(),
                        kind: RenderedPreLineKind::Context,
                    },
                ],
            })],
            body_in_normal: false,
            repeat: Repeat::Single,
        })],
    };

    let lines = render_blocks_to_lines(&blocks, &default_theme(), 20, Verbosity::Verbose);

    assert_eq!(
        trimmed_line_texts(&lines),
        ["⏺ read", "  - first", "    second"]
    );
}

#[test]
fn diff_add_and_delete_lines_receive_expected_styles() {
    let theme = default_theme();
    let blocks = RenderedBlocks {
        blocks: vec![RenderBlock::ItemCard(ItemCard {
            marker: CardMarker::Item,
            tail: None,
            kind: ItemKind::Edit,
            title: "edit".to_string(),
            summary: None,
            badge: Some(BadgeRender::new("completed", BadgeTone::Edit)),
            body: vec![RenderedContentBlock::Pre(PreBlock {
                lines: vec![
                    RenderedPreLine {
                        text: "+added".to_string(),
                        kind: RenderedPreLineKind::Add,
                    },
                    RenderedPreLine {
                        text: "-removed".to_string(),
                        kind: RenderedPreLineKind::Delete,
                    },
                    RenderedPreLine {
                        text: " context".to_string(),
                        kind: RenderedPreLineKind::Context,
                    },
                ],
            })],
            body_in_normal: false,
            repeat: Repeat::Single,
        })],
    };

    let lines = render_blocks_to_lines(&blocks, &theme, 20, Verbosity::Verbose);

    assert_eq!(first_span_style(&lines[1]), theme.diff_add);
    assert_eq!(first_span_style(&lines[2]), theme.diff_delete);
}

#[test]
fn rendered_output_strips_or_neutralizes_terminal_control_characters() {
    let blocks = RenderedBlocks {
        blocks: vec![RenderBlock::AnswerBlock(AnswerBlock {
            blocks: vec![RenderedContentBlock::Paragraph(ParagraphBlock {
                text: "safe\u{1b}[31munsafe".to_string(),
            })],
        })],
    };

    let lines = render_blocks_to_lines(&blocks, &default_theme(), 20, Verbosity::Verbose);

    assert_eq!(trimmed_line_texts(&lines), ["⏺ safeunsafe"]);
}

#[test]
fn thinking_history_renders_plus_marker_and_title() {
    let blocks = RenderedBlocks {
        blocks: vec![RenderBlock::ItemCard(ItemCard {
            marker: CardMarker::Item,
            tail: None,
            kind: ItemKind::Thinking,
            title: "+ Thought: inspect the scrollback model".to_string(),
            summary: None,
            badge: None,
            body: Vec::new(),
            body_in_normal: false,
            repeat: Repeat::Single,
        })],
    };

    let lines = render_blocks_to_lines(&blocks, &default_theme(), 40, Verbosity::Verbose);

    assert_eq!(
        trimmed_line_texts(&lines),
        ["+ Thought: inspect the scrollback model"]
    );
}

#[test]
fn tool_bodies_longer_than_five_lines_render_hidden_line_marker() {
    let blocks = RenderedBlocks {
        blocks: vec![RenderBlock::ItemCard(ItemCard {
            marker: CardMarker::Item,
            tail: None,
            kind: ItemKind::Shell,
            title: "shell".to_string(),
            summary: Some("cargo test".to_string()),
            badge: Some(BadgeRender::new("completed", BadgeTone::Ok)),
            body: vec![RenderedContentBlock::Pre(PreBlock {
                lines: vec![
                    RenderedPreLine {
                        text: "one".to_string(),
                        kind: RenderedPreLineKind::Context,
                    },
                    RenderedPreLine {
                        text: "two".to_string(),
                        kind: RenderedPreLineKind::Context,
                    },
                    RenderedPreLine {
                        text: "three".to_string(),
                        kind: RenderedPreLineKind::Context,
                    },
                    RenderedPreLine {
                        text: "four".to_string(),
                        kind: RenderedPreLineKind::Context,
                    },
                    RenderedPreLine {
                        text: "five".to_string(),
                        kind: RenderedPreLineKind::Context,
                    },
                    RenderedPreLine {
                        text: "six".to_string(),
                        kind: RenderedPreLineKind::Context,
                    },
                ],
            })],
            body_in_normal: false,
            repeat: Repeat::Single,
        })],
    };

    let lines = render_blocks_to_lines(&blocks, &default_theme(), 40, Verbosity::Verbose);

    assert_eq!(
        trimmed_line_texts(&lines),
        [
            "⏺ shell(cargo test)",
            "  - one",
            "    two",
            "    three",
            "    four",
            "    five",
            "    ... 1 lines hidden",
        ]
    );
}

#[test]
fn thinking_history_wraps_long_title() {
    let blocks = RenderedBlocks {
        blocks: vec![RenderBlock::ItemCard(ItemCard {
            marker: CardMarker::Item,
            tail: None,
            kind: ItemKind::Thinking,
            title: "+ Thought: a very long thought summary that exceeds the line width".to_string(),
            summary: None,
            badge: None,
            body: Vec::new(),
            body_in_normal: false,
            repeat: Repeat::Single,
        })],
    };

    let lines = render_blocks_to_lines(&blocks, &default_theme(), 40, Verbosity::Verbose);

    assert_eq!(
        trimmed_line_texts(&lines),
        [
            "+ Thought: a very long thought summary",
            "that exceeds the line width",
        ]
    );
}

#[test]
fn user_blocks_and_answer_blocks_do_not_truncate() {
    let blocks = RenderedBlocks {
        blocks: vec![
            RenderBlock::UserBlock(UserBlock {
                texts: vec!["one\ntwo\nthree\nfour\nfive\nsix".to_string()],
                state: UserBlockState::Sent,
            }),
            RenderBlock::AnswerBlock(AnswerBlock {
                blocks: vec![RenderedContentBlock::Paragraph(ParagraphBlock {
                    text: "alpha\nbeta\ngamma\ndelta\nepsilon\nzeta".to_string(),
                })],
            }),
        ],
    };

    let lines = render_blocks_to_lines(&blocks, &default_theme(), 20, Verbosity::Verbose);
    let texts = trimmed_line_texts(&lines);

    assert!(texts.iter().any(|line| line.starts_with("  six")));
    assert!(texts.iter().any(|line| line.starts_with("  zeta")));
    assert!(!texts.iter().any(|line| line.contains("lines hidden")));
}

#[test]
fn representative_session_renders_user_cards_and_answer_in_order() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(user_turn(
        Uuid::new_v4(),
        "Fix the failing auth tests and explain what changed.",
    ));
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Finalized,
        vec![
            Item::Reasoning(ReasoningItem::new(
                "inspect session guards\ncheck middleware\ntrace optional auth\nreview route wiring\ncompare test expectations\nconfirm failure mode\nplan fix",
                ReasoningItemStatus::Completed,
            )),
            Item::Tool(ToolItem::fixture(
                "bash",
                "pnpm test auth",
                ToolItemStatus::Failed,
                Some(miso_core::types::fixture_tool_result(
                    ToolItemStatus::Failed,
                    "FAIL tests/auth/session.test.ts\nExpected status 200\nReceived 401\nroute rejects early\noptional auth skipped\nstack trace line".to_string(),
                )),
            )),
            Item::Tool(ToolItem::fixture(
                "apply_patch",
                "session guard",
                ToolItemStatus::Completed,
                Some(miso_core::types::fixture_tool_result(
                    ToolItemStatus::Completed,
                    "- reject before optional auth\n+ allow optional auth routes\n context line".to_string(),
                )),
            )),
            Item::Response(ResponseItem::for_test("Fixed. Optional-session routes no longer reject requests before checking auth.")),
        ],
    ));

    let theme = default_theme();
    let rendered = render_session_lines_with_style(&session, &theme, 60);
    let texts = trimmed_line_texts(&rendered.to_vec());

    assert!(texts[0].starts_with("> Fix the failing auth tests and explain what changed."));
    assert_eq!(texts[1], "");
    assert_eq!(texts[2], "+ Thought: inspect session guards");
    assert_eq!(texts[3], "check middleware");
    assert_eq!(texts[4], "trace optional auth");
    assert_eq!(texts[5], "review route wiring");
    assert_eq!(texts[6], "compare test expectations");
    assert_eq!(texts[7], "confirm failure mode");
    assert_eq!(texts[8], "plan fix");
    assert_eq!(texts[9], "");
    assert_eq!(texts[10], "⏺ shell(pnpm test auth)");
    assert_eq!(texts[11], "  - pnpm test auth");
    assert_eq!(texts[16], "    ... 2 lines hidden");
    assert_eq!(texts[17], "");
    assert_eq!(texts[18], "⏺ edit(session guard)");
    assert_eq!(texts[19], "  - session guard");
    assert_eq!(texts[20], "    - reject before optional auth");
    assert_eq!(texts[21], "    + allow optional auth routes");
    assert_eq!(texts[23], "");
    assert!(texts[24].starts_with("⏺ Fixed. Optional-session routes no longer reject requests"));
    assert!(texts[25].ends_with("checking auth."));
    assert_eq!(line_background(&rendered.to_vec()[20]), None);
    assert_eq!(first_span_style(&rendered.to_vec()[20]), theme.diff_delete);
    assert_eq!(first_span_style(&rendered.to_vec()[21]), theme.diff_add);
}

#[test]
fn external_activity_is_identified_even_when_it_names_a_native_tool() {
    use miso_core::types::{ActivityUpdate, ExternalStatus};
    let mut session = Session::default();
    miso_core::types::apply_start_assistant_turn(&mut session).unwrap();
    let delta = session
        .external_activity_delta(ActivityUpdate {
            call_id: "wire".into(),
            title: Some("subagent".into()),
            status: Some(ExternalStatus::InProgress),
            output: None,
        })
        .unwrap();
    let session = session.stream(&delta).unwrap();
    let lines = line_texts(&render_session_lines(&session).to_vec()).join("\n");
    assert!(lines.contains("ACP · subagent"), "{lines}");
    assert!(lines.contains("running"), "{lines}");
}
