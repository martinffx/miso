use super::*;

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

    // The mounted Status Bar ("  " then the model, accent) and Mode Line ("  ⏵⏵ code mode", accent)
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
        model.theme().accent_bold.fg.unwrap()
    );
    assert_eq!(drawn_fg(Id::ModeLine, &mut model), model.theme().accent);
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
fn the_down_key_on_an_empty_draft_views_the_first_agent_row_over_real_children() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    harness.child(root, viewport_child(&Session::default(), "Reviewer"));

    harness.key(Key::Down);

    assert_eq!(harness.focus(), Some(Id::AgentInspector));
    assert!(harness.frame().contains("Reviewer"), "{}", harness.frame());
}
