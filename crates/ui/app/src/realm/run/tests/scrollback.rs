use super::*;
use tuirealm::event::{Key, KeyModifiers};

#[test]
fn quiet_commits_the_same_rows_as_normal_in_scrollback() {
    let mut root = session_with_tool(&Session::new(), "shell", uuid::Uuid::new_v4(), false);
    root.turns_mut_for_test()
        .push(assistant_turn("finished", TurnStatus::Finalized));
    let render = |level| {
        let mut harness =
            UiHarness::build_with(FakeTerminal::default(), frozen_clock(), |mut opts| {
                opts.selection_metadata.display_mode = miso_ui_store::ui::DisplayMode::Scrollback;
                opts.selection_metadata.verbosity = level;
                opts
            });
        harness.root(root.clone());
        harness.model.draw();
        let history = inserted_text(&harness.model);
        harness.key_with_modifiers(Key::Char('o'), KeyModifiers::CONTROL);
        harness.model.draw();
        assert_eq!(inserted_text(&harness.model), history);
        history
    };
    let normal = render(Verbosity::Normal);
    assert!(normal.contains("shell(printf hello)"), "{normal}");
    assert!(!normal.contains("final"), "{normal}");
    assert_eq!(render(Verbosity::Quiet), normal);
}

#[test]
fn a_child_only_publish_inserts_nothing_and_leaves_the_root_frame_unchanged() {
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(24),
        ..Default::default()
    });
    let mut root = Session::default();
    root.turns_mut_for_test()
        .push(assistant_turn("Root answer", TurnStatus::Finalized));
    let root_id = harness.root(root.clone());
    let child_id = harness.child(root_id, viewport_child(&root, "Reviewer"));
    let inserted_before = inserted_text(&harness.model);
    let rendered_before = harness.model.stream.borrow().live_tail().rendered;
    let live_before = live_text(&mut harness.model);

    harness.model.child_says(child_id, "child output");

    assert_eq!(inserted_text(&harness.model), inserted_before);
    assert!(Arc::ptr_eq(
        &rendered_before,
        &harness.model.stream.borrow().live_tail().rendered
    ));
    assert_eq!(live_text(&mut harness.model), live_before);
}

/// The tail the Stream Component holds for the section and the area the frame gives it now. A
/// tail cut again is a new `Arc`.
fn stream_tail(model: &mut Runtime<FakeTerminal>) -> Arc<[Line<'static>]> {
    let (width, height) = model.terminal.as_ref().unwrap().size().unwrap();
    let height = model.layout_at(width, height).stream_height;
    model
        .component_mut::<Stream>(Id::Stream)
        .unwrap()
        .tail(height)
}

#[test]
fn a_child_only_publish_does_not_re_plan_or_re_cut_the_root_stream_section() {
    let mut model = test_model();
    let mut root = Session::new();
    root.turns_mut_for_test()
        .push(assistant_turn("Root answer", TurnStatus::Finalized));
    root.turns_mut_for_test()
        .push(assistant_turn("typing", TurnStatus::Streaming));
    model.publish(root.clone());
    let child = viewport_child(&root, "general");
    model.publish_child(child.clone());
    let before = frame_text(&mut model);
    let rendered = model.stream.borrow().live_tail().rendered;
    let tail = stream_tail(&mut model);

    model.child_says(child.id(), "distinctive marker text");
    let after = frame_text(&mut model);

    assert!(after.contains("distinctive marker text"), "{after}");
    assert!(Arc::ptr_eq(
        &rendered,
        &model.stream.borrow().live_tail().rendered
    ));
    assert!(
        Arc::ptr_eq(&stream_tail(&mut model), &tail),
        "the root tail is not cut again"
    );
    let stream_rows = |frame: &str| frame.lines().take(3).map(str::to_owned).collect::<Vec<_>>();
    assert_eq!(stream_rows(&before), stream_rows(&after));
}

#[test]
fn scrollback_receives_each_stable_line_once_across_resize_theme_change_and_the_inspector() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        width: 60,
        screen_height: Some(24),
        ..Default::default()
    });
    let mut root = Session::new();
    root.turns_mut_for_test().push(assistant_turn(
        "STABLEONE alpha beta gamma delta epsilon zeta eta theta iota kappa lambda",
        TurnStatus::Finalized,
    ));
    root.turns_mut_for_test().push(assistant_turn(
        "STABLETWO alpha beta gamma delta epsilon zeta eta theta iota kappa\nSTABLETHREE alpha beta gamma delta epsilon zeta\npartial",
        TurnStatus::Streaming,
    ));
    let root_id = harness.root(root.clone());
    harness.child(root_id, viewport_child(&root, "Reviewer"));

    let mut inserted = inserted_text(&harness.model);
    // History only grows: each step must leave the earlier lines as they were.
    let mut check = |harness: &UiHarness| {
        let now = inserted_text(&harness.model);
        assert!(now.starts_with(&inserted), "{inserted:?} then {now:?}");
        for marker in ["STABLEONE", "STABLETWO", "STABLETHREE"] {
            assert!(now.matches(marker).count() <= 1, "{marker}: {now}");
        }
        inserted = now;
    };
    harness.model.terminal.as_mut().unwrap().width = 25;
    harness.frame();
    check(&harness);
    harness.model.apply_theme("catppuccin");
    harness.frame();
    check(&harness);
    harness.open_picker(PickerKind::Agents);
    harness.key(Key::Enter);
    assert_eq!(harness.focus(), Some(Id::Composer));
    harness.model.terminal.as_mut().unwrap().width = 40;
    harness.frame();
    harness.key(Key::Esc);
    harness.frame();
    check(&harness);
    publish_unrelated_change(&mut harness.model);
    harness.frame();
    check(&harness);
    harness.model.terminal.as_mut().unwrap().width = 70;
    harness.frame();
    check(&harness);
    publish_unrelated_change(&mut harness.model);
    harness.frame();
    check(&harness);

    let history = inserted_text(&harness.model);
    for marker in ["STABLEONE", "STABLETWO", "STABLETHREE"] {
        assert_eq!(history.matches(marker).count(), 1, "{marker}: {history}");
    }
    assert_eq!(history.matches("partial").count(), 0, "{history}");
}

#[test]
fn stable_lines_are_inserted_once_over_many_publishes() {
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(24),
        ..Default::default()
    });
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("first", TurnStatus::Finalized));
    harness.root(session.clone());
    for _ in 0..5 {
        harness.root(session.clone());
        publish_unrelated_change(&mut harness.model);
        harness.frame();
    }
    session
        .turns_mut_for_test()
        .push(assistant_turn("second", TurnStatus::Finalized));
    for _ in 0..5 {
        harness.root(session.clone());
        publish_unrelated_change(&mut harness.model);
        harness.frame();
    }

    let history = inserted_text(&harness.model);
    assert_eq!(history.matches("first").count(), 1, "{history}");
    assert_eq!(history.matches("second").count(), 1, "{history}");
}

#[test]
fn a_theme_change_re_renders_the_stream_section_without_committing_it_again() {
    let mut model = Runtime::new_test(
        RuntimeOpts::test(miso_core::config::ThemeName::Default)
            .with_terminal(FakeTerminal::default()),
    )
    .unwrap();
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("done", TurnStatus::Finalized));
    session
        .turns_mut_for_test()
        .push(assistant_turn("typing", TurnStatus::Streaming));
    model.publish(session);
    let inserted_before = inserted_text(&model);
    let rendered_before = model.stream.borrow().live_tail().rendered;
    assert!(inserted_before.contains("done"));

    model.apply_theme("catppuccin");
    model.draw();

    assert!(!Arc::ptr_eq(
        &rendered_before,
        &model.stream.borrow().live_tail().rendered
    ));
    assert_eq!(inserted_text(&model), inserted_before);
}

#[test]
fn view_does_not_replan_the_stream_section() {
    let mut model = Runtime::new_test(
        RuntimeOpts::test(miso_core::config::ThemeName::Default)
            .with_terminal(FakeTerminal::default()),
    )
    .unwrap();
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("hello", TurnStatus::Streaming));
    model.publish(session);
    let rendered = model.stream.borrow().live_tail().rendered;

    model.terminal.as_mut().unwrap().width = 30;
    model.read_terminal_size();
    model.view().unwrap();
    assert!(Arc::ptr_eq(
        &rendered,
        &model.stream.borrow().live_tail().rendered
    ));

    model.prepare_frame();
    assert!(!Arc::ptr_eq(
        &rendered,
        &model.stream.borrow().live_tail().rendered
    ));
}
