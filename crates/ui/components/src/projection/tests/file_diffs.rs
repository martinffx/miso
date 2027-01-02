use super::*;
use miso_core::tool::{FileDiff, ToolResult};
use miso_core::types::fixture_tool_result;

const INPUT: &str = r#"{"path":"a.rs","old_string":"old","new_string":"new"}"#;
const DIFF: &str = "@@ -1,7 +1,7 @@\n 1\n 2\n 3\n-old\n+new\n 5\n 6\n 7";

fn session_with(name: &str, status: ToolItemStatus, result: ToolResult) -> Session {
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Finalized,
        vec![Item::Tool(ToolItem::fixture(
            name,
            INPUT,
            status,
            Some(result),
        ))],
    ));
    session
}

fn changed(name: &str, diff: &str) -> Session {
    let output = FileDiff { diff: diff.into() }.into_output("Changed a.rs.".into());
    session_with(
        name,
        ToolItemStatus::Completed,
        ToolResult::Completed { output },
    )
}

fn lines(session: &Session, verbosity: Verbosity) -> Vec<Line<'static>> {
    render_session_lines_with_verbosity(&session.into(), &default_theme(), 80, verbosity).to_vec()
}

#[test]
fn an_open_file_change_shows_its_result_and_whole_diff() {
    for name in ["edit", "write"] {
        let session = changed(name, DIFF);
        let drawn = lines(&session, Verbosity::Verbose);
        assert_eq!(
            trimmed_line_texts(&drawn),
            [
                &format!("⏺ {name}(a.rs)"),
                "  - Changed a.rs.",
                "    @@ -1,7 +1,7 @@",
                "     1",
                "     2",
                "     3",
                "    -old",
                "    +new",
                "     5",
                "     6",
                "     7",
            ]
        );
        let theme = default_theme();
        assert_eq!(first_span_style(&drawn[2]), theme.muted);
        assert_eq!(first_span_style(&drawn[3]), theme.pre_text);
        assert_eq!(first_span_style(&drawn[6]), theme.diff_delete);
        assert_eq!(first_span_style(&drawn[7]), theme.diff_add);
        assert_eq!(lines(&session, Verbosity::Normal).len(), 1);
    }
}

#[test]
fn a_write_that_changed_nothing_shows_only_its_result() {
    let drawn = lines(&changed("write", ""), Verbosity::Verbose);
    assert_eq!(
        trimmed_line_texts(&drawn),
        ["⏺ write(a.rs)", "  - Changed a.rs."]
    );
}

#[test]
fn a_call_without_a_diff_shows_its_input_and_output() {
    for status in [ToolItemStatus::Completed, ToolItemStatus::Failed] {
        let result = fixture_tool_result(status, "the outcome".to_string());
        let drawn = lines(&session_with("edit", status, result), Verbosity::Verbose);
        let text = trimmed_line_texts(&drawn).join("\n");
        assert!(text.contains("old_string"), "{text}");
        assert!(text.contains("the outcome"), "{text}");
    }
}
