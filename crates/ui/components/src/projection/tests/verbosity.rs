use super::*;
use miso_core::types::{AssignmentProvenance, DelegatedAssignment, DelegationMetadata, RunOutcome};
use miso_core::types::{apply_certain_decider, fixture_tool_result};

fn tool(name: &str, input: &str, status: ToolItemStatus, output: &str) -> Item {
    Item::Tool(ToolItem::fixture(
        name,
        input,
        status,
        Some(fixture_tool_result(status, output.to_string())),
    ))
}

fn session_with(items: Vec<Item>) -> Session {
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn_with_items(TurnStatus::Finalized, items));
    session
}

fn texts(session: &Session, verbosity: Verbosity) -> Vec<String> {
    line_texts(
        &render_session_lines_with_verbosity(session, &default_theme(), 80, verbosity).to_vec(),
    )
}

#[test]
fn normal_renders_each_tool_card_as_its_header_line_only() {
    let cases = [
        tool(
            "read",
            r#"{"path":"a.rs"}"#,
            ToolItemStatus::Completed,
            "line 1\nline 2\nline 3",
        ),
        tool(
            "shell",
            r#"{"command":"ls"}"#,
            ToolItemStatus::Completed,
            "out 1\nout 2\nout 3",
        ),
        tool(
            "edit",
            r#"{"path":"a.rs","old":"a","new":"b"}"#,
            ToolItemStatus::Completed,
            "-a\n+b\n context",
        ),
    ];
    for item in cases {
        let session = session_with(vec![item]);
        let verbose = texts(&session, Verbosity::Verbose);
        let normal = texts(&session, Verbosity::Normal);
        assert!(verbose.len() > 1, "premise: a body exists: {verbose:?}");
        assert_eq!(normal.len(), 1, "{normal:?}");
        assert_eq!(normal[0], verbose[0]);
    }
}

#[test]
fn normal_answered_question_is_one_header_and_unanswered_is_no_card_in_either_mode() {
    let input = serde_json::json!({"questions": [
        {"id":"a", "question":"Which language?", "options":[{"label":"Rust"}]}
    ]})
    .to_string();
    let result = miso_core::tool::ToolResult::from_execution(
        Ok(miso_core::tool::ToolOutput {
            data: Some(Box::new(
                serde_json::json!({"outcome":"answered", "answers": {
                    "a":{"kind":"option", "option_index":0, "label":"Rust"}
                }}),
            )),
            ..Default::default()
        }),
        true,
    );
    let answered = session_with(vec![Item::Tool(
        ToolItem::fixture("question", input.clone(), ToolItemStatus::Pending, None)
            .with_result(result),
    )]);
    assert!(texts(&answered, Verbosity::Verbose).len() > 1);
    assert_eq!(texts(&answered, Verbosity::Normal).len(), 1);

    let unanswered = session_with(vec![Item::Tool(ToolItem::fixture_asked(input))]);
    for verbosity in [Verbosity::Normal, Verbosity::Verbose] {
        assert!(texts(&unanswered, verbosity).is_empty(), "{verbosity:?}");
    }
}

#[test]
fn normal_skill_receipt_in_a_user_turn_is_one_line() {
    let mut user = user_turn(Uuid::new_v4(), "/review focus");
    let Turn::User(turn) = &mut user else {
        unreachable!()
    };
    let item = ToolItem::fixture(
        "skill",
        r#"{"name":"review","arguments":"focus"}"#,
        ToolItemStatus::Completed,
        Some(miso_core::tool::ToolResult::from_execution(
            Ok(miso_core::tool::ToolOutput {
                text: "SECRET FULL INSTRUCTIONS".into(),
                data: Some(Box::new(serde_json::json!({
                    "name":"review", "arguments":"focus", "base_directory":"/deleted/review"
                }))),
                ..Default::default()
            }),
            true,
        )),
    )
    .with_origin(ToolItemOrigin::user_context("user-call"));
    turn.tool_items_mut_for_test()
        .push_back(std::sync::Arc::new(item));
    let mut session = Session::default();
    session.turns_mut_for_test().push(user);

    let verbose = texts(&session, Verbosity::Verbose);
    let normal = texts(&session, Verbosity::Normal);
    assert!(
        verbose
            .iter()
            .any(|l| l.contains("source: /deleted/review"))
    );
    assert!(!normal.iter().any(|l| l.contains("source:")), "{normal:?}");
    assert_eq!(
        normal.iter().filter(|l| l.contains("Skill review")).count(),
        1
    );
    assert_eq!(normal.len(), verbose.len() - 1);
}

fn session_with_child_result(outcome: RunOutcome) -> Session {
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
        .settled(outcome),
    );
    assert!(apply_certain_decider(&mut root, |s| s.import_child_result(&child)));
    root
}

#[test]
fn a_delegated_result_is_one_line_in_both_modes() {
    let root = session_with_child_result(RunOutcome::Completed {
        response: "the child findings".into(),
    });
    let normal = texts(&root, Verbosity::Normal);
    assert_eq!(normal.len(), 1, "{normal:?}");
    assert!(normal[0].contains("general"));
    assert_eq!(texts(&root, Verbosity::Verbose), normal);
}

#[test]
fn a_failed_delegated_result_is_one_line_in_both_modes() {
    let root = session_with_child_result(RunOutcome::Failed {
        error: "network down".into(),
        incomplete_response: "partial findings".into(),
    });
    let normal = texts(&root, Verbosity::Normal);
    assert_eq!(normal.len(), 1, "{normal:?}");
    assert_eq!(texts(&root, Verbosity::Verbose), normal);
}

#[test]
fn both_modes_name_the_same_boundary_and_differ_only_in_line_counts() {
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(user_turn(Uuid::new_v4(), "go"));
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Finalized,
        vec![
            tool(
                "shell",
                r#"{"command":"ls"}"#,
                ToolItemStatus::Completed,
                "a\nb\nc",
            ),
            Item::Response(ResponseItem::for_test("done")),
        ],
    ));
    let theme = default_theme();
    let normal = render_session_lines_with_verbosity(&session, &theme, 60, Verbosity::Normal);
    let verbose = render_session_lines_with_verbosity(&session, &theme, 60, Verbosity::Verbose);
    assert!(normal.boundary.is_some());
    assert_eq!(normal.boundary, verbose.boundary);
    assert!(normal.len() < verbose.len());
    assert!(normal.stable_line_count < verbose.stable_line_count);
    assert_eq!(normal.stable_line_count, normal.len());
    assert_eq!(verbose.stable_line_count, verbose.len());
}

#[test]
fn committed_prefix_is_measured_per_verbosity() {
    let session = session_with(vec![tool(
        "shell",
        r#"{"command":"ls"}"#,
        ToolItemStatus::Completed,
        "a\nb\nc",
    )]);
    let theme = default_theme();
    let boundary = render_session_lines_with_verbosity(&session, &theme, 60, Verbosity::Normal)
        .boundary
        .unwrap();
    let count = |verbosity| {
        committed_prefix_line_count(&session, Some(&boundary), &theme, 60, 0, verbosity).unwrap()
    };
    assert_eq!(count(Verbosity::Normal), 1);
    assert!(count(Verbosity::Verbose) > 1);
}

#[test]
fn the_turn_cache_resets_when_verbosity_changes() {
    let session = session_with(vec![tool(
        "shell",
        r#"{"command":"ls"}"#,
        ToolItemStatus::Completed,
        "a\nb\nc",
    )]);
    let theme = default_theme();
    let mut cache = TurnRenderCache::default();
    let mut render = |verbosity| {
        render_session_cached(
            &session,
            RenderContext {
                theme: &theme,
                width: 60,
                thinking_tick: 0,
                verbosity,
                last_queued: None,
            },
            &HashMap::new(),
            true,
            &mut cache,
        )
    };
    let verbose = render(Verbosity::Verbose);
    let normal = render(Verbosity::Normal);
    assert_eq!(normal.len(), 1);
    assert!(verbose.len() > 1);
    assert_eq!(render(Verbosity::Verbose), verbose);
}

#[test]
fn normal_shows_a_shell_error_and_only_the_header_on_success() {
    let failed = session_with(vec![tool(
        "shell",
        r#"{"command":"false"}"#,
        ToolItemStatus::Failed,
        "boom",
    )]);
    let normal = texts(&failed, Verbosity::Normal);
    assert_eq!(normal.len(), 2, "{normal:?}");
    assert!(normal[1].contains("boom"), "{normal:?}");

    let done = session_with(vec![tool(
        "shell",
        r#"{"command":"ls"}"#,
        ToolItemStatus::Completed,
        "out",
    )]);
    assert_eq!(texts(&done, Verbosity::Normal).len(), 1);
}

#[test]
fn an_open_read_shows_the_lines_it_read_without_its_input() {
    let input = r#"{"path":"a.rs"}"#;
    let output = "1: a\n2: b\n3: c\n4: d\n5: e\n6: f";
    let done = session_with(vec![tool("read", input, ToolItemStatus::Completed, output)]);
    let lines: Vec<_> = texts(&done, Verbosity::Verbose)
        .iter()
        .map(|line| line.trim_end().to_string())
        .collect();
    assert_eq!(
        lines,
        [
            "⏺ read(a.rs)",
            "  - 1: a",
            "    2: b",
            "    3: c",
            "    4: d",
            "    5: e",
            "    ... 1 lines hidden",
        ]
    );

    let failed = session_with(vec![tool("read", input, ToolItemStatus::Failed, "gone")]);
    assert!(texts(&failed, Verbosity::Verbose)[1].contains(input));
}
