use super::*;

#[test]
fn consecutive_response_items_merge_into_one_answer_block() {
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn(TurnStatus::Finalized, &["hello", " world"]));

    let rendered = render_session_lines(&session);

    assert_eq!(line_texts(&rendered.to_vec()), ["⏺ hello world"]);
    assert_eq!(rendered.stable_line_count, 1);
}

#[test]
fn tool_name_mapping_covers_known_and_unknown_prefixes() {
    assert_eq!(ItemKind::from_tool_name("bash"), ItemKind::Shell);
    assert_eq!(ItemKind::from_tool_name("search-files"), ItemKind::Search);
    assert_eq!(ItemKind::from_tool_name("read_text_file"), ItemKind::Read);
    assert_eq!(ItemKind::from_tool_name("write_file"), ItemKind::Write);
    assert_eq!(ItemKind::from_tool_name("apply_patch"), ItemKind::Edit);
    assert_eq!(ItemKind::from_tool_name("webfetch"), ItemKind::Web);
    assert_eq!(
        ItemKind::from_tool_name("context7_query-docs"),
        ItemKind::Docs
    );
    assert_eq!(ItemKind::from_tool_name("git_status"), ItemKind::Git);
    assert_eq!(
        ItemKind::from_tool_name("permission_request"),
        ItemKind::Permission
    );
    assert_eq!(ItemKind::from_tool_name("error"), ItemKind::Error);
    assert_eq!(ItemKind::from_tool_name("mystery-tool"), ItemKind::Unknown);
}

#[test]
fn write_and_edit_tool_cards_are_visibly_distinct() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Finalized,
        vec![
            Item::Tool(
                ToolItem::fixture(
                    "write",
                    "{\"path\":\"new.txt\"}",
                    ToolItemStatus::Completed,
                    Some(miso_core::types::fixture_tool_result(
                        ToolItemStatus::Completed,
                        "created new.txt".to_string(),
                    )),
                )
                .with_origin(ToolItemOrigin::provider(
                    "fc_write".to_string(),
                    "call_write".to_string(),
                )),
            ),
            Item::Tool(
                ToolItem::fixture(
                    "edit",
                    "{\"path\":\"old.txt\"}",
                    ToolItemStatus::Completed,
                    Some(miso_core::types::fixture_tool_result(
                        ToolItemStatus::Completed,
                        "updated old.txt".to_string(),
                    )),
                )
                .with_origin(ToolItemOrigin::provider(
                    "fc_edit".to_string(),
                    "call_edit".to_string(),
                )),
            ),
        ],
    ));

    let blocks = project_session_blocks(&session);

    let [RenderBlock::ItemCard(write), RenderBlock::ItemCard(edit)] = blocks.blocks.as_slice()
    else {
        panic!("expected write and edit cards");
    };
    assert_eq!(write.title, "write");
    assert_eq!(edit.title, "edit");
    assert_ne!(write.kind, edit.kind);
}

#[test]
fn status_to_badge_mapping_covers_all_tool_statuses() {
    assert_eq!(
        BadgeRender::from_status(ToolItemStatus::Pending),
        BadgeRender::new("pending", BadgeTone::Warn)
    );
    assert_eq!(
        BadgeRender::from_status(ToolItemStatus::Running),
        BadgeRender::new("running", BadgeTone::Info)
    );
    assert_eq!(
        BadgeRender::from_status(ToolItemStatus::Completed),
        BadgeRender::new("completed", BadgeTone::Ok)
    );
    assert_eq!(
        BadgeRender::from_status(ToolItemStatus::Failed),
        BadgeRender::new("failed", BadgeTone::Bad)
    );
    assert_eq!(
        BadgeRender::from_status(ToolItemStatus::Cancelled),
        BadgeRender::new("cancelled", BadgeTone::Warn)
    );
}

#[test]
fn tool_pre_blocks_are_sanitized_before_rendering() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Finalized,
        vec![Item::Tool(ToolItem::fixture(
            "bash",
            String::new(),
            ToolItemStatus::Completed,
            Some(miso_core::types::fixture_tool_result(
                ToolItemStatus::Completed,
                "safe\u{1b}[31munsafe".to_string(),
            )),
        ))],
    ));

    let blocks = project_session_blocks(&session);

    let [RenderBlock::ItemCard(card)] = blocks.blocks.as_slice() else {
        panic!("expected one tool card");
    };
    let [RenderedContentBlock::Pre(pre)] = card.body.as_slice() else {
        panic!("expected one pre block");
    };
    assert_eq!(pre.lines[0].text, "safeunsafe");
    assert_eq!(pre.lines[0].kind, RenderedPreLineKind::Context);
}

#[test]
fn only_edit_tool_pre_blocks_classify_diff_lines() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Finalized,
        vec![
            Item::Tool(ToolItem::fixture(
                "bash",
                String::new(),
                ToolItemStatus::Completed,
                Some(miso_core::types::fixture_tool_result(
                    ToolItemStatus::Completed,
                    "+passed\n-rw-r--r--".to_string(),
                )),
            )),
            Item::Tool(ToolItem::fixture(
                "apply_patch",
                String::new(),
                ToolItemStatus::Completed,
                Some(miso_core::types::fixture_tool_result(
                    ToolItemStatus::Completed,
                    "-old\n+new".to_string(),
                )),
            )),
        ],
    ));

    let blocks = project_session_blocks(&session);

    let [RenderBlock::ItemCard(shell), RenderBlock::ItemCard(edit)] = blocks.blocks.as_slice()
    else {
        panic!("expected shell and edit cards");
    };
    let [RenderedContentBlock::Pre(shell_pre)] = shell.body.as_slice() else {
        panic!("expected shell pre block");
    };
    let [RenderedContentBlock::Pre(edit_pre)] = edit.body.as_slice() else {
        panic!("expected edit pre block");
    };

    assert_eq!(shell.kind, ItemKind::Shell);
    assert_eq!(shell_pre.lines[0].kind, RenderedPreLineKind::Context);
    assert_eq!(shell_pre.lines[1].kind, RenderedPreLineKind::Context);
    assert_eq!(edit.kind, ItemKind::Edit);
    assert_eq!(edit_pre.lines[0].kind, RenderedPreLineKind::Delete);
    assert_eq!(edit_pre.lines[1].kind, RenderedPreLineKind::Add);
}

#[test]
fn user_turns_produce_user_blocks() {
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(user_turn(Uuid::new_v4(), "ship it"));

    let projected = project_session_blocks(&session);

    assert_eq!(
        projected.blocks,
        vec![RenderBlock::UserBlock(UserBlock {
            texts: vec!["ship it".to_string()],
            state: UserBlockState::Sent,
        })]
    );
}

#[test]
fn assistant_response_items_produce_answer_blocks_in_item_order() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Finalized,
        vec![
            Item::Response(ResponseItem::for_test("first")),
            Item::Response(ResponseItem::for_test("second")),
        ],
    ));

    let projected = project_session_blocks(&session);

    assert_eq!(
        projected.blocks,
        vec![RenderBlock::AnswerBlock(AnswerBlock {
            blocks: vec![RenderedContentBlock::Paragraph(ParagraphBlock {
                text: "firstsecond".to_string(),
            })],
        })]
    );
}

#[test]
fn thinking_items_produce_thinking_item_cards() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Finalized,
        vec![thinking_item(
            "inspect the scrollback model",
            ReasoningItemStatus::Completed,
        )],
    ));

    let projected = project_session_blocks(&session);

    assert_eq!(
        projected.blocks,
        vec![RenderBlock::ItemCard(ItemCard {
            marker: CardMarker::Item,
            tail: None,
            kind: ItemKind::Thinking,
            title: "+ Thought: inspect the scrollback model".to_string(),
            summary: None,
            badge: None,
            body: Vec::new(),
            body_in_normal: false,
            repeat: Repeat::Single,
        })]
    );
}

#[test]
fn running_thinking_items_use_spinner_prefix() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Streaming,
        vec![thinking_item(
            "inspect the live turn",
            ReasoningItemStatus::Running,
        )],
    ));

    let projected = project_session_blocks(&session);

    assert_eq!(
        projected.blocks,
        vec![RenderBlock::ItemCard(ItemCard {
            marker: CardMarker::Item,
            tail: None,
            kind: ItemKind::Thinking,
            title: "⏺ Thought: inspect the live turn".to_string(),
            summary: None,
            badge: None,
            body: Vec::new(),
            body_in_normal: false,
            repeat: Repeat::Single,
        })]
    );
}

#[test]
fn running_empty_thinking_items_use_status_placeholder() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Streaming,
        vec![thinking_item("", ReasoningItemStatus::Running)],
    ));

    let projected = project_session_blocks(&session);

    assert_eq!(
        projected.blocks,
        vec![RenderBlock::ItemCard(ItemCard {
            marker: CardMarker::Item,
            tail: None,
            kind: ItemKind::Thinking,
            title: "⏺ thinking...".to_string(),
            summary: None,
            badge: None,
            body: Vec::new(),
            body_in_normal: false,
            repeat: Repeat::Single,
        })]
    );
}

#[test]
fn completed_empty_thinking_items_are_hidden() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Finalized,
        vec![thinking_item("", ReasoningItemStatus::Completed)],
    ));

    let projected = project_session_blocks(&session);

    assert!(projected.blocks.is_empty());
}

#[test]
fn tool_items_produce_item_cards_with_input_and_output_content() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Finalized,
        vec![Item::Tool(ToolItem::fixture(
            "bash",
            "cargo test",
            ToolItemStatus::Completed,
            Some(miso_core::types::fixture_tool_result(
                ToolItemStatus::Completed,
                "ok\n+passed".to_string(),
            )),
        ))],
    ));

    let projected = project_session_blocks(&session);

    assert_eq!(
        projected.blocks,
        vec![RenderBlock::ItemCard(ItemCard {
            marker: CardMarker::Item,
            tail: None,
            kind: ItemKind::Shell,
            title: "shell".to_string(),
            summary: Some("cargo test".to_string()),
            badge: Some(BadgeRender::new("completed", BadgeTone::Ok)),
            body: vec![
                RenderedContentBlock::Pre(PreBlock {
                    lines: vec![RenderedPreLine {
                        text: "cargo test".to_string(),
                        kind: RenderedPreLineKind::Context,
                    }],
                }),
                RenderedContentBlock::Pre(PreBlock {
                    lines: vec![
                        RenderedPreLine {
                            text: "ok".to_string(),
                            kind: RenderedPreLineKind::Context,
                        },
                        RenderedPreLine {
                            text: "+passed".to_string(),
                            kind: RenderedPreLineKind::Context,
                        },
                    ],
                }),
            ],
            body_in_normal: false,
            repeat: Repeat::Single,
        })]
    );
}

#[test]
fn summary_turns_are_ignored() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(summary_turn("summary"));

    let projected = project_session_blocks(&session);

    assert!(projected.blocks.is_empty());
}

#[test]
fn multiple_assistant_items_retain_original_order() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Finalized,
        vec![
            thinking_item("first", ReasoningItemStatus::Completed),
            Item::Tool(ToolItem::fixture(
                "read_text_file",
                "src/ui/theme.rs",
                ToolItemStatus::Running,
                None,
            )),
            Item::Response(ResponseItem::for_test("done")),
        ],
    ));

    let projected = project_session_blocks(&session);

    assert!(matches!(
        projected.blocks.as_slice(),
        [
            RenderBlock::ItemCard(ItemCard {
                marker: CardMarker::Item,
                tail: None,
                kind: ItemKind::Thinking,
                ..
            }),
            RenderBlock::ItemCard(ItemCard {
                marker: CardMarker::Item,
                tail: None,
                kind: ItemKind::Read,
                ..
            }),
            RenderBlock::AnswerBlock(_),
        ]
    ));
}

#[test]
fn reviewing_shell_call_renders_reviewing_badge_and_manual_keeps_awaiting_approval() {
    use miso_core::types::{apply_certain_decider, apply_decider, apply_start_assistant_turn};

    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let id = apply_decider(&mut session, |s| {
        s.append_provider_tool_call("fc", "call", "shell", r#"{"command":"pwd"}"#)
    })
    .unwrap();
    apply_decider(&mut session, |s| {
        s.prepare_provider_tool(
            id,
            miso_core::tool::GateRequest {
                arguments: serde_json::json!({"command": "pwd"}),
                approval: Some(miso_core::tool::ApprovalRequest {
                    subject: miso_core::tool::ApprovalSubject::Other,
                    title: "Run shell command".into(),
                    details: serde_json::json!({"command": "pwd"}),
                }),
                exclusive_resource: None,
            },
        )
    })
    .unwrap();
    assert!(apply_certain_decider(&mut session, |s| s.await_tool_response()));

    let manual_blocks = project_session_blocks(&session);
    let [RenderBlock::ItemCard(manual_card)] = manual_blocks.blocks.as_slice() else {
        panic!("expected one shell card");
    };
    assert_eq!(
        manual_card.badge,
        Some(BadgeRender::new("awaiting approval", BadgeTone::Warn))
    );

    apply_decider(&mut session, |s| s.begin_review(id)).unwrap();

    let reviewing_blocks = project_session_blocks(&session);
    let [RenderBlock::ItemCard(reviewing_card)] = reviewing_blocks.blocks.as_slice() else {
        panic!("expected one shell card");
    };
    assert_eq!(
        reviewing_card.badge,
        Some(BadgeRender::new("reviewing…", BadgeTone::Info))
    );
}
