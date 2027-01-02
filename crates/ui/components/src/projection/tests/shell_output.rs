use super::*;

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
        &(&session).into(),
        RenderContext {
            theme: &default_theme(),
            width: 80,
            thinking_tick: 0,
            verbosity: Verbosity::Verbose,
            last_queued: None,
        },
        &HashMap::from([(
            tool_id,
            vec![
                ShellOutputChunk::Stdout("stdout".to_string()),
                ShellOutputChunk::Stderr("stderr".to_string()),
            ]
            .into(),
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
        &(&session).into(),
        RenderContext {
            theme: &default_theme(),
            width: 80,
            thinking_tick: 0,
            verbosity: Verbosity::Verbose,
            last_queued: None,
        },
        &HashMap::from([(
            tool_id,
            vec![
                ShellOutputChunk::Stdout("stdout".to_string()),
                ShellOutputChunk::Stderr("stderr".to_string()),
            ]
            .into(),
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
            Some(miso_core::tool::ToolResult::from_execution(
                miso_core::shell::shell_execution_result(ShellResult::completed(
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

    let persisted_lines = line_texts(&render_session_lines(&(&session).into()).to_vec());
    let restored = Session::from_json_for_test(&serde_json::to_string(&session).unwrap()).unwrap();
    let restored_lines = line_texts(&render_session_lines(&(&restored).into()).to_vec());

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
            Some(miso_core::types::fixture_tool_result(
                ToolItemStatus::Failed,
                "\u{1b}[31mbad result".to_string(),
            )),
        ))],
    ));

    let rendered = render_session_lines(&(&session).into());
    assert!(
        line_texts(&rendered.to_vec())
            .iter()
            .any(|line| line.contains("bad result"))
    );
}

#[test]
fn a_shell_call_with_unsandboxed_still_shows_its_command() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Streaming,
        vec![Item::Tool(ToolItem::fixture(
            "shell",
            r#"{"command":"cargo fetch","unsandboxed":"needs network"}"#,
            ToolItemStatus::Running,
            None,
        ))],
    ));

    let lines = line_texts(&render_session_lines(&(&session).into()).to_vec());

    assert!(
        lines.iter().any(|line| line.contains("cargo fetch")),
        "{lines:?}"
    );
}
