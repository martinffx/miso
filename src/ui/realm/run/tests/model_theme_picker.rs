use super::*;

#[test]
fn model_selection_sends_set_model() {
    let (tx, mut rx) = crate::ui::store::test_support::command_channel();
    let mut model = Runtime::new_test(RuntimeOpts {
        agent: AgentStore::detached().with_sink(tx),
        clock: system_clock(),
        terminal: Some(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        }),
        theme: crate::ui::theme::default_theme(),
        selection_metadata: StartupSelectionMetadata {
            skills: Arc::default(),
            provider_profile: crate::config::OPENAI_OAUTH_PROVIDER.to_string(),
            current_model: "custom/model".to_string(),
            current_theme: "default".to_string(),
            current_working_directory: ".".to_string(),
            modes: vec![
                ModeCatalogEntry::new("code", "Code"),
                ModeCatalogEntry::new("plan", "Plan"),
            ],
            current_mode: "code".to_string(),
            file_reference_git_timeout_ms: crate::config::DEFAULT_FILE_REFERENCE_GIT_TIMEOUT_MS,
            permissions: Default::default(),
        },
    })
    .unwrap();

    open_picker(&mut model, PickerKind::Models);
    send_key(&mut model, tuirealm::event::Key::Up);
    send_key(&mut model, tuirealm::event::Key::Enter);

    assert_eq!(
        rx.try_recv().unwrap(),
        Action::SetModel("openai/gpt-5.6-luna".parse().unwrap())
    );
    // The picker listed the old model; the Status Bar now shows the pending one.
    let frame = frame_text(&mut model);
    assert!(
        !frame.contains("custom/model"),
        "PickerSelect must close the model picker"
    );
    assert!(frame.contains("openai/gpt-5.6-luna"));
}

#[test]
fn theme_selection_changes_live_theme_state() {
    let mut model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_terminal(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        }),
    )
    .unwrap();

    open_picker(&mut model, PickerKind::Themes);
    send_key(&mut model, tuirealm::event::Key::Down);
    send_key(&mut model, tuirealm::event::Key::Enter);

    assert_eq!(model.theme(), crate::ui::theme::resolve("catppuccin"));
    assert!(
        !frame_text(&mut model).contains("Catppuccin Mocha theme"),
        "PickerSelect must close the theme picker"
    );
}

#[test]
fn current_selection_marker_appears_in_model_and_theme_row_data() {
    let mut model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_terminal(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        }),
    )
    .unwrap();
    model.publish(Session::with_settings(CallSettings::with_model(
        "openrouter/custom/model".parse().unwrap(),
    )));

    open_picker(&mut model, PickerKind::Models);
    let models = rendered_picker(&mut model);
    assert!(
        models
            .iter()
            .any(|row| row.contains("custom/model") && row.contains("[current]")),
        "the current model row must be marked [current]:\n{models:?}"
    );

    model.apply_theme("catppuccin");
    open_picker(&mut model, PickerKind::Themes);
    let themes = rendered_picker(&mut model);
    assert!(
        themes
            .iter()
            .any(|row| row.contains("Catppuccin Mocha theme") && row.contains("[current]")),
        "the current theme row must be marked [current]:\n{themes:?}"
    );
}

#[test]
fn theme_selection_does_not_send_an_agent_command() {
    let (tx, mut rx) = crate::ui::store::test_support::command_channel();
    let mut model = Runtime::<RealmTerminal>::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();

    open_picker(&mut model, PickerKind::Themes);
    send_key(&mut model, tuirealm::event::Key::Down);
    send_key(&mut model, tuirealm::event::Key::Enter);

    assert!(rx.try_recv().is_err());
    assert_eq!(model.theme(), crate::ui::theme::resolve("catppuccin"));
}

#[test]
fn theme_selection_updates_live_component_styles() {
    let mut model =
        Runtime::<RealmTerminal>::new_test(RuntimeOpts::test(crate::ui::theme::default_theme()))
            .unwrap();

    open_picker(&mut model, PickerKind::Themes);
    send_key(&mut model, tuirealm::event::Key::Down);
    send_key(&mut model, tuirealm::event::Key::Enter);

    // The Composer takes the active theme in its draw.
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(40, 3)).unwrap();
    terminal
        .draw(|frame| model.app.view(&Id::Composer, frame, frame.area()))
        .unwrap();
    let composer_borders = model
        .app
        .query(&Id::Composer, Attribute::Borders)
        .unwrap()
        .unwrap()
        .as_ref()
        .unwrap_borders();
    assert_eq!(composer_borders.color, model.theme().accent);

    // The mounted Status Bar ("  Model: ", secondary) and Mode Line ("  ⏵⏵ code mode", accent)
    // carry the new theme's colours; column 2 is the first drawn cell after the indent.
    let drawn_fg = |id: Id, model: &mut Runtime<RealmTerminal>| {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(40, 1)).unwrap();
        terminal
            .draw(|frame| model.app.view(&id, frame, frame.area()))
            .unwrap();
        terminal.backend().buffer()[(2, 0)].fg
    };
    assert_eq!(
        drawn_fg(Id::StatusBar, &mut model),
        model.theme().secondary.fg.unwrap()
    );
    assert_eq!(drawn_fg(Id::ModeLine, &mut model), model.theme().accent);
}

#[test]
fn model_picker_select_preserves_current_selection_by_default() {
    let (tx, mut rx) = crate::ui::store::test_support::command_channel();
    let mut model = Runtime::<RealmTerminal>::new_test(RuntimeOpts {
        agent: AgentStore::detached().with_sink(tx),
        clock: system_clock(),
        terminal: None,
        theme: crate::ui::theme::default_theme(),
        selection_metadata: StartupSelectionMetadata {
            skills: Arc::default(),
            provider_profile: crate::config::OPENAI_OAUTH_PROVIDER.to_string(),
            current_model: "custom/model".to_string(),
            current_theme: "default".to_string(),
            current_working_directory: ".".to_string(),
            modes: vec![
                ModeCatalogEntry::new("code", "Code"),
                ModeCatalogEntry::new("plan", "Plan"),
            ],
            current_mode: "code".to_string(),
            file_reference_git_timeout_ms: crate::config::DEFAULT_FILE_REFERENCE_GIT_TIMEOUT_MS,
            permissions: Default::default(),
        },
    })
    .unwrap();

    open_picker(&mut model, PickerKind::Models);
    send_key(&mut model, tuirealm::event::Key::Enter);

    assert_eq!(
        rx.try_recv().unwrap(),
        Action::SetModel("openai/custom/model".parse().unwrap())
    );
}

#[test]
fn theme_picker_select_preserves_current_selection_by_default() {
    let mut model = Runtime::<RealmTerminal>::new_test(RuntimeOpts::test(
        crate::ui::theme::resolve("catppuccin"),
    ))
    .unwrap();

    open_picker(&mut model, PickerKind::Themes);
    send_key(&mut model, tuirealm::event::Key::Enter);

    assert_eq!(model.theme(), crate::ui::theme::resolve("catppuccin"));
}

#[test]
fn reopening_model_picker_before_snapshot_uses_pending_selection() {
    let (tx, _rx) = crate::ui::store::test_support::command_channel();
    let mut model = Runtime::new_test(RuntimeOpts {
        agent: AgentStore::detached().with_sink(tx),
        clock: system_clock(),
        terminal: Some(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        }),
        theme: crate::ui::theme::default_theme(),
        selection_metadata: StartupSelectionMetadata {
            skills: Arc::default(),
            provider_profile: crate::config::OPENAI_OAUTH_PROVIDER.to_string(),
            current_model: "custom/model".to_string(),
            current_theme: "default".to_string(),
            current_working_directory: ".".to_string(),
            modes: vec![
                ModeCatalogEntry::new("code", "Code"),
                ModeCatalogEntry::new("plan", "Plan"),
            ],
            current_mode: "code".to_string(),
            file_reference_git_timeout_ms: crate::config::DEFAULT_FILE_REFERENCE_GIT_TIMEOUT_MS,
            permissions: Default::default(),
        },
    })
    .unwrap();

    open_picker(&mut model, PickerKind::Models);
    send_key(&mut model, tuirealm::event::Key::Up);
    send_key(&mut model, tuirealm::event::Key::Enter);
    open_picker(&mut model, PickerKind::Models);

    let rows = rendered_picker(&mut model);
    let current_row = rows
        .iter()
        .find(|row| row.contains("[current]"))
        .expect("a current row is shown");
    assert!(
        current_row.contains("openai/gpt-5.6-luna"),
        "the pending selection must be marked current before any snapshot arrives:\n{rows:?}"
    );
    assert!(
        current_row.starts_with(crate::ui::realm::slash::render::PICKER_HIGHLIGHT_SYMBOL),
        "the picker must reopen with the pending selection highlighted:\n{rows:?}"
    );
}

#[test]
fn failed_model_send_does_not_set_pending_selection() {
    let (tx, rx) = crate::ui::store::test_support::command_channel();
    drop(rx);
    let mut model = Runtime::new_test(RuntimeOpts {
        agent: AgentStore::detached().with_sink(tx),
        clock: system_clock(),
        terminal: Some(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        }),
        theme: crate::ui::theme::default_theme(),
        selection_metadata: StartupSelectionMetadata {
            skills: Arc::default(),
            provider_profile: crate::config::OPENAI_OAUTH_PROVIDER.to_string(),
            current_model: "custom/model".to_string(),
            current_theme: "default".to_string(),
            current_working_directory: ".".to_string(),
            modes: vec![
                ModeCatalogEntry::new("code", "Code"),
                ModeCatalogEntry::new("plan", "Plan"),
            ],
            current_mode: "code".to_string(),
            file_reference_git_timeout_ms: crate::config::DEFAULT_FILE_REFERENCE_GIT_TIMEOUT_MS,
            permissions: Default::default(),
        },
    })
    .unwrap();

    open_picker(&mut model, PickerKind::Models);
    send_key(&mut model, tuirealm::event::Key::Up);
    send_key(&mut model, tuirealm::event::Key::Enter);
    open_picker(&mut model, PickerKind::Models);

    let rows = rendered_picker(&mut model);
    assert!(
        rows.iter()
            .any(|row| row.contains("custom/model") && row.contains("[current]")),
        "a failed send must not change which model is marked current:\n{rows:?}"
    );
}

#[test]
fn a_modal_picker_takes_focus_from_the_screen_and_gives_it_back_on_close() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::new();
    assert_eq!(harness.focus(), Some(Id::Composer));

    harness.open_picker(PickerKind::Themes);
    assert_eq!(harness.focus(), Some(Id::Picker));
    harness.key(Key::Char('x'));
    assert_eq!(
        harness.model.composer_text(),
        "",
        "the filter, not the draft"
    );

    harness.key(Key::Esc);
    assert_eq!(harness.focus(), Some(Id::Composer));
    harness.key(Key::Char('x'));
    assert_eq!(harness.model.composer_text(), "x");
}

#[test]
fn the_down_key_on_an_empty_draft_opens_the_agents_picker_over_real_children() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    harness.child(root, viewport_child(&Session::default(), "Reviewer"));

    harness.key(Key::Down);

    assert_eq!(harness.focus(), Some(Id::Picker));
    assert!(harness.frame().contains("Reviewer"), "{}", harness.frame());
}
