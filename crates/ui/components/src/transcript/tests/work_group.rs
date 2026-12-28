use super::*;
use std::time::{Duration, SystemTime};

fn quiet() -> View {
    let mut view = View::new(3);
    view.verbosity = Verbosity::Quiet;
    view
}

#[test]
fn thoughts_and_tools_keep_their_own_headers_and_toggle_independently() {
    let session = session_of(vec![assistant(
        TurnStatus::Finalized,
        vec![
            call("read", "a.rs", ToolItemStatus::Completed, "inner output"),
            thought("more work", Some(3)),
            read("broken", ToolItemStatus::Failed),
            says("done"),
        ],
    )]);
    let mut view = quiet();
    let closed = view.all(&session);
    let tools = view.open(&session, 1);
    let calls = view.all(&session);
    assert_eq!(calls[0], closed[0]);
    assert_eq!(calls[1], "▾ 2 tools called");
    assert_eq!(calls[2], "  ▸ read(a.rs)");
    assert!(calls[3].contains("read(broken)"), "{calls:?}");
    assert!(!calls.iter().any(|row| row.contains("more work")));
    let thoughts = view.open(&session, 0);
    let both = view.all(&session);
    assert_eq!(both[..2], ["▾ Thought for 3s", "  more work"]);
    assert_eq!(both[2..], calls[1..]);
    let call = view.open(&session, 3);
    let expanded = view.all(&session);
    assert_eq!(expanded[3], "  ▾ read(a.rs)");
    assert!(
        expanded.iter().any(|row| row.contains("inner output")),
        "{expanded:?}"
    );
    assert_eq!(view.target(&session, 0), Some(thoughts));
    assert_eq!(view.target(&session, 1), None);
    assert_eq!(view.target(&session, 2), Some(tools));
    assert_eq!(view.target(&session, 3), Some(call));
    assert_eq!(view.target(&session, 4), None);
    assert_eq!(view.target(&session, expanded.len() - 1), None);
    assert_eq!(view.target(&session, expanded.len()), None);
    let cached = layouts(&mut view, &session);
    assert!(all_same(&cached, &layouts(&mut view, &session)));
    Arc::make_mut(&mut view.opened).remove(&tools);
    let thoughts_only = view.all(&session);
    assert_eq!(thoughts_only[0], both[0]);
    assert_eq!(thoughts_only[2..], closed[1..]);
    Arc::make_mut(&mut view.opened).remove(&thoughts);
    assert_eq!(view.all(&session), closed);
    view.open(&session, 1);
    let reopened = view.all(&session);
    assert_eq!(reopened[0], closed[0]);
    assert_eq!(reopened[1..], expanded[2..]);
}

#[test]
fn an_open_run_shows_every_result_and_all_its_headers_fold_it() {
    let session = session_of(vec![assistant(
        TurnStatus::Finalized,
        vec![
            call("read", "a.rs", ToolItemStatus::Completed, "first result"),
            call("read", "a.rs", ToolItemStatus::Completed, "next result"),
            call("read", "b.rs", ToolItemStatus::Completed, "other result"),
        ],
    )]);
    let mut view = View::new(8);
    let folded = view.all(&session);
    assert_eq!(folded[0], "▸ read(a.rs) ×2");
    let run = view.open(&session, 0);
    let opened = view.all(&session);
    for output in ["first result", "next result"] {
        assert!(opened.iter().any(|row| row.contains(output)), "{opened:?}");
    }
    assert!(!opened.iter().any(|row| row.contains("other result")));
    let headers: Vec<_> = opened
        .iter()
        .enumerate()
        .filter(|(_, row)| row.contains("read(a.rs)"))
        .collect();
    assert_eq!(headers.len(), 2);
    for (row, label) in headers {
        assert_eq!(label, "▾ read(a.rs)");
        assert_eq!(view.target(&session, row), Some(run));
        assert_eq!(view.target(&session, row + 1), None);
    }
    assert_ne!(view.target(&session, opened.len() - 1), Some(run));
    view.verbosity = Verbosity::Verbose;
    for row in 0..view.all(&session).len() {
        assert_eq!(view.target(&session, row), None);
    }
    view.verbosity = Verbosity::Normal;
    view.opened = Arc::default();
    assert_eq!(view.all(&session), folded);
}

#[test]
fn a_card_with_nothing_more_to_draw_is_inert() {
    let session = session_of(vec![assistant(
        TurnStatus::Finalized,
        vec![call("todo", "a", ToolItemStatus::Completed, "done")],
    )]);
    let mut view = View::new(5);
    assert_eq!(view.all(&session).len(), 1);
    assert_eq!(view.target(&session, 0), None);
    view.verbosity = Verbosity::Verbose;
    assert_eq!(view.all(&session).len(), 1);
}

#[test]
fn a_run_hides_members_even_when_their_bodies_are_empty() {
    let todo = || call("todo", "a", ToolItemStatus::Completed, "done");
    let session = session_of(vec![assistant(TurnStatus::Finalized, vec![todo(), todo()])]);
    let mut view = View::new(5);
    assert!(view.all(&session)[0].contains("×2"));
    let run = view.open(&session, 0);
    assert_eq!(view.all(&session).len(), 3);
    assert_eq!(view.target(&session, 0), Some(run));
    assert_eq!(view.target(&session, 2), Some(run));
}

#[test]
fn opening_thirteen_tools_shows_thirteen_independent_calls_across_silent_thoughts() {
    let mut items = vec![thought("", Some(1))];
    for i in 0..13 {
        items.push(call(
            "read",
            "same",
            ToolItemStatus::Completed,
            &format!("result {i}."),
        ));
    }
    let session = session_of(vec![assistant(TurnStatus::Finalized, items)]);
    let mut view = quiet();
    assert_eq!(view.all(&session), ["Thought for 1s", "▸ 13 tools called"]);
    assert_eq!(view.target(&session, 0), None);
    let tools = view.open(&session, 1);
    let rows = view.all(&session);
    assert_eq!(rows.len(), 15, "{rows:?}");
    assert!(rows[2..].iter().all(|row| row.ends_with("read(same)")));
    let first = view.open(&session, 2);
    let expanded = view.all(&session);
    assert!(expanded.iter().any(|row| row.contains("result 0.")));
    assert!(!expanded.iter().any(|row| row.contains("result 1.")));
    let layout = view.cache.laid_out().unwrap();
    assert_eq!(layout.target_at(Position::Latest, 100, 1), Some(tools));
    assert_eq!(layout.target_at(Position::Latest, 100, 2), Some(first));
    assert_ne!(view.target(&session, expanded.len() - 1), Some(first));
}

#[test]
fn opening_in_one_pane_keeps_the_other_panes_rows_and_reuses_unaffected_turns() {
    let session = session_of(vec![
        answer("initial"),
        assistant(
            TurnStatus::Finalized,
            vec![read("one", ToolItemStatus::Completed)],
        ),
        answer("after"),
    ]);
    let mut root = quiet();
    let mut child = quiet();
    let closed = child.all(&session);
    let original = layouts(&mut root, &session);
    root.open(&session, 2);
    let expanded = layouts(&mut root, &session);
    assert!(Arc::ptr_eq(&original[0], &expanded[0]));
    assert!(Arc::ptr_eq(
        original.last().unwrap(),
        expanded.last().unwrap()
    ));
    assert!(
        root.all(&session)
            .iter()
            .any(|row| row.contains("read(one)"))
    );
    assert_eq!(child.all(&session), closed);
    assert!(all_same(&expanded, &layouts(&mut root, &session)));
    root.opened = Arc::new((*root.opened).clone());
    assert!(all_same(&expanded, &layouts(&mut root, &session)));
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
        ["▸ Thought for 7s", "", "▸ ⏺ Thinking… (17s)"]
    );
    let first = layouts(&mut view, &session);
    assert!(all_same(&first, &layouts(&mut view, &session)));

    view.thinking_clock_secs = Some(106);
    assert_eq!(view.all(&session).last().unwrap(), "▸ ⏺ Thinking… (18s)");
    let next = layouts(&mut view, &session);
    assert!(Arc::ptr_eq(&first[0], &next[0]));
    view.thinking_tick = 2;
    assert_eq!(
        view.all(&session).last().unwrap().trim_start(),
        "▸   Thinking… (18s)"
    );

    edit_items(&mut session, 1, |items| {
        items[1] = Arc::new(thought("finished", Some(6)));
    });
    assert_eq!(view.all(&session).last().unwrap(), "▸ Thought for 18s");
    let completed = layouts(&mut view, &session);
    view.thinking_clock_secs = Some(110);
    assert!(all_same(&completed, &layouts(&mut view, &session)));
    assert_eq!(view.all(&session).last().unwrap(), "▸ Thought for 18s");
}

#[test]
fn an_open_thought_keeps_its_text_through_pulses_and_can_finish_silently() {
    let mut session = session_of(vec![assistant(
        TurnStatus::Streaming,
        vec![
            thought("", Some(5)),
            Item::Reasoning(ReasoningItem::new(
                "βeta task",
                ReasoningItemStatus::Running,
            )),
            read("next", ToolItemStatus::Completed),
            says(&numbered("after", 10)),
        ],
    )]);
    let mut view = quiet();
    let held = view.hold(&session, "Thinking…");
    let thoughts = view.open(&session, 0);
    for tick in [0, 2] {
        view.thinking_tick = tick;
        view.assert_top(&session, held, "▾ ");
        let rows = view.all(&session);
        assert!(rows[0].contains("Thinking… (5s)"));
        assert_eq!(rows[1], "  βeta task");
        let props = view.props(&session);
        assert_eq!(
            view.cache.lay_out(props).target_at(held, 3, 0),
            Some(thoughts)
        );
    }
    edit_items(&mut session, 0, |items| {
        items[1] = Arc::new(thought("", Some(2)));
    });
    view.assert_top(&session, held, "Thought for 7s");
    assert_eq!(view.target(&session, 0), None);
    assert!(view.all(&session)[1].contains("1 tool called"));
}

#[test]
fn each_tool_remains_an_independent_target_when_identical_calls_arrive() {
    let mut session = session_of(vec![assistant(
        TurnStatus::Streaming,
        vec![call("read", "a", ToolItemStatus::Completed, "old output")],
    )]);
    let mut view = quiet();
    view.open(&session, 0);
    view.open(&session, 1);
    let initial = view.all(&session);
    edit_items(&mut session, 0, |items| {
        items.push_back(Arc::new(call(
            "read",
            "a",
            ToolItemStatus::Completed,
            "new output",
        )));
    });
    let updated = view.all(&session);
    assert_eq!(updated[0], "▾ 2 tools called");
    assert_eq!(updated[1..initial.len()], initial[1..], "{updated:?}");
    assert_eq!(updated[initial.len()..], ["  ▸ read(a)"]);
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
        "▸ Thought for 30s",
        "▸ 6 tools called",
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
            "▸ Thought",
            "",
            "⏺ here",
            "",
            "▸ 1 tool called",
            "",
            "▸ 1 tool called"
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
            "▸ 1 tool called",
            "",
            "▸ question(Which language?)",
            "",
            "▸ 1 tool called"
        ]
    );
    for mut view in [quiet(), View::new(8)] {
        let closed = view.all(&session);
        let question = view.open(&session, 2);
        let opened = view.all(&session);
        assert_eq!(opened[..2], closed[..2]);
        assert_eq!(opened[2], "▾ question(Which language?)");
        assert!(
            opened.iter().any(|row| row.contains("Answer: Rust")),
            "{opened:?}"
        );
        assert!(opened.ends_with(&closed[3..]));
        assert_eq!(view.target(&session, 2), Some(question));
        Arc::make_mut(&mut view.opened).remove(&question);
        assert_eq!(view.all(&session), closed);
    }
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
