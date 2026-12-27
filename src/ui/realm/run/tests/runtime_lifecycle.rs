use super::*;

#[test]
fn validation_app_mounts_initial_components() {
    let app = Runtime::<RealmTerminal>::validation_app().unwrap();

    assert!(app.mounted(&Id::Composer));
    assert!(app.mounted(&Id::GlobalEvents));
    assert_eq!(app.focus(), Some(&Id::Composer));
}

#[test]
fn run_restores_terminal_when_initial_view_fails() {
    let terminal = FakeTerminal {
        fail_draw: true,
        ..FakeTerminal::default()
    };
    let mut model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::components::theme::default_theme()).with_terminal(terminal),
    )
    .unwrap();

    let result = model.run();

    assert!(result.is_err());
    assert!(model.terminal.as_ref().unwrap().restored);
}

#[test]
fn restore_terminal_restores_even_when_leaving_inspection_fails() {
    let terminal = FakeTerminal {
        fail_inspection: true,
        ..FakeTerminal::default()
    };
    let mut model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::components::theme::default_theme()).with_terminal(terminal),
    )
    .unwrap();

    let error = model.restore_terminal().unwrap_err();

    assert_eq!(error.to_string(), "inspection failed");
    assert!(model.terminal.as_ref().unwrap().restored);
}

#[test]
fn startup_banner_is_inserted_once_before_first_view() {
    let terminal = FakeTerminal {
        last_height: 24,
        ..FakeTerminal::default()
    };
    let mut model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::components::theme::default_theme()).with_terminal(terminal),
    )
    .unwrap();

    model.insert_startup_banner_once();
    model.insert_startup_banner_once();

    let terminal = model.terminal.as_ref().unwrap();
    assert_eq!(terminal.inserted.len(), 1);
    let inserted = line_texts(&terminal.inserted[0]);
    assert_eq!(inserted[0], "");
    assert!(inserted[1].contains(concat!("version: ", env!("CARGO_PKG_VERSION"))));
    assert!(
        inserted
            .iter()
            .any(|line| line.contains("run unsandboxed with full OS authority"))
    );
    assert!(inserted[2].contains("provider: openai_oauth"));
    assert!(inserted[4].contains("cwd: ."));
    assert!(inserted[5].contains("theme: default"));
    assert_eq!(inserted.last().cloned(), Some(String::new()));
}

#[test]
fn current_theme_name_tracks_configured_theme() {
    let model = Runtime::<RealmTerminal>::new_test(RuntimeOpts {
        clock: system_clock(),
        selection_metadata: StartupSelectionMetadata {
            skills: Arc::default(),
            current_theme: "dracula".to_string(),
            ..StartupSelectionMetadata::default()
        },
        ..RuntimeOpts::test(crate::ui::components::theme::dracula_theme())
    })
    .unwrap();

    assert_eq!(model.ui.borrow().select(|ui| ui.theme.as_str()), "dracula");
}

#[test]
fn status_changes_on_submit_snapshot_interrupt_and_error() {
    let mut model = Runtime::<RealmTerminal>::new_test(RuntimeOpts::test(
        crate::ui::components::theme::default_theme(),
    ))
    .unwrap();

    model.submit_composer("hello".to_string());
    assert_eq!(activity_text(&model), "⠋ working...");
    assert_no_exception_in_status_bar(&model);

    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("done", TurnStatus::Finalized));
    model.publish(session);
    assert_no_exception_in_status_bar(&model);

    model.write_turn(TurnSummary::Streaming);
    ctrl_c(&mut model);
    assert_eq!(activity_text(&model), "interrupted");
    assert!(model.activity_row_props().visible());
    assert_no_exception_in_status_bar(&model);

    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other(
                "boom".to_string(),
            ))
    });
    assert_eq!(activity_text(&model), "error: boom");
    assert!(model.activity_row_props().visible());
    assert_no_exception_in_status_bar(&model);
}

#[test]
fn activity_row_hides_after_the_next_submit() {
    let mut model = Runtime::<RealmTerminal>::new_test(RuntimeOpts::test(
        crate::ui::components::theme::default_theme(),
    ))
    .unwrap();
    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other(
                "boom".to_string(),
            ))
    });
    assert_eq!(activity_text(&model), "error: boom");

    model.submit_composer("again".to_string());

    assert_eq!(activity_text(&model), "⠋ working...");
    assert!(!activity_text(&model).contains("error"));
}

#[test]
fn activity_text_spins_while_streaming() {
    let clock = FakeClock::new();
    let mut model = Runtime::<RealmTerminal>::new_test(
        RuntimeOpts::test(crate::ui::components::theme::default_theme()).with_clock(clock.clock()),
    )
    .unwrap();
    model.submit_composer("hello".to_string());
    let first = activity_text(&model);

    clock.advance(Duration::from_millis(249));
    model.begin_frame();
    let inside = activity_text(&model);
    clock.advance(Duration::from_millis(1));
    model.begin_frame();
    let second = activity_text(&model);

    assert_eq!(first, "⠋ working...");
    assert_eq!(inside, "⠋ working...");
    assert_eq!(second, "⠙ working...");
}

#[test]
fn a_root_with_turns_is_resumable_on_exit() {
    let mut harness = UiHarness::new();
    let mut session = Session::default();
    session.turns_mut_for_test().push(user_turn("hello"));
    let id = harness.root(session);

    let resumable = harness.model.resumable_session();
    assert_eq!(resumable.map(|session| session.id), Some(id));
}

#[test]
fn a_root_without_turns_is_not_resumable_on_exit() {
    let mut harness = UiHarness::new();
    harness.root(Session::default());

    assert_eq!(harness.model.resumable_session(), None);
}

#[test]
fn startup_keymap_reaches_the_ui_store() {
    let table: toml::Table = r#"leader = "ctrl+y""#.parse().unwrap();
    let custom = Arc::new(crate::keymap::Keymap::parse(Some(&table)).unwrap());
    let model = Runtime::<RealmTerminal>::new_test(RuntimeOpts {
        clock: system_clock(),
        selection_metadata: StartupSelectionMetadata {
            keymap: custom.clone(),
            ..StartupSelectionMetadata::default()
        },
        ..RuntimeOpts::test(crate::ui::components::theme::default_theme())
    })
    .unwrap();

    assert_eq!(
        model.ui.borrow().select(crate::ui::store::ui::keymap),
        custom
    );
}
