use super::block::*;
use super::commit::*;
use super::item::*;
use super::render::*;
use crate::agent::shell::{ShellOutputChunk, ShellResult};
use crate::agent::types::{
    AssistantTurn, Item, ReasoningItem, ReasoningItemStatus, ResponseItem, Session, SummaryTurn,
    ToolItem, ToolItemOrigin, ToolItemStatus, Turn, TurnId, TurnStatus, UserTurn, UserTurnStatus,
};
use crate::ui::theme::default_theme;
use chrono::{DateTime, Utc};
use ratatui::text::Line;
use std::collections::HashMap;
use uuid::Uuid;

#[test]
fn failed_skill_receipt_keeps_error_and_sanitizes_untrusted_arguments() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();
    let id = session
        .append_provider_tool_call(
            "p",
            "c",
            "skill",
            serde_json::json!({"name":"review", "arguments":"bad\u{1b}[31margs"}).to_string(),
        )
        .unwrap();
    session
        .settle_provider_tool(
            id,
            crate::tool::ToolResult::from_execution(
                Err(crate::tool::ToolError::failure(
                    "unknown_skill",
                    "skill missing",
                )),
                false,
            ),
        )
        .unwrap();
    session.finalize_assistant_turn().unwrap();
    let text = line_texts(&render_session_lines(&session).to_vec()).join("\n");
    assert!(text.contains("Skill review"));
    assert!(text.contains("badargs"));
    assert!(text.contains("unknown_skill"));
    assert!(text.contains("failed"));
    assert!(!text.contains('\u{1b}'));
}

#[test]
fn skill_receipts_show_name_arguments_and_source_without_body_for_both_origins() {
    let mut session = Session::default();
    session.start_assistant_turn().unwrap();
    let id = session
        .append_provider_tool_call(
            "provider",
            "call",
            "skill",
            r#"{"name":"review","arguments":"focus"}"#,
        )
        .unwrap();
    session
        .prepare_provider_tool(
            id,
            crate::tool::GateRequest::new(
                serde_json::json!({"name":"review", "arguments":"focus"}),
            ),
        )
        .unwrap();
    session.start_provider_tool_item(id).unwrap();
    session.settle_provider_tool(id, crate::tool::ToolResult::from_execution(Ok(crate::tool::ToolOutput {
        text: "SECRET FULL INSTRUCTIONS".into(),
        data: Some(Box::new(serde_json::json!({"name":"review", "arguments":"focus\u{1b}[31m", "base_directory":"/deleted/review"}))),
        ui: None, source_sha256: Some("hash".into()),
    }), true)).unwrap();
    session.finalize_assistant_turn().unwrap();
    let Turn::Assistant(assistant) = &*session.turns()[0] else {
        unreachable!()
    };
    let Item::Tool(tool) = &*assistant.items()[0] else {
        unreachable!()
    };
    let mut user = user_turn(Uuid::new_v4(), "/review focus");
    let Turn::User(turn) = &mut user else {
        unreachable!()
    };
    let mut user_tool = tool.clone();
    user_tool.id = Uuid::new_v4();
    user_tool.origin = ToolItemOrigin::user_context("user-call");
    turn.tool_items_mut_for_test()
        .push_back(std::sync::Arc::new(user_tool));
    session.turns_mut_for_test().push(user);
    let replay = Session::from_json_for_test(&serde_json::to_string(&session).unwrap()).unwrap();
    let rendered = render_session_lines(&replay);
    let text = line_texts(&rendered.to_vec()).join("\n");
    assert!(!text.contains("SECRET FULL"));
    assert!(!text.contains('\u{1b}'));
    assert_eq!(text.matches("source: /deleted/review").count(), 2);
    assert!(text.contains("focus"));
    let blocks = project_session_blocks(&replay);
    assert_eq!(
        blocks
            .blocks
            .iter()
            .filter(|b| matches!(b, RenderBlock::ItemCard(_)))
            .count(),
        2
    );
}

fn timestamp() -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).unwrap()
}

#[test]
fn todo_history_shows_acknowledgements_and_errors_without_checklist_bodies() {
    use crate::tool::{ToolError, ToolOutput, ToolResult};
    for result in [
        ToolResult::from_execution(
            Ok(ToolOutput {
                text: "Checklist updated: 1 items.".into(),
                data: Some(Box::new(
                    serde_json::json!({"todos": [{"content": "private task description", "status": "todo"}]}),
                )),
                ..Default::default()
            }),
            true,
        ),
        ToolResult::from_execution(
            Err(ToolError::failure(
                "invalid_arguments",
                "only one active item",
            )),
            true,
        ),
    ] {
        let mut session = Session::default();
        session.start_assistant_turn().unwrap();
        let id = session
            .append_provider_tool_call(
                "p",
                "c",
                "todo",
                r#"{"todos":[{"content":"private task description","status":"todo"}]}"#,
            )
            .unwrap();
        session
            .prepare_provider_tool(
                id,
                crate::tool::GateRequest::new(serde_json::json!({"todos": []})),
            )
            .unwrap();
        session.start_provider_tool_item(id).unwrap();
        let expected = if result.status() == crate::tool::ToolStatus::Completed {
            "Checklist updated"
        } else {
            "invalid_arguments"
        };
        session.settle_provider_tool(id, result).unwrap();
        session.finalize_assistant_turn().unwrap();
        let rendered = render_session_lines(&session)
            .to_vec()
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(rendered.contains(expected), "{rendered}");
        assert!(!rendered.contains("private task description"), "{rendered}");
        assert!(!rendered.contains("\"todos\""), "{rendered}");
    }
}

fn user_turn(id: TurnId, text: &str) -> Turn {
    user_turn_with_items(id, &[text], UserTurnStatus::Done)
}

fn user_turn_with_items(id: TurnId, items: &[&str], status: UserTurnStatus) -> Turn {
    Turn::User(UserTurn::for_test(id, timestamp(), items, status))
}

fn assistant_turn(status: TurnStatus, chunks: &[&str]) -> Turn {
    assistant_turn_with_items(
        status,
        chunks
            .iter()
            .map(|text| Item::Response(ResponseItem::for_test(text)))
            .collect(),
    )
}

fn assistant_turn_with_items(status: TurnStatus, items: Vec<Item>) -> Turn {
    Turn::Assistant(AssistantTurn::for_test(status, timestamp(), items))
}

fn thinking_item(text: &str, status: ReasoningItemStatus) -> Item {
    Item::Reasoning(ReasoningItem::new(text, status))
}

fn summary_turn(text: &str) -> Turn {
    Turn::Summary(SummaryTurn::for_test(timestamp(), text))
}

fn line_texts(lines: &[Line<'static>]) -> Vec<String> {
    lines.iter().map(ToString::to_string).collect()
}

fn trimmed_line_texts(lines: &[Line<'static>]) -> Vec<String> {
    lines
        .iter()
        .map(|line| line.to_string().trim_end().to_string())
        .collect()
}

fn first_span_style(line: &Line<'static>) -> ratatui::style::Style {
    line.spans
        .first()
        .map(|span| span.style)
        .unwrap_or_default()
}

fn line_background(line: &Line<'static>) -> Option<ratatui::style::Color> {
    line.style.bg
}

#[test]
fn delegated_assignment_and_imported_failure_show_their_origin() {
    use crate::agent::types::{
        AssignmentProvenance, DelegatedAssignment, DelegationMetadata, RunOutcome,
    };
    let mut root = Session::new();
    let child = Session::delegated(
        Default::default(),
        DelegationMetadata::new(
            root.id(),
            "spawn".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "Find facts".into(),
            },
            "Research".into(),
        )
        .settled(RunOutcome::Failed {
            error: "provider unavailable".into(),
            incomplete_response: "partial findings".into(),
        }),
    );
    let child_text = render_session_lines(&child)
        .to_vec()
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(child_text.contains("Assignment from agent"));
    assert!(child_text.contains("provider unavailable"));
    assert!(root.import_child_result(&child));
    let root_text = render_session_lines(&root)
        .to_vec()
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(root_text.contains("⏺  general "));
    assert!(root_text.contains("failed"));
    assert!(root_text.contains("provider unavailable"));
    assert!(root_text.contains("partial findings"));
}

#[test]
fn unaccepted_user_turn_blocks_stable_prefix_until_done() {
    for status in [
        crate::agent::types::UserTurnStatus::Pending,
        crate::agent::types::UserTurnStatus::Materializing,
        crate::agent::types::UserTurnStatus::Ready,
        crate::agent::types::UserTurnStatus::Submitting,
    ] {
        let mut session = Session::default();
        session
            .create_pending_user_turn(crate::agent::types::UserMessage::new("rejectable"))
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
        );
        assert_eq!(rendered.stable_line_count, 0);
        assert!(rendered.len() > 0);
        session.turns_mut_for_test().remove(0);
        let after = render_session_lines_with_style_and_tick(
            &session,
            &crate::ui::theme::default_theme(),
            80,
            0,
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
        ["> first", "> ", "> second", "> ", "> third"]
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
            "> ",
            "> with detail",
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
                    Some(crate::agent::types::fixture_tool_result(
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
                    Some(crate::agent::types::fixture_tool_result(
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
            Some(crate::agent::types::fixture_tool_result(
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
                Some(crate::agent::types::fixture_tool_result(
                    ToolItemStatus::Completed,
                    "+passed\n-rw-r--r--".to_string(),
                )),
            )),
            Item::Tool(ToolItem::fixture(
                "apply_patch",
                String::new(),
                ToolItemStatus::Completed,
                Some(crate::agent::types::fixture_tool_result(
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
            text: "ship it".to_string(),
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
            kind: ItemKind::Thinking,
            title: "+ Thought: inspect the scrollback model".to_string(),
            summary: None,
            badge: None,
            body: Vec::new(),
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
            kind: ItemKind::Thinking,
            title: "⠋ Thought: inspect the live turn".to_string(),
            summary: None,
            badge: None,
            body: Vec::new(),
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
            kind: ItemKind::Thinking,
            title: "⠋ thinking...".to_string(),
            summary: None,
            badge: None,
            body: Vec::new(),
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
            Some(crate::agent::types::fixture_tool_result(
                ToolItemStatus::Completed,
                "ok\n+passed".to_string(),
            )),
        ))],
    ));

    let projected = project_session_blocks(&session);

    assert_eq!(
        projected.blocks,
        vec![RenderBlock::ItemCard(ItemCard {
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
                kind: ItemKind::Thinking,
                ..
            }),
            RenderBlock::ItemCard(ItemCard {
                kind: ItemKind::Read,
                ..
            }),
            RenderBlock::AnswerBlock(_),
        ]
    ));
}

#[test]
fn user_block_lines_are_padded_and_styled_to_stream_width() {
    let blocks = RenderedBlocks {
        blocks: vec![RenderBlock::UserBlock(UserBlock {
            text: "ship".to_string(),
        })],
    };
    let theme = default_theme();

    let lines = render_blocks_to_lines(&blocks, &theme, 10);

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
        })],
    };

    let lines = render_blocks_to_lines(&blocks, &default_theme(), 12);

    assert_eq!(line_texts(&lines), ["> first     ", "> second    "]);
}

#[test]
fn wrapped_session_text_reserves_a_right_margin_before_wrapping() {
    let theme = default_theme();

    let user_lines = render_blocks_to_lines(
        &RenderedBlocks {
            blocks: vec![RenderBlock::UserBlock(UserBlock {
                text: "123456789".to_string(),
            })],
        },
        &theme,
        10,
    );
    assert_eq!(line_texts(&user_lines), ["> 1234567 ", "> 89      "]);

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
    );
    assert_eq!(line_texts(&answer_lines), ["⏺ 1234567 ", "  89      "]);
}

#[test]
fn wrapped_session_text_uses_terminal_display_width() {
    let lines = render_blocks_to_lines(
        &RenderedBlocks {
            blocks: vec![RenderBlock::UserBlock(UserBlock {
                text: "ab界cd".to_string(),
            })],
        },
        &default_theme(),
        8,
    );

    assert_eq!(line_texts(&lines), ["> ab界c ", "> d     "]);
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
fn live_shell_output_is_rendered_without_persisting_streams() {
    let mut session = Session::default();
    let tool_id = Uuid::new_v4();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Streaming,
        vec![Item::Tool(
            ToolItem::fixture(
                "shell",
                r#"{"command":"printf hello","timeout_ms":50}"#,
                ToolItemStatus::Running,
                None,
            )
            .with_id(tool_id),
        )],
    ));

    let rendered = render_session_lines_with_live_shell_output(
        &session,
        &default_theme(),
        80,
        0,
        &HashMap::from([(
            tool_id,
            vec![
                ShellOutputChunk::Stdout("stdout".to_string()),
                ShellOutputChunk::Stderr("stderr".to_string()),
            ],
        )]),
    );

    assert!(
        line_texts(&rendered.to_vec())
            .iter()
            .any(|line| line.contains("stdout"))
    );
    assert!(
        line_texts(&rendered.to_vec())
            .iter()
            .any(|line| line.contains("stderr"))
    );
}

#[test]
fn runtime_tool_progress_uses_generic_fallback() {
    let mut session = Session::default();
    let tool_id = Uuid::new_v4();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Streaming,
        vec![Item::Tool(
            ToolItem::fixture(
                "remote_lookup",
                r#"{"command":"printf hello","timeout_ms":50}"#,
                ToolItemStatus::Running,
                None,
            )
            .with_id(tool_id),
        )],
    ));

    let rendered = render_session_lines_with_live_shell_output(
        &session,
        &default_theme(),
        80,
        0,
        &HashMap::from([(
            tool_id,
            vec![
                ShellOutputChunk::Stdout("stdout".to_string()),
                ShellOutputChunk::Stderr("stderr".to_string()),
            ],
        )]),
    );

    assert!(
        line_texts(&rendered.to_vec())
            .iter()
            .any(|line| line.contains("stdout"))
    );
    assert!(
        line_texts(&rendered.to_vec())
            .iter()
            .any(|line| line.contains("stderr"))
    );
}

#[test]
fn restored_shell_result_renders_like_the_persisted_session() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Finalized,
        vec![Item::Tool(ToolItem::fixture(
            "shell",
            r#"{"command":"false","timeout_ms":50}"#,
            ToolItemStatus::Completed,
            Some(crate::tool::ToolResult::from_execution(
                crate::agent::tools::shell::shell_execution_result(ShellResult::completed(
                    "hidden",
                    "also hidden",
                    Some(1),
                    None,
                    false,
                    false,
                    false,
                )),
                true,
            )),
        ))],
    ));

    let persisted_lines = line_texts(&render_session_lines(&session).to_vec());
    let restored = Session::from_json_for_test(&serde_json::to_string(&session).unwrap()).unwrap();
    let restored_lines = line_texts(&render_session_lines(&restored).to_vec());

    assert_eq!(restored_lines, persisted_lines);
    assert!(
        restored_lines
            .iter()
            .any(|line| line.contains("exit code 1"))
    );
    assert!(!restored_lines.iter().any(|line| line.contains("hidden")));
}

#[test]
fn malformed_shell_result_has_safe_fallback() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Finalized,
        vec![Item::Tool(ToolItem::fixture(
            "shell",
            "not json",
            ToolItemStatus::Failed,
            Some(crate::agent::types::fixture_tool_result(
                ToolItemStatus::Failed,
                "\u{1b}[31mbad result".to_string(),
            )),
        ))],
    ));

    let rendered = render_session_lines(&session);
    assert!(
        line_texts(&rendered.to_vec())
            .iter()
            .any(|line| line.contains("bad result"))
    );
}

#[test]
fn streaming_completed_thinking_items_remain_stable() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Streaming,
        vec![thinking_item(
            "done thinking",
            ReasoningItemStatus::Completed,
        )],
    ));

    let rendered = render_session_lines(&session);

    assert_eq!(rendered.stable_line_count, 1);
}

#[test]
fn streaming_running_thinking_items_remain_unstable() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Streaming,
        vec![thinking_item(
            "inspect the live turn",
            ReasoningItemStatus::Running,
        )],
    ));

    let rendered = render_session_lines(&session);

    assert_eq!(rendered.stable_line_count, 0);
}

#[test]
fn empty_streaming_response_placeholder_blocks_later_stable_cards() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Streaming,
        vec![
            Item::Response(ResponseItem::for_test("")),
            Item::Tool(ToolItem::fixture(
                "bash",
                "ls",
                ToolItemStatus::Completed,
                Some(crate::agent::types::fixture_tool_result(
                    ToolItemStatus::Completed,
                    "done".to_string(),
                )),
            )),
        ],
    ));

    let rendered = render_session_lines(&session);

    assert_eq!(rendered.stable_line_count, 0);
}

#[test]
fn item_card_headers_contain_kind_summary_and_badge_text() {
    let blocks = RenderedBlocks {
        blocks: vec![RenderBlock::ItemCard(ItemCard {
            kind: ItemKind::Shell,
            title: "shell".to_string(),
            summary: Some("cargo test".to_string()),
            badge: Some(BadgeRender::new("completed", BadgeTone::Ok)),
            body: Vec::new(),
        })],
    };
    let theme = default_theme();

    let lines = render_blocks_to_lines(&blocks, &theme, 40);

    assert_eq!(trimmed_line_texts(&lines), ["⏺ shell(cargo test)"]);
    assert_eq!(lines[0].to_string().chars().count(), 40);
    assert_eq!(line_background(&lines[0]), None);
    assert_eq!(first_span_style(&lines[0]), theme.badge_ok);
}

#[test]
fn item_card_bodies_are_indented() {
    let blocks = RenderedBlocks {
        blocks: vec![RenderBlock::ItemCard(ItemCard {
            kind: ItemKind::Read,
            title: "read".to_string(),
            summary: Some("src/ui/theme.rs".to_string()),
            badge: None,
            body: vec![RenderedContentBlock::Paragraph(ParagraphBlock {
                text: "line one\nline two".to_string(),
            })],
        })],
    };

    let theme = default_theme();
    let lines = render_blocks_to_lines(&blocks, &theme, 40);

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
        })],
    };

    let lines = render_blocks_to_lines(&blocks, &default_theme(), 40);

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

    let lines = render_blocks_to_lines(&blocks, &theme, 20);

    assert_eq!(trimmed_line_texts(&lines), ["⏺ done", "  next"]);
    assert_eq!(lines[0].to_string().chars().count(), 20);
    assert_eq!(line_background(&lines[0]), None);
}

#[test]
fn pre_blocks_preserve_line_order() {
    let blocks = RenderedBlocks {
        blocks: vec![RenderBlock::ItemCard(ItemCard {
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
        })],
    };

    let lines = render_blocks_to_lines(&blocks, &default_theme(), 20);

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
        })],
    };

    let lines = render_blocks_to_lines(&blocks, &theme, 20);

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

    let lines = render_blocks_to_lines(&blocks, &default_theme(), 20);

    assert_eq!(trimmed_line_texts(&lines), ["⏺ safeunsafe"]);
}

#[test]
fn thinking_history_renders_plus_marker_and_title() {
    let blocks = RenderedBlocks {
        blocks: vec![RenderBlock::ItemCard(ItemCard {
            kind: ItemKind::Thinking,
            title: "+ Thought: inspect the scrollback model".to_string(),
            summary: None,
            badge: None,
            body: Vec::new(),
        })],
    };

    let lines = render_blocks_to_lines(&blocks, &default_theme(), 40);

    assert_eq!(
        trimmed_line_texts(&lines),
        ["+ Thought: inspect the scrollback model"]
    );
}

#[test]
fn tool_bodies_longer_than_five_lines_render_hidden_line_marker() {
    let blocks = RenderedBlocks {
        blocks: vec![RenderBlock::ItemCard(ItemCard {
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
        })],
    };

    let lines = render_blocks_to_lines(&blocks, &default_theme(), 40);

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
            kind: ItemKind::Thinking,
            title: "+ Thought: a very long thought summary that exceeds the line width".to_string(),
            summary: None,
            badge: None,
            body: Vec::new(),
        })],
    };

    let lines = render_blocks_to_lines(&blocks, &default_theme(), 40);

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
                text: "one\ntwo\nthree\nfour\nfive\nsix".to_string(),
            }),
            RenderBlock::AnswerBlock(AnswerBlock {
                blocks: vec![RenderedContentBlock::Paragraph(ParagraphBlock {
                    text: "alpha\nbeta\ngamma\ndelta\nepsilon\nzeta".to_string(),
                })],
            }),
        ],
    };

    let lines = render_blocks_to_lines(&blocks, &default_theme(), 20);
    let texts = trimmed_line_texts(&lines);

    assert!(texts.iter().any(|line| line.starts_with("> six")));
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
                Some(crate::agent::types::fixture_tool_result(
                    ToolItemStatus::Failed,
                    "FAIL tests/auth/session.test.ts\nExpected status 200\nReceived 401\nroute rejects early\noptional auth skipped\nstack trace line".to_string(),
                )),
            )),
            Item::Tool(ToolItem::fixture(
                "apply_patch",
                "session guard",
                ToolItemStatus::Completed,
                Some(crate::agent::types::fixture_tool_result(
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
fn question_history(result: Result<serde_json::Value, crate::tool::ToolError>) -> Session {
    let common = crate::tool::ToolResult::from_execution(
        result.map(|data| crate::tool::ToolOutput {
            data: Some(Box::new(data)),
            ..Default::default()
        }),
        true,
    );
    let input = serde_json::json!({"questions": [
        {"id":"a", "question":"Which language?", "options":[{"label":"Rust"}]},
        {"id":"b", "question":"Which café?", "options":[{"label":"Near"}]},
        {"id":"c", "question":"When?", "options":[{"label":"Now"}]}
    ]})
    .to_string();
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Finalized,
        vec![Item::Tool(
            ToolItem::fixture("question", input, ToolItemStatus::Pending, None).with_result(common),
        )],
    ));
    session
}

#[test]
fn question_history_replays_structured_answers_without_registration() {
    let session = question_history(Ok(serde_json::json!({"outcome":"answered", "answers": {
        "a":{"kind":"option", "option_index":0, "label":"Rust", "note":"Use existing code"},
        "b":{"kind":"none", "note":"café\u{1b}[31m outside"}, "c":{"kind":"skipped"}
    }})));
    let restored = Session::from_json_for_test(&serde_json::to_string(&session).unwrap()).unwrap();
    let text = line_texts(&render_session_lines(&restored).to_vec()).join("\n");
    for expected in [
        "Which language?",
        "Rust",
        "Use existing code",
        "None of the above",
        "café outside",
        "Skipped",
    ] {
        assert!(text.contains(expected), "missing {expected}: {text}");
    }
    assert!(!text.contains("option_index"));
    assert!(!text.contains('\u{1b}'));
}

#[test]
fn legacy_question_history_keeps_text_above_new_limits() {
    let mut session = question_history(Ok(serde_json::json!({"outcome":"declined"})));
    let Turn::Assistant(turn) = &mut session.turns_mut_for_test()[0] else {
        panic!()
    };
    let Item::Tool(tool) = std::sync::Arc::make_mut(&mut turn.items_mut_for_test()[0]) else {
        panic!()
    };
    let mut input: serde_json::Value = serde_json::from_str(&tool.input).unwrap();
    input["questions"][0]["question"] =
        serde_json::json!(format!("{} legacy tail", "x".repeat(2_001)));
    tool.input = input.to_string();
    let body = question_body(tool).unwrap();
    let RenderedContentBlock::Paragraph(block) = &body[0] else {
        panic!()
    };
    assert!(block.text.lines().next().unwrap().ends_with("legacy tail"));
}

#[test]
fn question_history_distinguishes_dismissal_interruption_and_failure() {
    for (result, expected) in [
        (
            Ok(serde_json::json!({"outcome":"declined"})),
            "Questionnaire dismissed",
        ),
        (Err(crate::tool::ToolError::cancelled()), "interrupted"),
        (
            Err(crate::tool::ToolError::failure("closed", "UI unavailable")),
            "UI unavailable",
        ),
    ] {
        let session = question_history(result);
        let text = line_texts(&render_session_lines(&session).to_vec()).join("\n");
        assert!(text.contains(expected), "{text}");
        assert!(text.contains("Which language?"));
        assert!(!text.contains("Use existing code"));
    }
}

#[test]
fn question_history_preserves_generic_fallback_for_unknown_results() {
    let session = question_history(Ok(serde_json::json!({"future":"unknown result"})));
    let text = line_texts(&render_session_lines(&session).to_vec()).join("\n");
    assert!(text.contains("unknown result"));
}

fn long_session_with_streaming_tail() -> Session {
    let mut session = Session::default();
    for index in 0..4 {
        session
            .turns_mut_for_test()
            .push(user_turn(Uuid::new_v4(), &format!("question {index}")));
        session.turns_mut_for_test().push(assistant_turn(
            TurnStatus::Finalized,
            &[&format!("answer {index}\nwith a second line")],
        ));
    }
    session
        .turns_mut_for_test()
        .push(user_turn(Uuid::new_v4(), "last question"));
    session.start_assistant_turn().unwrap();
    session.append_response_text("first line\nsecond");
    session
}

#[test]
fn a_finished_turn_is_not_reprojected_when_only_the_in_flight_turn_changes() {
    let theme = default_theme();
    let mut cache = TurnRenderCache::default();
    let mut session = long_session_with_streaming_tail();
    let turns = session.turns().len();

    render_session_cached(&session, &theme, 40, 0, &HashMap::new(), true, &mut cache);
    assert_eq!(cache.projected, turns);

    session.append_response_text(" line grows");
    cache.projected = 0;
    render_session_cached(&session, &theme, 40, 0, &HashMap::new(), true, &mut cache);
    assert_eq!(cache.projected, 1, "only the in-flight turn is projected");

    // Nothing changed: every turn is replayed.
    cache.projected = 0;
    render_session_cached(&session, &theme, 40, 0, &HashMap::new(), true, &mut cache);
    assert_eq!(cache.projected, 0);

    // A new width invalidates every turn.
    render_session_cached(&session, &theme, 30, 0, &HashMap::new(), true, &mut cache);
    assert_eq!(cache.projected, turns);
}

#[test]
fn an_unchanged_turn_shares_its_segment_across_renders() {
    let theme = default_theme();
    let mut cache = TurnRenderCache::default();
    let mut session = long_session_with_streaming_tail();

    let first = render_session_cached(&session, &theme, 40, 0, &HashMap::new(), true, &mut cache);
    session.append_response_text(" line grows");
    let second = render_session_cached(&session, &theme, 40, 0, &HashMap::new(), true, &mut cache);

    let last = first.segments.len() - 1;
    for index in 0..last {
        assert!(
            std::sync::Arc::ptr_eq(&first.segments[index], &second.segments[index]),
            "segment {index} was copied"
        );
    }
    assert!(!std::sync::Arc::ptr_eq(
        &first.segments[last],
        &second.segments[last]
    ));
}

#[test]
fn cached_output_is_identical_to_uncached_output() {
    let theme = default_theme();
    let mut cache = TurnRenderCache::default();
    let mut session = long_session_with_streaming_tail();
    for delta in ["", " more text\nand", " a third line\n\nend"] {
        session.append_response_text(delta);
        for width in [40, 25, 40] {
            let cached = render_session_cached(
                &session,
                &theme,
                width,
                0,
                &HashMap::new(),
                true,
                &mut cache,
            );
            let plain = render_session_lines_with_style_and_tick(&session, &theme, width, 0);
            assert_eq!(line_texts_of(&cached), line_texts_of(&plain));
            assert_eq!(cached.stable_line_count, plain.stable_line_count);
            assert_eq!(cached.boundary, plain.boundary);
        }
    }
    session.finalize_assistant_turn().unwrap();
    let cached = render_session_cached(&session, &theme, 40, 0, &HashMap::new(), true, &mut cache);
    let plain = render_session_lines_with_style_and_tick(&session, &theme, 40, 0);
    assert_eq!(line_texts_of(&cached), line_texts_of(&plain));
    assert_eq!(cached.stable_line_count, plain.stable_line_count);
    assert_eq!(cached.boundary, plain.boundary);
}

fn line_texts_of(rendered: &RenderedSession) -> Vec<String> {
    rendered
        .to_vec()
        .iter()
        .map(|line| line.to_string())
        .collect()
}

#[test]
fn answered_question_card_wraps_at_word_boundaries() {
    let question = "Should the Shell Tool stream output while the isolation boundary stays intact?";
    let input = serde_json::json!({"questions": [
        {"id":"a", "question":question, "options":[{"label":"Yes"}]}
    ]})
    .to_string();
    let common = crate::tool::ToolResult::from_execution(
        Ok(crate::tool::ToolOutput {
            data: Some(Box::new(
                serde_json::json!({"outcome":"answered", "answers": {
                    "a":{"kind":"option", "option_index":0, "label":"Yes", "note":"keep isolation whole"}
                }}),
            )),
            ..Default::default()
        }),
        true,
    );
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Finalized,
        vec![Item::Tool(
            ToolItem::fixture("question", input, ToolItemStatus::Pending, None).with_result(common),
        )],
    ));

    let rendered = render_session_lines_with_style(&session, &default_theme(), 30);
    let lines = line_texts(&rendered.to_vec());
    let joined = lines.join(" ");
    assert!(joined.contains("isolation boundary"), "{lines:?}");
    assert!(joined.contains("Answer: Yes"), "{lines:?}");
    assert!(
        lines.iter().any(|line| line.contains("isolation")),
        "{lines:?}"
    );
    // Every word survives whole: no row ends or starts with a fragment.
    for word in question.split_whitespace() {
        assert!(
            lines
                .iter()
                .any(|line| line.split_whitespace().any(|w| w == word)),
            "word {word} was split: {lines:?}"
        );
    }
}

#[test]
fn pre_blocks_still_wrap_per_character() {
    let mut session = Session::default();
    let tool_id = Uuid::new_v4();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Streaming,
        vec![Item::Tool(
            ToolItem::fixture(
                "shell",
                r#"{"command":"printf hello","timeout_ms":50}"#,
                ToolItemStatus::Running,
                None,
            )
            .with_id(tool_id),
        )],
    ));
    let rendered = render_session_lines_with_live_shell_output(
        &session,
        &default_theme(),
        20,
        0,
        &HashMap::from([(
            tool_id,
            vec![ShellOutputChunk::Stdout(
                "alpha beta gamma delta epsilon".into(),
            )],
        )]),
    );
    let lines = line_texts(&rendered.to_vec());
    // Per-character wrapping splits "beta" across rows.
    assert!(lines.iter().any(|l| l.contains("alpha b")), "{lines:?}");
    assert!(
        lines.iter().any(|l| l.trim_start().starts_with("eta")),
        "{lines:?}"
    );
}

#[test]
fn an_unanswered_question_card_leaves_the_question_to_the_prompt_panel() {
    let input = serde_json::json!({"questions": [
        {"id":"a", "question":"Which plan should I grill?", "options":[{"label":"Yes"}]}
    ]})
    .to_string();
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::AwaitingToolResponse,
        vec![Item::Tool(ToolItem::fixture(
            "question",
            input,
            ToolItemStatus::Pending,
            None,
        ))],
    ));

    let rendered = render_session_lines_with_style(&session, &default_theme(), 60);
    let lines = line_texts(&rendered.to_vec());
    assert!(lines.iter().any(|l| l.contains("question")), "{lines:?}");
    assert!(!lines.iter().any(|l| l.contains("Which plan")), "{lines:?}");
}
