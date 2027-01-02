use super::*;
use miso_core::types::apply_certain_decider;
use miso_core::types::apply_decider;
use miso_core::types::apply_start_assistant_turn;

#[test]
fn failed_skill_receipt_keeps_error_and_sanitizes_untrusted_arguments() {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let id = apply_decider(&mut session, |s| {
        s.append_provider_tool_call(
            "p",
            "c",
            "skill",
            serde_json::json!({"name":"review", "arguments":"bad\u{1b}[31margs"}).to_string(),
        )
    })
    .unwrap();
    apply_decider(&mut session, |s| {
        s.settle_provider_tool(
            id,
            miso_core::tool::ToolResult::from_execution(
                Err(miso_core::tool::ToolError::failure(
                    "unknown_skill",
                    "skill missing",
                )),
                false,
            ),
        )
    })
    .unwrap();
    apply_decider(&mut session, |s| s.finalize_assistant_turn()).unwrap();
    let text = line_texts(&render_session_lines(&(&session).into()).to_vec()).join("\n");
    assert!(text.contains("Skill review"));
    assert!(text.contains("badargs"));
    assert!(text.contains("unknown_skill"));
    assert!(text.contains("failed"));
    assert!(!text.contains('\u{1b}'));
}

#[test]
fn skill_receipts_show_name_arguments_and_source_without_body_for_both_origins() {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let id = apply_decider(&mut session, |s| {
        s.append_provider_tool_call(
            "provider",
            "call",
            "skill",
            r#"{"name":"review","arguments":"focus"}"#,
        )
    })
    .unwrap();
    apply_decider(&mut session, |s| {
        s.prepare_provider_tool(
            id,
            miso_core::tool::GateRequest::new(
                serde_json::json!({"name":"review", "arguments":"focus"}),
            ),
        )
    })
    .unwrap();
    apply_decider(&mut session, |s| s.start_provider_tool_item(id)).unwrap();
    apply_decider(&mut session, |s| s.settle_provider_tool(id, miso_core::tool::ToolResult::from_execution(Ok(miso_core::tool::ToolOutput {
        text: "SECRET FULL INSTRUCTIONS".into(),
        data: Some(Box::new(serde_json::json!({"name":"review", "arguments":"focus\u{1b}[31m", "base_directory":"/deleted/review"}))),
        ui: None, source_sha256: Some("hash".into()),
    }), true))).unwrap();
    apply_decider(&mut session, |s| s.finalize_assistant_turn()).unwrap();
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
    let rendered = render_session_lines(&(&replay).into());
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

#[test]
fn todo_history_shows_acknowledgements_and_errors_without_checklist_bodies() {
    use miso_core::tool::{ToolError, ToolOutput, ToolResult};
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
        apply_start_assistant_turn(&mut session).unwrap();
        let id = apply_decider(&mut session, |s| {
            s.append_provider_tool_call(
                "p",
                "c",
                "todo",
                r#"{"todos":[{"content":"private task description","status":"todo"}]}"#,
            )
        })
        .unwrap();
        apply_decider(&mut session, |s| {
            s.prepare_provider_tool(
                id,
                miso_core::tool::GateRequest::new(serde_json::json!({"todos": []})),
            )
        })
        .unwrap();
        apply_decider(&mut session, |s| s.start_provider_tool_item(id)).unwrap();
        let expected = if result.status() == miso_core::tool::ToolStatus::Completed {
            "Checklist updated"
        } else {
            "invalid_arguments"
        };
        apply_decider(&mut session, |s| s.settle_provider_tool(id, result)).unwrap();
        apply_decider(&mut session, |s| s.finalize_assistant_turn()).unwrap();
        let rendered = render_session_lines(&(&session).into())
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

#[test]
fn delegated_assignment_and_imported_failure_show_their_origin() {
    use miso_core::types::{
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
    let child_text = render_session_lines(&(&child).into())
        .to_vec()
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(child_text.contains("Assignment from agent"));
    assert!(child_text.contains("provider unavailable"));
    assert!(apply_certain_decider(&mut root, |s| s.import_child_result(&child)));
    let root_text = render_session_lines(&(&root).into())
        .to_vec()
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(root_text.contains("⏺  general "));
    assert!(root_text.contains("failed"));
    assert!(
        root_text.contains("Research · failed · provider unavailable"),
        "{root_text}"
    );
    assert!(!root_text.contains("partial findings"), "{root_text}");
}

#[test]
fn an_mcp_tool_card_names_the_call_waiting_done_and_failed() {
    use miso_core::types::ToolItemStatus;
    let card = |status: ToolItemStatus, text: Option<miso_core::tool::ToolResult>| {
        let mut session = Session::default();
        session.turns_mut_for_test().push(assistant_turn_with_items(
            TurnStatus::Finalized,
            vec![Item::Tool(
                ToolItem::fixture("mcp__docs__search", r#"{"query":"rust"}"#, status, text)
                    .with_origin(ToolItemOrigin::provider("fc", "call")),
            )],
        ));
        line_texts(&render_session_lines(&(&session).into()).to_vec())
    };
    let done = miso_core::types::fixture_tool_result(ToolItemStatus::Completed, "found 3".into());
    let failed = miso_core::tool::ToolResult::from_execution(
        Err(miso_core::tool::ToolError::failure(
            "mcp_tool_error",
            "server said no",
        )),
        true,
    );
    let waiting = card(ToolItemStatus::AwaitingApproval, None);
    let done = card(ToolItemStatus::Completed, Some(done));
    let failed = card(ToolItemStatus::Failed, Some(failed));
    for lines in [&waiting, &done, &failed] {
        assert!(lines.join("\n").contains("mcp__docs__search"), "{lines:#?}");
    }
    assert!(failed.join("\n").contains("mcp_tool_error"), "{failed:#?}");
}
