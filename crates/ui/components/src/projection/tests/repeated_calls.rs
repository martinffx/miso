use super::*;
use miso_core::types::fixture_tool_result;

const PATH: &str = "src/ui/store/ui.rs";

fn call(name: &str, path: &str, status: ToolItemStatus) -> Item {
    Item::Tool(ToolItem::fixture(
        name,
        format!(r#"{{"path":"{path}","old":"a","new":"b"}}"#),
        status,
        Some(fixture_tool_result(status, "-a\n+b".to_string())),
    ))
}

fn edit(path: &str) -> Item {
    call("edit", path, ToolItemStatus::Completed)
}

fn session_of(status: TurnStatus, items: Vec<Item>) -> Session {
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn_with_items(status, items));
    session
}

fn render(session: &Session, verbosity: Verbosity) -> RenderedSession {
    render_session_lines_with_verbosity(session, &default_theme(), 80, verbosity)
}

fn normal(items: Vec<Item>) -> Vec<String> {
    let rendered = render(&session_of(TurnStatus::Finalized, items), Verbosity::Normal);
    trimmed_line_texts(&rendered.to_vec())
}

#[test]
fn normal_folds_identical_calls_into_one_line_with_a_count() {
    let lines = normal(vec![edit(PATH), edit(PATH), edit(PATH), edit(PATH)]);
    assert_eq!(lines, vec![format!("⏺ edit({PATH}) ×4")]);
}

#[test]
fn normal_keeps_calls_with_different_arguments_apart() {
    let lines = normal(vec![edit("a.rs"), edit("b.rs"), edit("b.rs")]);
    assert_eq!(
        lines,
        vec![
            "⏺ edit(a.rs)".to_string(),
            String::new(),
            "⏺ edit(b.rs) ×2".to_string()
        ]
    );
}

#[test]
fn a_thinking_block_a_skill_or_an_answer_breaks_a_run() {
    let done = thinking_item("hmm", ReasoningItemStatus::Completed);
    let lines = normal(vec![edit(PATH), done, edit(PATH)]);
    assert_eq!(lines.iter().filter(|l| l.starts_with("⏺ edit")).count(), 2);
    assert!(lines.iter().all(|l| !l.contains('×')), "{lines:?}");

    let answer = Item::Response(ResponseItem::for_test("between"));
    let lines = normal(vec![edit(PATH), answer, edit(PATH)]);
    assert!(lines.iter().all(|l| !l.contains('×')), "{lines:?}");

    let skill = Item::Tool(ToolItem::fixture(
        "skill",
        r#"{"name":"review","arguments":"x"}"#,
        ToolItemStatus::Completed,
        Some(fixture_tool_result(
            ToolItemStatus::Completed,
            String::new(),
        )),
    ));
    let lines = normal(vec![edit(PATH), skill.clone(), skill, edit(PATH)]);
    assert!(lines.iter().all(|l| !l.contains('×')), "{lines:?}");
}

#[test]
fn a_run_without_a_summary_puts_the_count_after_the_title() {
    let item = || {
        Item::Tool(ToolItem::fixture(
            "mystery",
            "",
            ToolItemStatus::Completed,
            Some(fixture_tool_result(
                ToolItemStatus::Completed,
                String::new(),
            )),
        ))
    };
    assert_eq!(
        normal(vec![item(), item()]),
        vec!["⏺ mystery ×2".to_string()]
    );
}

#[test]
fn the_run_marker_takes_the_worst_status_in_the_run() {
    let marker = |items| {
        let rendered = render(&session_of(TurnStatus::Finalized, items), Verbosity::Normal);
        first_span_style(&rendered.to_vec()[0])
    };
    let ok = marker(vec![edit(PATH), edit(PATH)]);
    let bad = marker(vec![
        edit(PATH),
        call("edit", PATH, ToolItemStatus::Failed),
        edit(PATH),
    ]);
    let single_failed = marker(vec![call("edit", PATH, ToolItemStatus::Failed)]);
    assert_ne!(ok, bad);
    assert_eq!(bad, single_failed);
}

#[test]
fn verbose_keeps_every_card_with_its_body() {
    let session = session_of(
        TurnStatus::Finalized,
        vec![edit(PATH), edit(PATH), edit(PATH)],
    );
    let lines = trimmed_line_texts(&render(&session, Verbosity::Verbose).to_vec());
    assert_eq!(
        lines
            .iter()
            .filter(|l| l.as_str() == format!("⏺ edit({PATH})"))
            .count(),
        3
    );
    assert!(lines.iter().all(|l| !l.contains('×')));
    assert!(lines.iter().filter(|l| l.contains("+b")).count() >= 3);
}

#[test]
fn both_modes_name_the_same_boundary_for_a_session_with_a_run() {
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(user_turn(Uuid::new_v4(), "go"));
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Finalized,
        vec![
            edit(PATH),
            edit(PATH),
            edit(PATH),
            Item::Response(ResponseItem::for_test("done")),
        ],
    ));
    let normal = render(&session, Verbosity::Normal);
    let verbose = render(&session, Verbosity::Verbose);
    assert_eq!(normal.boundary, verbose.boundary);
    assert_eq!(normal.stable_line_count, normal.len());
    assert_eq!(verbose.stable_line_count, verbose.len());
    assert!(normal.len() < verbose.len());
}

#[test]
fn the_committed_prefix_of_a_run_is_measured_in_both_modes() {
    let session = session_of(
        TurnStatus::Finalized,
        vec![edit(PATH), edit(PATH), edit(PATH)],
    );
    let theme = default_theme();
    for verbosity in [Verbosity::Normal, Verbosity::Verbose] {
        let rendered = render_session_lines_with_verbosity(&session, &theme, 80, verbosity);
        let count = committed_prefix_line_count(
            &session,
            rendered.boundary.as_ref(),
            &theme,
            80,
            0,
            verbosity,
        );
        assert_eq!(count, Some(rendered.stable_line_count), "{verbosity:?}");
    }
}

#[test]
fn a_streaming_turn_keeps_its_trailing_call_live_until_the_run_cannot_grow() {
    let theme = default_theme();
    let before = session_of(TurnStatus::Streaming, vec![edit("a.rs"), edit("b.rs")]);
    let after = session_of(
        TurnStatus::Streaming,
        vec![edit("a.rs"), edit("b.rs"), edit("b.rs")],
    );
    for verbosity in [Verbosity::Normal, Verbosity::Verbose] {
        let one = render_session_lines_with_verbosity(&before, &theme, 80, verbosity);
        let two = render_session_lines_with_verbosity(&after, &theme, 80, verbosity);
        assert!(one.stable_line_count < one.len(), "{verbosity:?}");
        // Appending the identical call never changes what was already stable; in Normal the
        // earlier call folds into the new one and adds no stable lines.
        assert!(
            one.stable_line_count <= two.stable_line_count,
            "{verbosity:?}"
        );
        if verbosity == Verbosity::Normal {
            assert_eq!(one.stable_line_count, two.stable_line_count);
        }
        assert_eq!(
            one.range(0..one.stable_line_count),
            two.range(0..one.stable_line_count)
        );
    }
    let live = render_session_lines_with_verbosity(&after, &theme, 80, Verbosity::Normal);
    let tail = trimmed_line_texts(&live.range(live.stable_line_count..live.len()));
    assert!(tail.iter().any(|l| l == "⏺ edit(b.rs) ×2"), "{tail:?}");
}

#[test]
fn a_trailing_call_is_stable_once_a_later_block_closes_its_run() {
    let session = session_of(
        TurnStatus::Streaming,
        vec![
            edit("a.rs"),
            Item::Response(ResponseItem::for_test("done\nmore")),
        ],
    );
    // The call, a separator and the answer's one complete line.
    for verbosity in [Verbosity::Normal, Verbosity::Verbose] {
        let rendered = render(&session, verbosity);
        let call_lines = trimmed_line_texts(&rendered.to_vec())
            .iter()
            .position(|l| l.is_empty())
            .unwrap();
        assert_eq!(rendered.stable_line_count, call_lines + 2, "{verbosity:?}");
    }
}

#[test]
fn a_run_is_stable_only_when_its_last_call_is_in_both_modes() {
    let theme = default_theme();
    let session = session_of(
        TurnStatus::Streaming,
        vec![
            edit("a.rs"),
            Item::Tool(ToolItem::fixture(
                "edit",
                r#"{"path":"a.rs","old":"a","new":"b"}"#,
                ToolItemStatus::Running,
                None,
            )),
        ],
    );
    let normal = render_session_lines_with_verbosity(&session, &theme, 80, Verbosity::Normal);
    let verbose = render_session_lines_with_verbosity(&session, &theme, 80, Verbosity::Verbose);
    assert_eq!(normal.stable_line_count, 0);
    assert_eq!(verbose.stable_line_count, 0);
    assert_eq!(normal.boundary, verbose.boundary);
}
