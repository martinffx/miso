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
    render_session_lines_with_verbosity(&session.into(), &default_theme(), 80, verbosity)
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
fn a_finished_run_folds_in_normal_and_draws_every_card_in_verbose() {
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
    assert!(normal.len() < verbose.len());
    let normal_lines = trimmed_line_texts(&normal.to_vec());
    assert!(
        normal_lines
            .iter()
            .any(|l| l == &format!("⏺ edit({PATH}) ×3")),
        "{normal_lines:?}"
    );
}

#[test]
fn an_appended_identical_call_does_not_change_the_lines_before_it() {
    let theme = default_theme();
    let before = session_of(TurnStatus::Streaming, vec![edit("a.rs"), edit("b.rs")]);
    let after = session_of(
        TurnStatus::Streaming,
        vec![edit("a.rs"), edit("b.rs"), edit("b.rs")],
    );
    for verbosity in [Verbosity::Normal, Verbosity::Verbose] {
        let one = trimmed_line_texts(
            &render_session_lines_with_verbosity(&(&before).into(), &theme, 80, verbosity).to_vec(),
        );
        let two = trimmed_line_texts(
            &render_session_lines_with_verbosity(&(&after).into(), &theme, 80, verbosity).to_vec(),
        );
        // In Normal the earlier call folds into the new one; Verbose keeps each card.
        if verbosity == Verbosity::Verbose {
            assert_eq!(two[..one.len()], one, "{verbosity:?}");
        }
    }
    let live = render_session_lines_with_verbosity(&(&after).into(), &theme, 80, Verbosity::Normal);
    let lines = trimmed_line_texts(&live.to_vec());
    assert!(lines.iter().any(|l| l == "⏺ edit(b.rs) ×2"), "{lines:?}");
}
