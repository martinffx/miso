use super::*;
use crate::agent::types::{apply_certain_decider, apply_decider};

fn first_span_style(line: &Line<'static>) -> ratatui::style::Style {
    line.spans
        .first()
        .map(|span| span.style)
        .unwrap_or_default()
}

#[test]
fn streaming_text_tick_updates_activity_without_replanning_projection() {
    let terminal = FakeTerminal {
        width: 80,
        last_height: 24,
        ..FakeTerminal::default()
    };
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("partial", TurnStatus::Streaming));
    let clock = FakeClock::new();
    let mut model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme())
            .with_clock(clock.clock())
            .with_terminal(terminal),
    )
    .unwrap();

    model.publish(session);
    let live_text_before = live_text(&mut model);
    let committed_before = model.ui.borrow().live_tail().committed_line_cursor;
    model.prepare_frame();
    let rendered_before = model.ui.borrow().live_tail().rendered;

    clock.advance(Duration::from_millis(250));
    model.begin_frame();
    model.prepare_frame();

    assert!(
        Arc::ptr_eq(&rendered_before, &model.ui.borrow().live_tail().rendered),
        "a tick with streaming text keeps the plan"
    );
    assert_eq!(activity_text(&model), "⠙ working...");
    assert_eq!(live_text(&mut model), live_text_before);
    assert_eq!(
        model.ui.borrow().live_tail().committed_line_cursor,
        committed_before
    );
}

#[test]
fn running_thinking_replans_the_projection_on_every_phase() {
    let terminal = FakeTerminal {
        width: 80,
        last_height: 24,
        ..FakeTerminal::default()
    };
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Streaming,
        vec![Item::Reasoning(ReasoningItem::new(
            "checking files",
            ReasoningItemStatus::Running,
        ))],
    ));
    let clock = FakeClock::new();
    let mut model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme())
            .with_clock(clock.clock())
            .with_terminal(terminal),
    )
    .unwrap();

    model.publish(session);
    model.prepare_frame();
    let mut previous = model.ui.borrow().live_tail().rendered;

    for _ in 0..3 {
        clock.advance(Duration::from_millis(250));
        model.begin_frame();
        model.prepare_frame();
        assert!(
            !Arc::ptr_eq(&previous, &model.ui.borrow().live_tail().rendered),
            "a phase while reasoning runs replans"
        );
        previous = model.ui.borrow().live_tail().rendered;
    }
    assert!(live_text(&mut model).contains("checking files"));
}

#[test]
fn the_phase_replans_only_while_the_published_turns_have_running_reasoning() {
    let reasoning = |status| {
        assistant_turn_with_items(
            TurnStatus::Streaming,
            vec![Item::Reasoning(ReasoningItem::new(
                "checking files",
                status,
            ))],
        )
    };
    let clock = FakeClock::new();
    let mut model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme())
            .with_clock(clock.clock())
            .with_terminal(FakeTerminal {
                width: 80,
                last_height: 24,
                ..FakeTerminal::default()
            }),
    )
    .unwrap();
    let plan = |model: &Runtime<FakeTerminal>| model.ui.borrow().live_tail().rendered;
    // Whether the next 250 ms phase replans the Stream Section.
    let phase_replans = |model: &mut Runtime<FakeTerminal>| {
        let before = plan(model);
        clock.advance(Duration::from_millis(250));
        model.begin_frame();
        model.prepare_frame();
        !Arc::ptr_eq(&before, &plan(model))
    };

    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(reasoning(ReasoningItemStatus::Completed));
    model.publish(session.clone());
    model.prepare_frame();
    assert!(!phase_replans(&mut model), "finished reasoning is still");
    assert!(!phase_replans(&mut model), "finished reasoning is still");

    // The same number of turns, but the reasoning now runs.
    session.turns_mut_for_test().pop();
    session
        .turns_mut_for_test()
        .push(reasoning(ReasoningItemStatus::Running));
    model.publish(session.clone());
    model.prepare_frame();
    assert!(phase_replans(&mut model), "running reasoning animates");
    assert!(phase_replans(&mut model), "running reasoning animates");

    // And it finishes again.
    session.turns_mut_for_test().pop();
    session
        .turns_mut_for_test()
        .push(reasoning(ReasoningItemStatus::Completed));
    model.publish(session);
    model.prepare_frame();
    assert!(!phase_replans(&mut model), "finished reasoning is still");
    assert!(!phase_replans(&mut model), "finished reasoning is still");
}

#[test]
fn a_reasoning_turn_replans_the_stream_at_most_four_times_a_second() {
    let terminal = FakeTerminal {
        width: 80,
        last_height: 24,
        ..FakeTerminal::default()
    };
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Streaming,
        vec![Item::Reasoning(ReasoningItem::new(
            "checking files",
            ReasoningItemStatus::Running,
        ))],
    ));
    let clock = FakeClock::new();
    let mut model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme())
            .with_clock(clock.clock())
            .with_terminal(terminal),
    )
    .unwrap();
    model.publish(session);
    model.prepare_frame();

    // A second of frames at the 16 ms frame clock (62 x 16 ms = 992 ms).
    let mut plans = vec![Arc::as_ptr(&model.ui.borrow().live_tail().rendered)];
    for _ in 0..62 {
        clock.advance(Duration::from_millis(16));
        model.begin_frame();
        model.prepare_frame();
        let plan = Arc::as_ptr(&model.ui.borrow().live_tail().rendered);
        if plans.last() != Some(&plan) {
            plans.push(plan);
        }
    }

    assert_eq!(plans.len() - 1, 3, "992 ms crosses three 250 ms phases");
}

#[test]
fn flush_stable_uncommitted_lines_use_same_projection_params_as_live_render() {
    let theme = crate::ui::theme::dracula_theme();
    let terminal = FakeTerminal {
        width: 10,
        last_height: 24,
        ..FakeTerminal::default()
    };
    let mut session = Session::default();
    session.turns_mut_for_test().push(user_turn("hello"));
    let mut model =
        Runtime::new_test(RuntimeOpts::test(theme.clone()).with_terminal(terminal)).unwrap();

    model.publish(session);
    model.restore_terminal().unwrap();

    let terminal = model.terminal.as_ref().unwrap();
    assert_eq!(terminal.inserted.len(), 1);
    assert_eq!(line_texts(&terminal.inserted[0]), ["> hello   "]);
    assert_eq!(terminal.inserted[0][0].style, theme.user_block);
    assert_eq!(
        first_span_style(&terminal.inserted[0][0]),
        theme.user_block_text
    );
}

#[test]
fn representative_session_history_matches_previously_streamed_stable_lines() {
    let theme = crate::ui::theme::dracula_theme();
    let terminal = FakeTerminal {
        width: 60,
        last_height: 24,
        fail_insert: true,
        ..FakeTerminal::default()
    };
    let mut session = Session::default();
    session.turns_mut_for_test().push(user_turn(
        "Fix the failing auth tests and explain what changed.",
    ));
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Finalized,
        vec![
            Item::Reasoning(ReasoningItem::new(
                "inspect session guards\ncheck middleware\ntrace optional auth\nreview route wiring\ncompare test expectations\nconfirm failure mode\nplan fix",
                ReasoningItemStatus::Completed,
            )),
            Item::Tool(ToolItem::fixture(
                "bash",
                "pnpm test auth",
                ToolItemStatus::Failed,
                Some(crate::agent::types::fixture_tool_result(
                    ToolItemStatus::Failed,
                    "FAIL tests/auth/session.test.ts\nExpected status 200\nReceived 401\nroute rejects early\noptional auth skipped\nstack trace line".to_string(),
                )),
            )),
            Item::Tool(ToolItem::fixture(
                "apply_patch",
                "session guard",
                ToolItemStatus::Completed,
                Some(crate::agent::types::fixture_tool_result(
                    ToolItemStatus::Completed,
                    "- reject before optional auth\n+ allow optional auth routes\n context line".to_string(),
                )),
            )),
            Item::Response(ResponseItem::for_test("Fixed. Optional-session routes no longer reject requests before checking auth.")),
        ],
    ));
    let mut model =
        Runtime::new_test(RuntimeOpts::test(theme.clone()).with_terminal(terminal)).unwrap();

    model.publish(session.clone());
    let streamed_stable_lines =
        line_texts(&render_session_lines_with_style(&session, &theme, 60).to_vec());

    model.terminal.as_mut().unwrap().fail_insert = false;
    model.restore_terminal().unwrap();

    let terminal = model.terminal.as_ref().unwrap();
    assert_eq!(terminal.inserted.len(), 1);
    assert_eq!(line_texts(&terminal.inserted[0]), streamed_stable_lines);
}

#[test]
fn composer_changed_replans_latest_session_without_new_snapshot() {
    let terminal = FakeTerminal {
        last_height: 8,
        fail_insert: true,
        ..FakeTerminal::default()
    };
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn(
        "one\ntwo\nthree\nfour\nfive",
        TurnStatus::Finalized,
    ));
    let mut model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
    )
    .unwrap();

    model.publish(session);
    assert_eq!(model.ui.borrow().live_tail().committed_line_cursor, 0);

    model.terminal.as_mut().unwrap().fail_insert = false;

    model.composer_store.borrow_mut().edit("a\nb\nc\nd", 0);
    model.prepare_frame();

    assert_eq!(model.ui.borrow().live_tail().committed_line_cursor, 5);
    let terminal = model.terminal.as_ref().unwrap();
    assert_eq!(terminal.inserted.len(), 1);
    assert_eq!(terminal.inserted[0].len(), 5);
}

#[test]
fn composer_changed_does_not_commit_streaming_partial_tail() {
    let terminal = FakeTerminal {
        last_height: 5,
        ..FakeTerminal::default()
    };
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("stable\npartial", TurnStatus::Streaming));
    let mut model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
    )
    .unwrap();

    model.publish(session);
    model.composer_store.borrow_mut().edit("a\nb\nc", 0);

    assert_eq!(model.ui.borrow().live_tail().committed_line_cursor, 1);
    assert_eq!(normalize_rendered_text(&live_text(&mut model)), "  partial");
}

#[test]
fn restore_flushes_stable_uncommitted_lines() {
    let terminal = FakeTerminal {
        fail_insert: true,
        last_height: 8,
        ..FakeTerminal::default()
    };
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("one\ntwo", TurnStatus::Finalized));
    let mut model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
    )
    .unwrap();

    model.publish(session);
    model.terminal.as_mut().unwrap().fail_insert = false;

    model.restore_terminal().unwrap();

    let terminal = model.terminal.as_ref().unwrap();
    assert_eq!(terminal.inserted.len(), 1);
    assert_eq!(terminal.inserted[0].len(), 2);
    assert!(terminal.restored);
}

#[test]
fn restore_does_not_flush_unstable_streaming_partial() {
    let terminal = FakeTerminal {
        fail_insert: true,
        last_height: 8,
        ..FakeTerminal::default()
    };
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("stable\npartial", TurnStatus::Streaming));
    let mut model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
    )
    .unwrap();

    model.publish(session);
    model.terminal.as_mut().unwrap().fail_insert = false;

    model.restore_terminal().unwrap();

    let terminal = model.terminal.as_ref().unwrap();
    assert_eq!(terminal.inserted.len(), 1);
    assert_eq!(terminal.inserted[0].len(), 1);
    assert_eq!(
        terminal.inserted[0]
            .iter()
            .map(|line| line.to_string().trim_end().to_string())
            .collect::<Vec<_>>(),
        vec!["⏺ stable".to_string()]
    );
}

#[test]
fn interrupted_session_snapshot_sets_interrupted_status() {
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("partial", TurnStatus::Interrupted));
    let mut model =
        Runtime::<RealmTerminal>::new_test(RuntimeOpts::test(crate::ui::theme::default_theme()))
            .unwrap();

    model.publish(session);

    assert_eq!(model.turn_summary(), TurnSummary::Interrupted);
    assert_eq!(activity_text(&model), "interrupted");
}

#[test]
fn pending_user_turn_snapshot_keeps_loader_visible_before_provider_start() {
    let mut session = Session::default();
    apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("hello"))
    })
    .unwrap();

    let mut model =
        Runtime::<RealmTerminal>::new_test(RuntimeOpts::test(crate::ui::theme::default_theme()))
            .unwrap();

    model.publish(session);

    assert_eq!(model.turn_summary(), TurnSummary::Streaming);
    assert_eq!(activity_text(&model), "⠋ working...");
}

#[test]
fn submitting_user_turn_snapshot_keeps_loader_visible_before_provider_start() {
    let mut session = Session::default();
    let turn_id = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("hello"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.mark_user_turn_ready(turn_id)).unwrap();
    apply_certain_decider(&mut session, |s| s.select_ready_user_turns());

    let mut model =
        Runtime::<RealmTerminal>::new_test(RuntimeOpts::test(crate::ui::theme::default_theme()))
            .unwrap();

    model.publish(session);

    assert_eq!(model.turn_summary(), TurnSummary::Streaming);
    assert_eq!(activity_text(&model), "⠋ working...");
}

#[test]
fn awaiting_tool_response_snapshot_sets_active_waiting_status() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn(
        "assistant asks",
        TurnStatus::AwaitingToolResponse,
    ));
    let mut model =
        Runtime::<RealmTerminal>::new_test(RuntimeOpts::test(crate::ui::theme::default_theme()))
            .unwrap();

    model.publish(session);

    assert_eq!(model.turn_summary(), TurnSummary::AwaitingToolResponse);
    assert_eq!(activity_text(&model), "awaiting tool response");
}
