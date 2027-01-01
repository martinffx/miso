use super::*;

fn header_lines(name: &str, input: &str) -> Vec<String> {
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Finalized,
        vec![Item::Tool(ToolItem::fixture(
            name,
            input,
            ToolItemStatus::Pending,
            None,
        ))],
    ));
    trimmed_line_texts(
        &render_session_lines_with_style(&(&session).into(), &default_theme(), 120).to_vec(),
    )
}

fn header(name: &str, input: serde_json::Value) -> String {
    header_lines(name, &input.to_string())[0].clone()
}

#[test]
fn read_write_and_edit_headers_show_the_path() {
    for name in ["read", "write", "edit"] {
        let input = serde_json::json!({"path": "src/main.rs", "limit": 220, "content": "x"});
        assert_eq!(header(name, input), format!("⏺ {name}(src/main.rs)"));
    }
}

#[test]
fn spawn_agent_header_names_the_agent_and_description() {
    let input = serde_json::json!({"agent": "general", "description": "Scout diff", "prompt": "p"});
    assert_eq!(header("spawn_agent", input), "⏺ general(Scout diff)");
}

#[test]
fn spawn_agent_header_stays_one_line_for_multiline_description() {
    let input = serde_json::json!({"description": "first\nsecond\r\n\tthird", "prompt": "p"});
    let lines = header_lines("spawn_agent", &input.to_string());
    assert_eq!(lines[0], "⏺ general(first second third)");
}

#[test]
fn spawn_agent_header_defaults_to_general_when_agent_is_omitted() {
    let input = serde_json::json!({"description": "Scout diff", "prompt": "p"});
    assert_eq!(header("spawn_agent", input), "⏺ general(Scout diff)");
}

#[test]
fn spawn_agent_header_keeps_the_tool_name_for_unparsed_input() {
    // Empty (arguments still streaming), partial JSON, and the `{}` the
    // agent loop substitutes for over-limit arguments.
    for input in ["", r#"{"agent": "gen"#, r#"{"description": "d""#, "{}"] {
        // The summary falls back to the raw input; only the title matters.
        let line = &header_lines("spawn_agent", input)[0];
        assert!(line.starts_with("⏺ spawn_agent"), "{input:?}: {line}");
    }
}

#[test]
fn spawn_agent_header_names_an_explicit_agent() {
    let input = serde_json::json!({"agent": "explore", "description": "d", "prompt": "p"});
    assert_eq!(header("spawn_agent", input), "⏺ explore(d)");
}

#[test]
fn spawn_agent_header_falls_back_when_agent_is_blank() {
    for agent in ["", "  \n "] {
        let input = serde_json::json!({"agent": agent, "description": "d", "prompt": "p"});
        assert_eq!(header("spawn_agent", input), "⏺ spawn_agent(d)");
    }
}

#[test]
fn spawn_agent_header_truncates_long_text_to_80_columns() {
    let input = serde_json::json!({"description": "d".repeat(200), "prompt": "p"});
    assert_eq!(
        header("spawn_agent", input),
        format!("⏺ general({})", "d".repeat(80))
    );
}

#[test]
fn stop_agent_header_shows_the_agent_id() {
    let id = "0b9f6b7e-3c1a-4d5e-8f10-2a3b4c5d6e7f";
    assert_eq!(
        header("stop_agent", serde_json::json!({"agent_id": id})),
        format!("⏺ stop_agent({id})")
    );
}

// Saved calls under the old names keep rendering as above; the tests that follow are for the
// `subagent` tool that replaced them.

#[test]
fn subagent_start_header_names_the_agent_and_description() {
    let input = serde_json::json!({"action": "start", "agent": "explore", "description": "Scout diff", "prompt": "p"});
    assert_eq!(header("subagent", input), "⏺ explore(Scout diff)");
    let input = serde_json::json!({"action": "start", "description": "Scout diff", "prompt": "p"});
    assert_eq!(header("subagent", input), "⏺ general(Scout diff)");
}

#[test]
fn subagent_message_and_stop_headers_show_the_action_and_the_agent_id() {
    let id = "0b9f6b7e-3c1a-4d5e-8f10-2a3b4c5d6e7f";
    let message = serde_json::json!({"action": "message", "agent_id": id, "prompt": "p"});
    assert_eq!(
        header("subagent", message),
        format!("⏺ subagent(message {id})")
    );
    let stop = serde_json::json!({"action": "stop", "agent_id": id});
    assert_eq!(header("subagent", stop), format!("⏺ subagent(stop {id})"));
}

#[test]
fn subagent_header_keeps_the_tool_name_for_unparsed_or_blank_input() {
    for input in ["", r#"{"action": "sta"#, r#"{"action": "start""#, "{}"] {
        let line = &header_lines("subagent", input)[0];
        assert!(line.starts_with("⏺ subagent"), "{input:?}: {line}");
    }
    let blank =
        serde_json::json!({"action": "start", "agent": " ", "description": "d", "prompt": "p"});
    assert_eq!(header("subagent", blank), "⏺ subagent(d)");
}

#[test]
fn answered_question_header_shows_the_first_question() {
    let input = serde_json::json!({"questions": [
        {"id":"a", "question":"Which language?", "options":[{"label":"Rust"}]},
        {"id":"b", "question":"When?", "options":[{"label":"Now"}]}
    ]});
    let result = miso_core::tool::ToolResult::from_execution(
        Ok(miso_core::tool::ToolOutput {
            data: Some(Box::new(
                serde_json::json!({"outcome":"answered", "answers": {
                    "a":{"kind":"option", "option_index":0, "label":"Rust"},
                    "b":{"kind":"skipped"}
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
            ToolItem::fixture("question", input.to_string(), ToolItemStatus::Pending, None)
                .with_result(result),
        )],
    ));
    let lines = trimmed_line_texts(
        &render_session_lines_with_style(&(&session).into(), &default_theme(), 80).to_vec(),
    );
    assert_eq!(lines[0], "⏺ question(Which language?)");
}

#[test]
fn other_tools_keep_the_first_line_of_their_input() {
    assert_eq!(
        header_lines("mystery", "first line\nsecond")[0],
        "⏺ mystery(first line)"
    );
}

#[test]
fn shell_header_shows_the_command_of_an_input_that_failed_validation() {
    let long = header("shell", serde_json::json!({"command": "x".repeat(4097)}));
    assert!(long.starts_with("⏺ shell(xxx"), "{long}");
    assert!(long.chars().count() < 100, "{long}");
    assert_eq!(
        header(
            "shell",
            serde_json::json!({"command": "pwd", "timeout_ms": 0})
        ),
        "⏺ shell(pwd)"
    );
    assert_eq!(header_lines("shell", "")[0], "⏺ shell");
}
