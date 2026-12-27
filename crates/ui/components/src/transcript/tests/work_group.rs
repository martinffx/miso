use super::*;
use std::time::{Duration, SystemTime};

fn quiet() -> View {
    let mut view = View::new(3);
    view.verbosity = Verbosity::Quiet;
    view
}

fn thought(text: &str, seconds: Option<u64>) -> Item {
    let thought = ReasoningItem::new(text, ReasoningItemStatus::Completed);
    let mut saved = serde_json::to_value(thought).unwrap();
    saved["started_at"] = serde_json::json!(seconds.map(|_| SystemTime::UNIX_EPOCH));
    saved["ended_at"] =
        serde_json::json!(seconds.map(|s| SystemTime::UNIX_EPOCH + Duration::from_secs(s)));
    Item::Reasoning(serde_json::from_value(saved).unwrap())
}

fn read(path: &str, status: ToolItemStatus) -> Item {
    let result = (!status.is_open()).then(|| fixture_tool_result(status, "contents".into()));
    Item::Tool(ToolItem::fixture(
        "read",
        serde_json::json!({"path":path}).to_string(),
        status,
        result,
    ))
}

#[test]
fn quiet_counts_live_and_recorded_thinking_until_completion() {
    let active = ReasoningItem::new("working", ReasoningItemStatus::Running);
    let mut saved = serde_json::to_value(active).unwrap();
    saved["started_at"] = serde_json::json!(SystemTime::UNIX_EPOCH + Duration::from_secs(100));
    let mut session = session_of(vec![
        assistant(TurnStatus::Finalized, vec![thought("earlier", Some(7))]),
        assistant(
            TurnStatus::Streaming,
            vec![
                thought("", Some(12)),
                Item::Reasoning(serde_json::from_value(saved).unwrap()),
            ],
        ),
    ]);
    let mut view = quiet();
    view.thinking_clock_secs = Some(105);
    assert_eq!(
        view.all(&session),
        ["+ Thought for 7s", "", "⏺ Thinking… (17s)"]
    );
    let first = layouts(&mut view, &session);
    assert!(all_same(&first, &layouts(&mut view, &session)));

    view.thinking_clock_secs = Some(106);
    assert_eq!(view.all(&session).last().unwrap(), "⏺ Thinking… (18s)");
    let next = layouts(&mut view, &session);
    assert!(Arc::ptr_eq(&first[0], &next[0]));
    view.thinking_tick = 2;
    assert_eq!(
        view.all(&session).last().unwrap().trim_start(),
        "Thinking… (18s)"
    );

    edit_items(&mut session, 1, |items| {
        items[1] = Arc::new(thought("finished", Some(6)));
    });
    assert_eq!(view.all(&session).last().unwrap(), "+ Thought for 18s");
    let completed = layouts(&mut view, &session);
    view.thinking_clock_secs = Some(110);
    assert!(all_same(&completed, &layouts(&mut view, &session)));
    assert_eq!(view.all(&session).last().unwrap(), "+ Thought for 18s");
}

#[test]
fn timing_includes_empty_thoughts_and_counts_calls_before_folding() {
    use ToolItemStatus::*;
    let session = session_of(vec![assistant(
        TurnStatus::Finalized,
        vec![
            thought("", Some(12)),
            read("hidden", Completed),
            thought("private", Some(18)),
            read("a.rs", Failed),
            read("a.rs", Completed),
            read("a.rs", Denied),
            read("b.rs", Cancelled),
            read("c.rs", Interrupted),
        ],
    )]);
    let mut view = quiet();
    let expected = [
        "+ Thought for 30s",
        "⏺ 6 tools called",
        "  ⎿  read(a.rs) failed",
        "  ⎿  read(a.rs) denied",
        "  ⎿  read(b.rs) cancelled",
        "  ⎿  read(c.rs) interrupted",
    ];
    assert_eq!(view.all(&session), expected);
    assert_eq!(view.all(&session), expected);
    view.width = 15;
    let rows = view.all(&session);
    assert!(rows.iter().all(|row| !row.is_empty()), "{rows:?}");
    for status in ["failed", "denied", "cancelled", "interrupted"] {
        assert!(rows.iter().any(|row| row.contains(status)), "{rows:?}");
    }
}

#[test]
fn thought_only_and_call_only_groups_end_at_answers_and_turns() {
    let session = session_of(vec![
        assistant(
            TurnStatus::Finalized,
            vec![
                thought("secret", None),
                says("here"),
                read("a", ToolItemStatus::Completed),
            ],
        ),
        assistant(
            TurnStatus::AwaitingToolResponse,
            vec![read("b", ToolItemStatus::AwaitingApproval)],
        ),
    ]);
    assert_eq!(
        quiet().all(&session),
        [
            "+ Thought",
            "",
            "⏺ here",
            "",
            "⏺ 1 tool called",
            "",
            "⏺ 1 tool called"
        ]
    );
}

#[test]
fn an_answered_question_splits_work_and_a_waiting_one_stays_in_the_prompt() {
    let input = serde_json::json!({"questions": [
        {"id":"a", "question":"Which language?", "options":[{"label":"Rust"}]}
    ]})
    .to_string();
    let answered = ToolItem::fixture("question", input.clone(), ToolItemStatus::Pending, None)
        .with_result(miso_core::tool::ToolResult::from_execution(
            Ok(miso_core::tool::ToolOutput {
                data: Some(Box::new(
                    serde_json::json!({"outcome":"answered", "answers": {
                        "a":{"kind":"option", "option_index":0, "label":"Rust"}
                    }}),
                )),
                ..Default::default()
            }),
            true,
        ));
    let session = session_of(vec![assistant(
        TurnStatus::Streaming,
        vec![
            read("one", ToolItemStatus::Completed),
            Item::Tool(answered),
            read("two", ToolItemStatus::Completed),
            Item::Tool(ToolItem::fixture_asked(input)),
        ],
    )]);
    assert_eq!(
        quiet().all(&session),
        [
            "⏺ 1 tool called",
            "",
            "⏺ question(Which language?)",
            "",
            "⏺ 1 tool called"
        ]
    );
}

#[test]
fn steering_shell_calls_and_delegated_results_keep_their_normal_rows() {
    let shell = ToolItem::fixture(
        "shell",
        r#"{"command":"whoami"}"#,
        ToolItemStatus::Completed,
        Some(fixture_tool_result(ToolItemStatus::Completed, "me".into())),
    )
    .with_origin(ToolItemOrigin::user_context("user-shell"));
    let session = session_of(vec![
        user("keep going"),
        Turn::User(
            UserTurn::for_test(Uuid::new_v4(), at(), &["!whoami"], UserTurnStatus::Recorded)
                .with_tool_item(shell),
        ),
        result("parser", ResultDeliveryState::Accepted),
    ]);
    let mut view = View::new(3);
    for width in WIDTHS {
        view.width = width;
        view.verbosity = Verbosity::Normal;
        let expected = view.all(&session);
        view.verbosity = Verbosity::Quiet;
        assert_eq!(view.all(&session), expected);
    }
}

#[test]
fn holding_a_member_or_its_summary_keeps_the_same_work_across_levels() {
    let mut items = vec![says(&numbered("above", 8))];
    for i in 0..50 {
        items.push(call(
            "read",
            &format!("{i}.rs"),
            ToolItemStatus::Completed,
            "output",
        ));
    }
    items.push(says(&numbered("after", 10)));
    let session = session_of(vec![assistant(TurnStatus::Finalized, items)]);
    let mut view = View::new(3);
    let held = view.hold(&session, "read(27.rs)");
    view.verbosity = Verbosity::Quiet;
    view.assert_top(&session, held, "50 tools called");
    let summary = view.hold(&session, "50 tools called");
    view.verbosity = Verbosity::Verbose;
    view.assert_top(&session, summary, "read(0.rs)");
    view.assert_top(&session, held, "read(27.rs)");
}

#[test]
fn a_summary_starting_with_a_silent_thought_holds_its_first_visible_card() {
    let session = session_of(vec![assistant(
        TurnStatus::Finalized,
        vec![
            says(&numbered("above", 9)),
            thought("", Some(5)),
            read("one", ToolItemStatus::Completed),
            read("one", ToolItemStatus::Completed),
            says(&numbered("after", 10)),
        ],
    )]);
    let mut view = quiet();
    let held = view.hold(&session, "2 tools called");
    view.verbosity = Verbosity::Normal;
    view.assert_top(&session, held, "read(one) ×2");
    view.verbosity = Verbosity::Verbose;
    view.assert_top(&session, held, "read(one)");
}
