use super::*;

#[test]
fn answered_question_card_wraps_at_word_boundaries() {
    let question = "Should the Shell Tool stream output while the isolation boundary stays intact?";
    let input = serde_json::json!({"questions": [
        {"id":"a", "question":question, "options":[{"label":"Yes"}]}
    ]})
    .to_string();
    let common = miso_core::tool::ToolResult::from_execution(
        Ok(miso_core::tool::ToolOutput {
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

    let rendered = render_session_lines_with_style(&(&session).into(), &default_theme(), 30);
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
                "remote_lookup",
                r#"{"command":"printf hello","timeout_ms":50}"#,
                ToolItemStatus::Running,
                None,
            )
            .with_id(tool_id),
        )],
    ));
    let rendered = render_session_lines_with_live_shell_output(
        &(&session).into(),
        RenderContext {
            theme: &default_theme(),
            width: 20,
            thinking_tick: 0,
            verbosity: Verbosity::Verbose,
            last_queued: None,
        },
        &HashMap::from([(
            tool_id,
            vec![ShellOutputChunk::Stdout(
                "alpha beta gamma delta epsilon".into(),
            )]
            .into(),
        )]),
    );
    let lines = line_texts(&rendered.to_vec());
    // Per-character wrapping splits "gamma" across rows.
    assert!(
        lines.iter().any(|l| l.contains("alpha beta gamm")),
        "{lines:?}"
    );
    assert!(
        lines.iter().any(|l| l.trim_start().starts_with("a delta")),
        "{lines:?}"
    );
}

#[test]
fn an_unanswered_question_has_no_card() {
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

    let rendered = render_session_lines_with_style(&(&session).into(), &default_theme(), 60);
    let lines = line_texts(&rendered.to_vec());
    assert!(!lines.iter().any(|l| l.contains("question")), "{lines:?}");
    assert!(!lines.iter().any(|l| l.contains("Which plan")), "{lines:?}");
}
