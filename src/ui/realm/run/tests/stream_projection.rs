use super::*;
use crate::agent::types::{apply_certain_decider, apply_decider};

#[test]
fn streaming_snapshot_updates_live_projection_without_committed_history() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(user_turn("hello"));
    session
        .turns_mut_for_test()
        .push(assistant_turn("partial", TurnStatus::Streaming));
    let mut model =
        Runtime::<RealmTerminal>::new_test(RuntimeOpts::test(crate::ui::theme::default_theme()))
            .unwrap();

    model.publish(session);

    assert_eq!(model.ui.borrow().live_tail().committed_line_cursor, 1);
    assert_eq!(
        normalize_rendered_text(&live_text(&mut model)),
        "\n⏺ partial"
    );
}

#[test]
fn streaming_snapshot_renders_thinking_items_in_live_projection() {
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn_with_thinking(
            "I think",
            "answer",
            TurnStatus::Streaming,
        ));
    let mut model =
        Runtime::<RealmTerminal>::new_test(RuntimeOpts::test(crate::ui::theme::default_theme()))
            .unwrap();

    model.publish(session);

    assert_eq!(live_text(&mut model), "⏺ Thought: I think\n\n⏺ answer");
}

#[test]
fn streaming_snapshot_sanitizes_live_projection() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn(
        "safe\u{1b}[31munsafe",
        TurnStatus::Streaming,
    ));
    let mut model =
        Runtime::<RealmTerminal>::new_test(RuntimeOpts::test(crate::ui::theme::default_theme()))
            .unwrap();

    model.publish(session);

    assert_eq!(
        normalize_rendered_text(&live_text(&mut model)),
        "⏺ safeunsafe"
    );
}

#[test]
fn finalized_assistant_snapshot_without_terminal_commits_stable_projection() {
    let mut session = Session::default();
    session.turns_mut_for_test().push(user_turn("hello"));
    session
        .turns_mut_for_test()
        .push(assistant_turn("hi\nthere", TurnStatus::Finalized));
    let mut model =
        Runtime::<RealmTerminal>::new_test(RuntimeOpts::test(crate::ui::theme::default_theme()))
            .unwrap();

    model.publish(session);

    assert_eq!(model.ui.borrow().live_tail().committed_line_cursor, 4);
    assert_eq!(live_text(&mut model), "");
}

#[test]
fn finalized_snapshot_commits_history_through_terminal() {
    let terminal = FakeTerminal::default();
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("hi\nthere", TurnStatus::Finalized));
    let mut model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
    )
    .unwrap();

    model.publish(session);

    let terminal = model.terminal.as_ref().unwrap();
    assert_eq!(terminal.inserted.len(), 1);
    assert_eq!(terminal.inserted[0].len(), 2);
    assert_eq!(model.ui.borrow().live_tail().committed_line_cursor, 2);
}

#[test]
fn new_session_snapshot_resets_stale_committed_cursor_state() {
    let mut old_session = Session::default();
    old_session
        .turns_mut_for_test()
        .push(assistant_turn("old", TurnStatus::Finalized));
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("fresh", TurnStatus::Finalized));
    let mut model =
        Runtime::<RealmTerminal>::new_test(RuntimeOpts::test(crate::ui::theme::default_theme()))
            .unwrap();

    model.publish(old_session);
    model.ui.borrow_mut().set_committed_line_cursor_for_test(5);

    model.publish(session);

    assert_eq!(model.ui.borrow().live_tail().committed_line_cursor, 1);
    assert_eq!(live_text(&mut model), "");
}

#[test]
fn empty_new_session_clears_previous_stream_content() {
    let mut old_session = Session::default();
    old_session
        .turns_mut_for_test()
        .push(assistant_turn("old", TurnStatus::Finalized));
    let new_session = Session::default();
    let mut model =
        Runtime::<RealmTerminal>::new_test(RuntimeOpts::test(crate::ui::theme::default_theme()))
            .unwrap();

    model.publish(old_session);
    model.publish(new_session);

    assert_eq!(model.ui.borrow().live_tail().committed_line_cursor, 0);
    assert_eq!(live_text(&mut model), "");
}

#[test]
fn waiting_input_grows_scrolls_and_shrinks_the_rendered_viewport() {
    let terminal = FakeTerminal {
        screen_height: Some(12),
        ..FakeTerminal::default()
    };
    let mut model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
    )
    .unwrap();
    let mut session = Session::default();
    session.turns_mut_for_test().push(user_turn("ok"));
    session
        .turns_mut_for_test()
        .push(assistant_turn("Ready when you are.", TurnStatus::Finalized));
    model.publish(session.clone());
    model.draw();
    let minimum = model.terminal.as_ref().unwrap().last_height;
    let committed = model.ui.borrow().live_tail().committed_line_cursor;
    let id = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("k"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.mark_user_turn_ready(id)).unwrap();
    apply_certain_decider(&mut session, |s| s.select_ready_user_turns());
    model.publish(session.clone());
    model.draw();
    let terminal = model.terminal.as_ref().unwrap();
    assert!(terminal.last_height > minimum);
    assert!(
        terminal
            .buffer
            .as_ref()
            .unwrap()
            .content()
            .chunks(80)
            .any(|row| row
                .iter()
                .map(|cell| cell.symbol())
                .collect::<String>()
                .contains("> k"))
    );
    assert_eq!(
        model.ui.borrow().live_tail().committed_line_cursor,
        committed
    );

    let mut turns = session.turns_mut_for_test();
    let Turn::User(user) = turns.last_mut().unwrap() else {
        unreachable!()
    };
    std::sync::Arc::make_mut(&mut user.items_mut_for_test()[0]).set_text_for_test(
        (0..20)
            .map(|n| format!("line {n}"))
            .collect::<Vec<_>>()
            .join("\n"),
    );
    model.publish(session.clone());
    model.draw();
    let terminal = model.terminal.as_ref().unwrap();
    assert_eq!(terminal.last_height, 12);
    assert!(
        terminal
            .buffer
            .as_ref()
            .unwrap()
            .content()
            .chunks(80)
            .any(|row| row
                .iter()
                .map(|cell| cell.symbol())
                .collect::<String>()
                .contains("> line 19"))
    );
    assert_eq!(
        model.ui.borrow().live_tail().committed_line_cursor,
        committed
    );

    apply_decider(&mut session, |s| s.mark_submitting_user_turns_done(&[id])).unwrap();
    model.publish(session);
    model.draw();
    let terminal = model.terminal.as_ref().unwrap();
    assert_eq!(terminal.last_height, minimum);
    let history: Vec<_> = terminal
        .inserted
        .iter()
        .flatten()
        .map(ToString::to_string)
        .collect();
    for n in 0..20 {
        assert_eq!(
            history
                .iter()
                .filter(|line| line.trim() == format!("> line {n}"))
                .count(),
            1
        );
    }
}

#[test]
fn waiting_viewport_reflows_on_resize_and_reserves_controls_until_rejection() {
    let terminal = FakeTerminal {
        screen_height: Some(24),
        width: 40,
        ..FakeTerminal::default()
    };
    let mut model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
    )
    .unwrap();
    let mut session = Session::default();
    session.turns_mut_for_test().push(user_turn("ok"));
    let id = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new(
            "a long message that must wrap across several rows in a narrow terminal\nlast",
        ))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.start_user_turn_materialization(id)).unwrap();
    model.publish(session.clone());
    model.draw();
    let wide_height = model.terminal.as_ref().unwrap().last_height;
    model.terminal.as_mut().unwrap().width = 20;
    model.draw();
    assert!(model.terminal.as_ref().unwrap().last_height > wide_height);
    assert!(live_text(&mut model).contains("> last"));

    model.terminal.as_mut().unwrap().screen_height = Some(12);
    set_composer_lines(&mut model, 3);
    open_picker(&mut model, PickerKind::Help);
    model.draw();
    assert_eq!(model.terminal.as_ref().unwrap().last_height, 12);
    assert!(live_text(&mut model).contains("> last"));
    assert!(activity_text(&model).contains("Reading files"));
    assert_eq!(model.ui.borrow().live_tail().committed_line_cursor, 1);

    model.close_picker();
    set_composer_lines(&mut model, 1);
    apply_decider(&mut session, |s| s.reject_user_turn(id)).unwrap();
    model.publish(session);
    model.draw();
    assert!(model.terminal.as_ref().unwrap().last_height < 12);
    assert!(live_text(&mut model).is_empty());
    assert_eq!(model.ui.borrow().live_tail().committed_line_cursor, 1);
    let history: Vec<_> = model
        .terminal
        .as_ref()
        .unwrap()
        .inserted
        .iter()
        .flatten()
        .map(ToString::to_string)
        .collect();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].trim(), "> ok");
}

#[test]
fn finalized_snapshot_does_not_advance_commit_when_terminal_insert_fails() {
    let terminal = FakeTerminal {
        fail_insert: true,
        screen_height: Some(12),
        ..FakeTerminal::default()
    };
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("hi", TurnStatus::Finalized));
    let mut model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
    )
    .unwrap();

    model.publish(session);

    assert_eq!(model.ui.borrow().live_tail().committed_line_cursor, 0);
    assert_eq!(normalize_rendered_text(&live_text(&mut model)), "⏺ hi");
    model.draw();
    assert_eq!(model.ui.borrow().live_tail().committed_line_cursor, 0);
    model.terminal.as_mut().unwrap().fail_insert = false;
    model.draw();
    model.draw();
    assert_eq!(model.terminal.as_ref().unwrap().inserted.len(), 1);
    assert_eq!(model.ui.borrow().live_tail().committed_line_cursor, 1);
}

#[test]
fn snapshot_handling_uses_terminal_width_for_stream_lines() {
    let terminal = FakeTerminal {
        width: 10,
        last_height: 24,
        ..FakeTerminal::default()
    };
    let mut session = Session::default();
    session.turns_mut_for_test().push(user_turn("hello"));
    let mut model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
    )
    .unwrap();

    model.publish(session);

    assert_eq!(live_text(&mut model), "");
}
