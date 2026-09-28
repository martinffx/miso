use super::*;
use crate::agent::types::{
    AssistantTurn, Item, ReasoningItem, ReasoningItemStatus, ResponseItem, SummaryTurn, ToolItem,
    ToolItemStatus, TurnId, UserItem, UserTurnStatus,
};
use crate::ui::theme::default_theme;
use chrono::{DateTime, Utc};
use uuid::Uuid;

#[test]
fn failed_skill_receipt_keeps_error_and_sanitizes_untrusted_arguments() {
    let mut session = Session::default();
    session.start_assistant_turn();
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
    let text = line_texts(&render_session_lines(&session).lines).join("\n");
    assert!(text.contains("Skill review"));
    assert!(text.contains("badargs"));
    assert!(text.contains("unknown_skill"));
    assert!(text.contains("failed"));
    assert!(!text.contains('\u{1b}'));
}

#[test]
fn skill_receipts_show_name_arguments_and_source_without_body_for_both_origins() {
    let mut session = Session::default();
    session.start_assistant_turn();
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
    let Turn::Assistant(assistant) = &session.turns[0] else {
        unreachable!()
    };
    let Item::Tool(tool) = &assistant.items[0] else {
        unreachable!()
    };
    let mut user = user_turn(Uuid::new_v4(), "/review focus");
    let Turn::User(turn) = &mut user else {
        unreachable!()
    };
    let mut user_tool = tool.clone();
    user_tool.id = Uuid::new_v4();
    user_tool.provider_item_id = None;
    user_tool.call_id = Some("user-call".into());
    turn.tool_items.push(user_tool);
    session.turns.push(user);
    let replay: Session = serde_json::from_str(&serde_json::to_string(&session).unwrap()).unwrap();
    let rendered = render_session_lines(&replay);
    let text = line_texts(&rendered.lines).join("\n");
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
        session.start_assistant_turn();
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
            .lines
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
    Turn::User(UserTurn {
        id,
        started_at: timestamp(),
        ended_at: timestamp(),
        items: vec![UserItem {
            skill_request: None,
            text: text.to_string(),
        }],
        tool_items: Vec::new(),
        status: UserTurnStatus::Done,
    })
}

fn user_turn_with_items(id: TurnId, items: &[&str], status: UserTurnStatus) -> Turn {
    Turn::User(UserTurn {
        id,
        started_at: timestamp(),
        ended_at: timestamp(),
        items: items
            .iter()
            .map(|text| UserItem {
                skill_request: None,
                text: (*text).to_string(),
            })
            .collect(),
        tool_items: Vec::new(),
        status,
    })
}

fn assistant_turn(status: TurnStatus, chunks: &[&str]) -> Turn {
    assistant_turn_with_items(
        status,
        chunks
            .iter()
            .map(|text| {
                Item::Response(ResponseItem {
                    id: Uuid::new_v4(),
                    text: (*text).to_string(),
                })
            })
            .collect(),
    )
}

fn assistant_turn_with_items(status: TurnStatus, items: Vec<Item>) -> Turn {
    Turn::Assistant(AssistantTurn {
        id: Uuid::new_v4(),
        started_at: timestamp(),
        ended_at: (status != TurnStatus::Streaming).then_some(timestamp()),
        items,
        status,
    })
}

fn thinking_item(text: &str, status: ReasoningItemStatus) -> Item {
    Item::Reasoning(ReasoningItem::new(text, status))
}

fn summary_turn(text: &str) -> Turn {
    Turn::Summary(SummaryTurn {
        id: Uuid::new_v4(),
        started_at: timestamp(),
        ended_at: timestamp(),
        summary: text.to_string(),
    })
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
    let mut child = Session::new();
    child.set_delegation(Box::new(DelegationMetadata {
        color: None,
        delegating_session_id: root.id(),
        spawn_tool_call_id: "spawn".into(),
        definition: "general".into(),
        label: "Research".into(),
        assignment: DelegatedAssignment {
            provenance: AssignmentProvenance::DelegatingAssistant,
            text: "Find facts".into(),
        },
        outcome: Some(RunOutcome::Failed {
            error: "provider unavailable".into(),
            incomplete_response: "partial findings".into(),
        }),
    }));
    let child_text = render_session_lines(&child)
        .lines
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(child_text.contains("Assignment from agent"));
    assert!(child_text.contains("provider unavailable"));
    assert!(root.import_child_result(&child));
    let root_text = render_session_lines(&root)
        .lines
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
        session.create_pending_user_turn(crate::agent::types::UserMessage::new("rejectable"));
        let Turn::User(user) = &mut session.turns[0] else {
            panic!("user");
        };
        user.status = status;
        session
            .turns
            .push(assistant_turn(TurnStatus::Finalized, &["later"]));
        let rendered = render_session_lines_with_style_and_tick(
            &session,
            &crate::ui::theme::default_theme(),
            80,
            0,
        );
        assert_eq!(rendered.stable_line_count, 0);
        assert!(!rendered.lines.is_empty());
        session.turns.remove(0);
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
    session.turns.push(user_turn(Uuid::new_v4(), "hello"));
    session
        .turns
        .push(assistant_turn(TurnStatus::Finalized, &["hi\nthere"]));

    let rendered = render_session_lines(&session);

    assert_eq!(
        line_texts(&rendered.lines),
        ["> hello", "", "⏺ hi", "  there"]
    );
    assert_eq!(rendered.stable_line_count, 4);
}

#[test]
fn finalized_exchanges_are_separated_by_blank_lines() {
    let mut session = Session::default();
    session.turns.push(user_turn(Uuid::new_v4(), "hello"));
    session.turns.push(assistant_turn(
        TurnStatus::Finalized,
        &["Hello! How can I help?"],
    ));
    session.turns.push(user_turn(Uuid::new_v4(), "hi!"));
    session.turns.push(assistant_turn(
        TurnStatus::Finalized,
        &["Hi! What would you like to work on?"],
    ));

    let rendered = render_session_lines(&session);

    assert_eq!(
        line_texts(&rendered.lines),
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
    session.turns.push(user_turn_with_items(
        Uuid::new_v4(),
        &["first", "second", "third"],
        UserTurnStatus::Done,
    ));

    let rendered = render_session_lines(&session);

    assert_eq!(
        line_texts(&rendered.lines),
        ["> first", "> ", "> second", "> ", "> third"]
    );
    assert_eq!(rendered.stable_line_count, 5);
}

#[test]
fn streaming_assistant_trailing_partial_line_is_not_stable() {
    let mut session = Session::default();
    session.turns.push(assistant_turn(
        TurnStatus::Streaming,
        &["complete one\ncomplete two\npartial"],
    ));

    let rendered = render_session_lines(&session);

    assert_eq!(
        line_texts(&rendered.lines),
        ["⏺ complete one", "  complete two", "  partial"]
    );
    assert_eq!(rendered.stable_line_count, 2);
}

#[test]
fn streaming_response_separator_stays_with_unstable_partial() {
    let mut session = Session::default();
    session.turns.push(user_turn(Uuid::new_v4(), "hello"));
    session.turns.push(assistant_turn(
        TurnStatus::Streaming,
        &["Hello! How can I help?"],
    ));

    let rendered = render_session_lines(&session);

    assert_eq!(
        line_texts(&rendered.lines),
        ["> hello", "", "⏺ Hello! How can I help?"]
    );
    assert_eq!(rendered.stable_line_count, 1);

    let plan = plan_line_commit(&rendered, 0, 1);

    assert_eq!(line_texts(&plan.newly_committed), ["> hello"]);
    assert_eq!(line_texts(&plan.visible_tail), ["⏺ Hello! How can I help?"]);
}

#[test]
fn rendered_lines_are_sanitized() {
    let mut session = Session::default();
    session.turns.push(assistant_turn(
        TurnStatus::Finalized,
        &["safe\u{1b}[31munsafe"],
    ));

    let rendered = render_session_lines(&session);

    assert_eq!(line_texts(&rendered.lines), ["⏺ safeunsafe"]);
    assert_eq!(rendered.stable_line_count, 1);
}

#[test]
fn commit_plan_commits_all_stable_lines_immediately() {
    let mut session = Session::default();
    session.turns.push(assistant_turn(
        TurnStatus::Finalized,
        &["one\ntwo\nthree\nfour"],
    ));
    let rendered = render_session_lines(&session);

    let plan = plan_line_commit(&rendered, 0, 2);

    assert_eq!(
        line_texts(&plan.newly_committed),
        ["⏺ one", "  two", "  three", "  four"]
    );
    assert_eq!(plan.next_committed_line_count, 4);
    assert!(plan.visible_tail.is_empty());
}

#[test]
fn commit_plan_never_moves_cursor_backward() {
    let mut session = Session::default();
    session
        .turns
        .push(assistant_turn(TurnStatus::Finalized, &["one\ntwo"]));
    let rendered = render_session_lines(&session);

    let plan = plan_line_commit(&rendered, 2, 10);

    assert!(plan.newly_committed.is_empty());
    assert_eq!(plan.next_committed_line_count, 2);
}

#[test]
fn commit_plan_clips_the_viewport_but_retains_unstable_lines_for_later_commit() {
    let mut rendered = RenderedSession {
        lines: [
            "stable one",
            "stable two",
            "unstable one",
            "unstable two",
            "partial",
        ]
        .into_iter()
        .map(|line| Line::from(line.to_string()))
        .collect(),
        stable_line_count: 2,
    };

    let plan = plan_line_commit(&rendered, 0, 1);

    assert_eq!(
        line_texts(&plan.newly_committed),
        ["stable one", "stable two"]
    );
    assert_eq!(plan.next_committed_line_count, 2);
    assert_eq!(line_texts(&plan.visible_tail), ["partial"]);
    rendered.stable_line_count = rendered.lines.len();
    let accepted = plan_line_commit(&rendered, plan.next_committed_line_count, 1);
    assert_eq!(
        line_texts(&accepted.newly_committed),
        ["unstable one", "unstable two", "partial"]
    );
    assert!(accepted.visible_tail.is_empty());
}

#[test]
fn interrupted_assistant_turns_are_stable() {
    let mut session = Session::default();
    session
        .turns
        .push(assistant_turn(TurnStatus::Interrupted, &["cut off"]));

    let rendered = render_session_lines(&session);

    assert_eq!(line_texts(&rendered.lines), ["⏺ cut off"]);
    assert_eq!(rendered.stable_line_count, 1);
}

#[test]
fn interrupted_assistant_tool_output_renders_with_assistant_history() {
    let mut session = Session::default();
    session.turns.push(Turn::Assistant(AssistantTurn {
        id: Uuid::new_v4(),
        started_at: timestamp(),
        ended_at: Some(timestamp()),
        items: vec![
            Item::Response(ResponseItem {
                id: Uuid::new_v4(),
                text: "assistant asks:".to_string(),
            }),
            Item::Tool(ToolItem {
                format: crate::agent::types::ToolRecordFormat::V1,
                canonical_arguments: None,
                approval: None,
                source_sha256: None,
                id: Uuid::new_v4(),
                provider_item_id: None,
                call_id: None,
                name: "approval".to_string(),
                status: ToolItemStatus::Completed,
                input: "Need approval?".to_string(),
                output: (Some("approved".to_string())).map(|text| {
                    crate::agent::types::fixture_tool_result(ToolItemStatus::Completed, text)
                }),
            }),
        ],
        status: TurnStatus::Interrupted,
    }));

    let rendered = render_session_lines(&session);

    assert_eq!(
        line_texts(&rendered.lines),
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
    session.turns.push(user_turn(Uuid::new_v4(), "first"));
    session
        .turns
        .push(assistant_turn(TurnStatus::Streaming, &["stable\npartial"]));
    session.turns.push(user_turn(Uuid::new_v4(), "follow up"));

    let rendered = render_session_lines(&session);

    assert_eq!(
        line_texts(&rendered.lines),
        ["> first", "", "⏺ stable", "  partial", "", "> follow up"]
    );
    assert_eq!(rendered.stable_line_count, 3);
}

#[test]
fn multi_item_pending_user_turns_after_streaming_tail_remain_visible_but_uncommitted() {
    let mut session = Session::default();
    session.turns.push(user_turn(Uuid::new_v4(), "first"));
    session
        .turns
        .push(assistant_turn(TurnStatus::Streaming, &["stable\npartial"]));
    session.turns.push(user_turn_with_items(
        Uuid::new_v4(),
        &["follow up", "with detail"],
        UserTurnStatus::Pending,
    ));

    let rendered = render_session_lines(&session);

    assert_eq!(
        line_texts(&rendered.lines),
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
    session.turns.push(user_turn(Uuid::new_v4(), "first"));
    session
        .turns
        .push(assistant_turn(TurnStatus::Streaming, &[""]));
    session.turns.push(user_turn(Uuid::new_v4(), "follow up"));

    let rendered = render_session_lines(&session);

    assert_eq!(line_texts(&rendered.lines), ["> first", "", "> follow up"]);
    assert_eq!(rendered.stable_line_count, 1);

    let plan = plan_line_commit(&rendered, 0, 1);
    assert_eq!(line_texts(&plan.newly_committed), ["> first"]);
    assert_eq!(line_texts(&plan.visible_tail), ["> follow up"]);
}

#[test]
fn later_assistant_deltas_stay_above_later_pending_user_turns() {
    let mut session = Session::default();
    session.turns.push(user_turn(Uuid::new_v4(), "first"));
    session
        .turns
        .push(assistant_turn(TurnStatus::Streaming, &["stable\npartial"]));
    session.turns.push(user_turn(Uuid::new_v4(), "follow up"));

    let rendered = render_session_lines(&session);
    assert_eq!(
        line_texts(&rendered.lines),
        ["> first", "", "⏺ stable", "  partial", "", "> follow up"]
    );

    let Turn::Assistant(assistant) = &mut session.turns[1] else {
        panic!("expected assistant turn");
    };
    let Item::Response(response) = &mut assistant.items[0] else {
        panic!("expected response item");
    };
    response.text.push_str(" more");

    let rendered = render_session_lines(&session);
    assert_eq!(
        line_texts(&rendered.lines),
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
        .turns
        .push(assistant_turn(TurnStatus::Finalized, &["hello", " world"]));

    let rendered = render_session_lines(&session);

    assert_eq!(line_texts(&rendered.lines), ["⏺ hello world"]);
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
    session.turns.push(assistant_turn_with_items(
        TurnStatus::Finalized,
        vec![
            Item::Tool(ToolItem {
                format: crate::agent::types::ToolRecordFormat::V1,
                canonical_arguments: None,
                approval: None,
                source_sha256: None,
                id: Uuid::new_v4(),
                provider_item_id: Some("fc_write".to_string()),
                call_id: Some("call_write".to_string()),
                name: "write".to_string(),
                status: ToolItemStatus::Completed,
                input: "{\"path\":\"new.txt\"}".to_string(),
                output: (Some("created new.txt".to_string())).map(|text| {
                    crate::agent::types::fixture_tool_result(ToolItemStatus::Completed, text)
                }),
            }),
            Item::Tool(ToolItem {
                format: crate::agent::types::ToolRecordFormat::V1,
                canonical_arguments: None,
                approval: None,
                source_sha256: None,
                id: Uuid::new_v4(),
                provider_item_id: Some("fc_edit".to_string()),
                call_id: Some("call_edit".to_string()),
                name: "edit".to_string(),
                status: ToolItemStatus::Completed,
                input: "{\"path\":\"old.txt\"}".to_string(),
                output: (Some("updated old.txt".to_string())).map(|text| {
                    crate::agent::types::fixture_tool_result(ToolItemStatus::Completed, text)
                }),
            }),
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
    session.turns.push(assistant_turn_with_items(
        TurnStatus::Finalized,
        vec![Item::Tool(ToolItem {
            format: crate::agent::types::ToolRecordFormat::V1,
            canonical_arguments: None,
            approval: None,
            source_sha256: None,
            id: Uuid::new_v4(),
            provider_item_id: None,
            call_id: None,
            name: "bash".to_string(),
            status: ToolItemStatus::Completed,
            input: String::new(),
            output: (Some("safe\u{1b}[31munsafe".to_string())).map(|text| {
                crate::agent::types::fixture_tool_result(ToolItemStatus::Completed, text)
            }),
        })],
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
    session.turns.push(assistant_turn_with_items(
        TurnStatus::Finalized,
        vec![
            Item::Tool(ToolItem {
                format: crate::agent::types::ToolRecordFormat::V1,
                canonical_arguments: None,
                approval: None,
                source_sha256: None,
                id: Uuid::new_v4(),
                provider_item_id: None,
                call_id: None,
                name: "bash".to_string(),
                status: ToolItemStatus::Completed,
                input: String::new(),
                output: (Some("+passed\n-rw-r--r--".to_string())).map(|text| {
                    crate::agent::types::fixture_tool_result(ToolItemStatus::Completed, text)
                }),
            }),
            Item::Tool(ToolItem {
                format: crate::agent::types::ToolRecordFormat::V1,
                canonical_arguments: None,
                approval: None,
                source_sha256: None,
                id: Uuid::new_v4(),
                provider_item_id: None,
                call_id: None,
                name: "apply_patch".to_string(),
                status: ToolItemStatus::Completed,
                input: String::new(),
                output: (Some("-old\n+new".to_string())).map(|text| {
                    crate::agent::types::fixture_tool_result(ToolItemStatus::Completed, text)
                }),
            }),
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
    session.turns.push(user_turn(Uuid::new_v4(), "ship it"));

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
    session.turns.push(assistant_turn_with_items(
        TurnStatus::Finalized,
        vec![
            Item::Response(ResponseItem {
                id: Uuid::new_v4(),
                text: "first".to_string(),
            }),
            Item::Response(ResponseItem {
                id: Uuid::new_v4(),
                text: "second".to_string(),
            }),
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
    session.turns.push(assistant_turn_with_items(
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
    session.turns.push(assistant_turn_with_items(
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
    session.turns.push(assistant_turn_with_items(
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
    session.turns.push(assistant_turn_with_items(
        TurnStatus::Finalized,
        vec![thinking_item("", ReasoningItemStatus::Completed)],
    ));

    let projected = project_session_blocks(&session);

    assert!(projected.blocks.is_empty());
}

#[test]
fn tool_items_produce_item_cards_with_input_and_output_content() {
    let mut session = Session::default();
    session.turns.push(assistant_turn_with_items(
        TurnStatus::Finalized,
        vec![Item::Tool(ToolItem {
            format: crate::agent::types::ToolRecordFormat::V1,
            canonical_arguments: None,
            approval: None,
            source_sha256: None,
            id: Uuid::new_v4(),
            provider_item_id: None,
            call_id: None,
            name: "bash".to_string(),
            status: ToolItemStatus::Completed,
            input: "cargo test".to_string(),
            output: (Some("ok\n+passed".to_string())).map(|text| {
                crate::agent::types::fixture_tool_result(ToolItemStatus::Completed, text)
            }),
        })],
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
    session.turns.push(summary_turn("summary"));

    let projected = project_session_blocks(&session);

    assert!(projected.blocks.is_empty());
}

#[test]
fn multiple_assistant_items_retain_original_order() {
    let mut session = Session::default();
    session.turns.push(assistant_turn_with_items(
        TurnStatus::Finalized,
        vec![
            thinking_item("first", ReasoningItemStatus::Completed),
            Item::Tool(ToolItem {
                format: crate::agent::types::ToolRecordFormat::V1,
                canonical_arguments: None,
                approval: None,
                source_sha256: None,
                id: Uuid::new_v4(),
                provider_item_id: None,
                call_id: None,
                name: "read_text_file".to_string(),
                status: ToolItemStatus::Running,
                input: "src/ui/theme.rs".to_string(),
                output: None,
            }),
            Item::Response(ResponseItem {
                id: Uuid::new_v4(),
                text: "done".to_string(),
            }),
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
    session.turns.push(assistant_turn(
        TurnStatus::Streaming,
        &["123456789\npartial"],
    ));

    let rendered = render_session_lines_with_style(&session, &default_theme(), 10);

    assert_eq!(rendered.stable_line_count, 2);
    assert_eq!(
        line_texts(&rendered.lines),
        ["⏺ 1234567 ", "  89      ", "  partial "]
    );
}

#[test]
fn streaming_running_tool_items_remain_unstable() {
    let mut session = Session::default();
    session.turns.push(assistant_turn_with_items(
        TurnStatus::Streaming,
        vec![Item::Tool(ToolItem {
            format: crate::agent::types::ToolRecordFormat::V1,
            canonical_arguments: None,
            approval: None,
            source_sha256: None,
            id: Uuid::new_v4(),
            provider_item_id: None,
            call_id: None,
            name: "bash".to_string(),
            status: ToolItemStatus::Running,
            input: "ls".to_string(),
            output: None,
        })],
    ));

    let rendered = render_session_lines(&session);

    assert_eq!(rendered.stable_line_count, 0);
}

#[test]
fn live_shell_output_is_rendered_without_persisting_streams() {
    let mut session = Session::default();
    let tool_id = Uuid::new_v4();
    session.turns.push(assistant_turn_with_items(
        TurnStatus::Streaming,
        vec![Item::Tool(ToolItem {
            format: crate::agent::types::ToolRecordFormat::V1,
            canonical_arguments: None,
            approval: None,
            id: tool_id,
            source_sha256: None,
            provider_item_id: None,
            call_id: None,
            name: "shell".to_string(),
            status: ToolItemStatus::Running,
            input: r#"{"command":"printf hello","timeout_ms":50}"#.to_string(),
            output: None,
        })],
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
        line_texts(&rendered.lines)
            .iter()
            .any(|line| line.contains("stdout"))
    );
    assert!(
        line_texts(&rendered.lines)
            .iter()
            .any(|line| line.contains("stderr"))
    );
}

#[test]
fn runtime_tool_progress_uses_generic_fallback() {
    let mut session = Session::default();
    let tool_id = Uuid::new_v4();
    session.turns.push(assistant_turn_with_items(
        TurnStatus::Streaming,
        vec![Item::Tool(ToolItem {
            format: crate::agent::types::ToolRecordFormat::V1,
            canonical_arguments: None,
            approval: None,
            id: tool_id,
            source_sha256: None,
            provider_item_id: None,
            call_id: None,
            name: "remote_lookup".to_string(),
            status: ToolItemStatus::Running,
            input: r#"{"command":"printf hello","timeout_ms":50}"#.to_string(),
            output: None,
        })],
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
        line_texts(&rendered.lines)
            .iter()
            .any(|line| line.contains("stdout"))
    );
    assert!(
        line_texts(&rendered.lines)
            .iter()
            .any(|line| line.contains("stderr"))
    );
}

#[test]
fn restored_shell_result_renders_like_the_persisted_session() {
    let mut session = Session::default();
    session.turns.push(assistant_turn_with_items(
        TurnStatus::Finalized,
        vec![Item::Tool(ToolItem {
            format: crate::agent::types::ToolRecordFormat::V1,
            canonical_arguments: None,
            approval: None,
            id: Uuid::new_v4(),
            source_sha256: None,
            provider_item_id: None,
            call_id: None,
            name: "shell".to_string(),
            status: ToolItemStatus::Completed,
            input: r#"{"command":"false","timeout_ms":50}"#.to_string(),
            output: Some(crate::tool::ToolResult::from_execution(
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
        })],
    ));

    let persisted_lines = line_texts(&render_session_lines(&session).lines);
    let restored =
        serde_json::from_str::<Session>(&serde_json::to_string(&session).unwrap()).unwrap();
    let restored_lines = line_texts(&render_session_lines(&restored).lines);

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
    session.turns.push(assistant_turn_with_items(
        TurnStatus::Finalized,
        vec![Item::Tool(ToolItem {
            format: crate::agent::types::ToolRecordFormat::V1,
            canonical_arguments: None,
            approval: None,
            id: Uuid::new_v4(),
            source_sha256: None,
            provider_item_id: None,
            call_id: None,
            name: "shell".to_string(),
            status: ToolItemStatus::Failed,
            input: "not json".to_string(),
            output: (Some("\u{1b}[31mbad result".to_string()))
                .map(|text| crate::agent::types::fixture_tool_result(ToolItemStatus::Failed, text)),
        })],
    ));

    let rendered = render_session_lines(&session);
    assert!(
        line_texts(&rendered.lines)
            .iter()
            .any(|line| line.contains("bad result"))
    );
}

#[test]
fn streaming_completed_thinking_items_remain_stable() {
    let mut session = Session::default();
    session.turns.push(assistant_turn_with_items(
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
    session.turns.push(assistant_turn_with_items(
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
    session.turns.push(assistant_turn_with_items(
        TurnStatus::Streaming,
        vec![
            Item::Response(ResponseItem {
                id: Uuid::new_v4(),
                text: String::new(),
            }),
            Item::Tool(ToolItem {
                format: crate::agent::types::ToolRecordFormat::V1,
                canonical_arguments: None,
                approval: None,
                source_sha256: None,
                id: Uuid::new_v4(),
                provider_item_id: None,
                call_id: None,
                name: "bash".to_string(),
                status: ToolItemStatus::Completed,
                input: "ls".to_string(),
                output: None,
            }),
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
    session.turns.push(user_turn(
        Uuid::new_v4(),
        "Fix the failing auth tests and explain what changed.",
    ));
    session.turns.push(assistant_turn_with_items(
        TurnStatus::Finalized,
        vec![
            Item::Reasoning(ReasoningItem::new(
                "inspect session guards\ncheck middleware\ntrace optional auth\nreview route wiring\ncompare test expectations\nconfirm failure mode\nplan fix",
                ReasoningItemStatus::Completed,
            )),
            Item::Tool(ToolItem {
                                    format: crate::agent::types::ToolRecordFormat::V1,
                canonical_arguments: None,
                approval: None,
                source_sha256: None,                    id: Uuid::new_v4(),
                provider_item_id: None,
                call_id: None,
                name: "bash".to_string(),
                status: ToolItemStatus::Failed,
                input: "pnpm test auth".to_string(),
                output: (Some("FAIL tests/auth/session.test.ts\nExpected status 200\nReceived 401\nroute rejects early\noptional auth skipped\nstack trace line".to_string())).map(|text| crate::agent::types::fixture_tool_result(ToolItemStatus::Failed, text)),
            }),
            Item::Tool(ToolItem {
                                    format: crate::agent::types::ToolRecordFormat::V1,
                canonical_arguments: None,
                approval: None,
                source_sha256: None,                    id: Uuid::new_v4(),
                provider_item_id: None,
                call_id: None,
                name: "apply_patch".to_string(),
                status: ToolItemStatus::Completed,
                input: "session guard".to_string(),
                output: (Some("- reject before optional auth\n+ allow optional auth routes\n context line".to_string())).map(|text| crate::agent::types::fixture_tool_result(ToolItemStatus::Completed, text)),
            }),
            Item::Response(ResponseItem {
                id: Uuid::new_v4(),
                text: "Fixed. Optional-session routes no longer reject requests before checking auth.".to_string(),
            }),
        ],
    ));

    let theme = default_theme();
    let rendered = render_session_lines_with_style(&session, &theme, 60);
    let texts = trimmed_line_texts(&rendered.lines);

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
    assert_eq!(line_background(&rendered.lines[20]), None);
    assert_eq!(first_span_style(&rendered.lines[20]), theme.diff_delete);
    assert_eq!(first_span_style(&rendered.lines[21]), theme.diff_add);
}
fn question_history(result: Result<serde_json::Value, crate::tool::ToolError>) -> Session {
    let common = crate::tool::ToolResult::from_execution(
        result.map(|data| crate::tool::ToolOutput {
            data: Some(Box::new(data)),
            ..Default::default()
        }),
        true,
    );
    let status = match common.status() {
        crate::tool::ToolStatus::Completed => ToolItemStatus::Completed,
        crate::tool::ToolStatus::Interrupted => ToolItemStatus::Interrupted,
        _ => ToolItemStatus::Failed,
    };
    let input = serde_json::json!({"questions": [
        {"id":"a", "question":"Which language?", "options":[{"label":"Rust"}]},
        {"id":"b", "question":"Which café?", "options":[{"label":"Near"}]},
        {"id":"c", "question":"When?", "options":[{"label":"Now"}]}
    ]})
    .to_string();
    let mut session = Session::default();
    session.turns.push(assistant_turn_with_items(
        TurnStatus::Finalized,
        vec![Item::Tool(ToolItem {
            format: crate::agent::types::ToolRecordFormat::V1,
            canonical_arguments: None,
            approval: None,
            id: Uuid::new_v4(),
            source_sha256: None,
            provider_item_id: None,
            call_id: None,
            name: "question".into(),
            input,
            status,
            output: Some(common),
        })],
    ));
    session
}

#[test]
fn question_history_replays_structured_answers_without_registration() {
    let session = question_history(Ok(serde_json::json!({"outcome":"answered", "answers": {
        "a":{"kind":"option", "option_index":0, "label":"Rust", "note":"Use existing code"},
        "b":{"kind":"none", "note":"café\u{1b}[31m outside"}, "c":{"kind":"skipped"}
    }})));
    let restored: Session =
        serde_json::from_str(&serde_json::to_string(&session).unwrap()).unwrap();
    let text = line_texts(&render_session_lines(&restored).lines).join("\n");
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
    let Turn::Assistant(turn) = &mut session.turns[0] else {
        panic!()
    };
    let Item::Tool(tool) = &mut turn.items[0] else {
        panic!()
    };
    let mut input: serde_json::Value = serde_json::from_str(&tool.input).unwrap();
    input["questions"][0]["question"] =
        serde_json::json!(format!("{} legacy tail", "x".repeat(2_001)));
    tool.input = input.to_string();
    let body = question_body(tool).unwrap();
    let RenderedContentBlock::Pre(block) = &body[0] else {
        panic!()
    };
    assert!(block.lines[0].text.ends_with("legacy tail"));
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
        let text = line_texts(&render_session_lines(&session).lines).join("\n");
        assert!(text.contains(expected), "{text}");
        assert!(text.contains("Which language?"));
        assert!(!text.contains("Use existing code"));
    }
}

#[test]
fn question_history_preserves_generic_fallback_for_unknown_results() {
    let session = question_history(Ok(serde_json::json!({"future":"unknown result"})));
    let text = line_texts(&render_session_lines(&session).lines).join("\n");
    assert!(text.contains("unknown result"));
}
