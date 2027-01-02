use super::*;

fn question_history(result: Result<serde_json::Value, miso_core::tool::ToolError>) -> Session {
    let common = miso_core::tool::ToolResult::from_execution(
        result.map(|data| miso_core::tool::ToolOutput {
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
    let text = line_texts(&render_session_lines(&(&restored).into()).to_vec()).join("\n");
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
    let mut input: serde_json::Value = serde_json::from_str(tool.input()).unwrap();
    input["questions"][0]["question"] =
        serde_json::json!(format!("{} legacy tail", "x".repeat(2_001)));
    tool.set_input_for_test(input.to_string());
    let body = question_body(tool, &QuestionPayload::from_tool(tool).unwrap()).unwrap();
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
        (Err(miso_core::tool::ToolError::cancelled()), "interrupted"),
        (
            Err(miso_core::tool::ToolError::failure(
                "closed",
                "UI unavailable",
            )),
            "UI unavailable",
        ),
    ] {
        let session = question_history(result);
        let text = line_texts(&render_session_lines(&(&session).into()).to_vec()).join("\n");
        assert!(text.contains(expected), "{text}");
        assert!(text.contains("Which language?"));
        assert!(!text.contains("Use existing code"));
    }
}

#[test]
fn question_history_preserves_generic_fallback_for_unknown_results() {
    let session = question_history(Ok(serde_json::json!({"future":"unknown result"})));
    let text = line_texts(&render_session_lines(&(&session).into()).to_vec()).join("\n");
    assert!(text.contains("unknown result"));
}
