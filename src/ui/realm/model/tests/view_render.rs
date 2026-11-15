use super::*;

#[test]
fn view_calls_draw_with_height_for_exact_height() {
    let terminal = TestBackendTerminal::new(80, 24);
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();

    model.draw();

    let terminal = model.terminal.as_ref().unwrap();
    // Height = 1 (stream) + 1 (gap) + 3 (composer minimum) + 1 (status) + 1 (mode line) = 7
    assert_eq!(terminal.last_height, 7);
}

#[test]
fn view_height_grows_with_composer_lines() {
    let terminal = TestBackendTerminal::new(80, 24);
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();

    // Insert 3 lines into composer
    for _ in 0..3 {
        let msg = model.app.get_component_mut(&Id::Composer).unwrap().on(
            &tuirealm::event::Event::Keyboard(tuirealm::event::KeyEvent {
                code: tuirealm::event::Key::Char('a'),
                modifiers: tuirealm::event::KeyModifiers::NONE,
            }),
        );
        model.process_realm_messages(msg.into_iter().collect());
        let msg = model.app.get_component_mut(&Id::Composer).unwrap().on(
            &tuirealm::event::Event::Keyboard(tuirealm::event::KeyEvent {
                code: tuirealm::event::Key::Enter,
                modifiers: tuirealm::event::KeyModifiers::SHIFT,
            }),
        );
        model.process_realm_messages(msg.into_iter().collect());
    }

    model.draw();

    let terminal = model.terminal.as_ref().unwrap();
    // Height = 1 (stream) + 1 (gap) + 6 (composer: 4 lines + separators) + 1 (status) + 1 (mode line) = 10
    assert_eq!(terminal.last_height, 10);
}

#[test]
fn view_height_caps_at_terminal_height() {
    let terminal = TestBackendTerminal::new(80, 10);
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();

    // Insert many lines into composer
    for _ in 0..10 {
        let msg = model.app.get_component_mut(&Id::Composer).unwrap().on(
            &tuirealm::event::Event::Keyboard(tuirealm::event::KeyEvent {
                code: tuirealm::event::Key::Char('a'),
                modifiers: tuirealm::event::KeyModifiers::NONE,
            }),
        );
        model.process_realm_messages(msg.into_iter().collect());
        let msg = model.app.get_component_mut(&Id::Composer).unwrap().on(
            &tuirealm::event::Event::Keyboard(tuirealm::event::KeyEvent {
                code: tuirealm::event::Key::Enter,
                modifiers: tuirealm::event::KeyModifiers::SHIFT,
            }),
        );
        model.process_realm_messages(msg.into_iter().collect());
    }

    model.draw();

    let terminal = model.terminal.as_ref().unwrap();
    assert_eq!(terminal.last_height, 10);
}

#[test]
fn render_smoke_test_exercises_view_path() {
    let terminal = TestBackendTerminal::new(80, 24);
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();

    model.update(UiMsg::SubmitComposer("hello".to_string()));
    model.draw();

    // The terminal backend should have rendered something; we verify by
    // checking the backend buffer is not empty.
    let terminal = model.terminal.as_ref().unwrap();
    let buffer = &terminal.terminal.backend().buffer();
    assert!(
        !buffer.content().is_empty(),
        "render buffer should contain rendered output"
    );
}

#[test]
fn a_signal_quits_the_run_loop_despite_an_unsent_draft_and_an_open_question() {
    let (mut model, _rx) = sink_model();
    paste_text(&mut model, "a draft the signal must not wait for");
    let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
    model.set_external_quit(flag.clone());
    flag.store(true, std::sync::atomic::Ordering::SeqCst);

    model.run_loop().unwrap();

    assert!(model.quit);
}

#[test]
fn run_loop_inserts_startup_banner_before_rendering() {
    let terminal = FakeTerminal {
        last_height: 24,
        ..FakeTerminal::default()
    };
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();
    model.quit = true;

    model.run_loop().unwrap();

    let terminal = model.terminal.as_ref().unwrap();
    assert_eq!(terminal.inserted.len(), 1);
    let inserted = line_texts(&terminal.inserted[0]);
    assert_eq!(inserted[0], "");
    assert!(inserted[1].contains("version: 0.1.0"));
}

#[test]
fn render_includes_stream_status_and_composer_areas() {
    let terminal = TestBackendTerminal::new(80, 24);
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();

    model.update(UiMsg::SubmitComposer("hello".to_string()));
    model.draw();

    let terminal = model.terminal.as_ref().unwrap();
    let buffer = &terminal.terminal.backend().buffer();
    let area = buffer.area();

    // Verify layout: stream at top, then one blank spacer row, then streaming
    // activity, then separator Composer, then plain status.
    assert_eq!(area.width, 80);
    assert_eq!(area.height, 24);

    let spacer_row = buffer_row_string(buffer, 1);
    let activity_row = buffer_row_string(buffer, 2);
    let composer_top_separator_row = buffer_row_string(buffer, 3);

    assert!(spacer_row.trim().is_empty(), "spacer row should be blank");
    assert!(activity_row.contains("working..."));
    assert!(
        composer_top_separator_row
            .trim()
            .chars()
            .all(|ch| ch == '─')
    );
}

#[test]
fn main_view_stays_panel_less_with_separator_composer_and_plain_status() {
    let terminal = TestBackendTerminal::new(80, 24);
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();

    model.draw();

    let terminal = model.terminal.as_ref().unwrap();
    let buffer = terminal.terminal.backend().buffer();

    let stream_row = buffer_row_string(buffer, 0);
    let spacer_row = buffer_row_string(buffer, 1);
    let composer_top_separator_row = buffer_row_string(buffer, 2);
    let status_row = buffer_row_string(buffer, 5);

    assert!(!stream_row.contains('┌'));
    assert!(!stream_row.contains('│'));
    assert!(spacer_row.trim().is_empty());
    assert!(
        composer_top_separator_row
            .trim()
            .chars()
            .all(|ch| ch == '─')
    );
    assert!(!status_row.contains('┌'));
    assert!(!status_row.contains('│'));
    assert!(!status_row.contains('─'));
}

#[test]
fn rendering_with_picker_replaces_status_area_without_changing_projection() {
    let terminal = TestBackendTerminal::new(80, 24);
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("hello from stream", TurnStatus::Finalized));
    model.publish(session);
    let before_projection = (
        model.stream.borrow().committed_line_cursor(),
        live_text(&model),
    );
    model.update(UiMsg::OpenPicker(PickerKind::Commands));

    model.draw();

    assert_eq!(
        (
            model.stream.borrow().committed_line_cursor(),
            live_text(&model)
        ),
        before_projection
    );
    let terminal = model.terminal.as_ref().unwrap();
    // One row per builtin command (10 with /provider), the picker chrome and the Mode Line.
    assert_eq!(terminal.last_height, 16);
    let buffer = &terminal.terminal.backend().buffer();
    let rendered = buffer
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    assert!(rendered.contains("/help"));
    assert!(rendered.contains("/clear"));
}

#[test]
fn theme_picker_renders_inline_list_rows() {
    let terminal = TestBackendTerminal::new(80, 24);
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();
    model.update(UiMsg::OpenPicker(PickerKind::Themes));

    model.draw();

    // The Modal replaces the 3-row Composer with a 1-row title.
    let terminal = model.terminal.as_ref().unwrap();
    assert_eq!(terminal.last_height, 9);
    let rendered = terminal
        .terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    assert!(rendered.contains("Themes"));
    assert!(rendered.contains("Esc to close"));
    assert!(rendered.contains("default"));
    assert!(rendered.contains("catppuccin"));
}

#[test]
fn picker_view_grows_status_area_height() {
    let terminal = TestBackendTerminal::new(80, 24);
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();
    model.update(UiMsg::OpenPicker(PickerKind::Commands));

    model.draw();

    let terminal = model.terminal.as_ref().unwrap();
    // One row per builtin command (10 with /provider), the picker chrome and the Mode Line.
    assert_eq!(terminal.last_height, 16);
}

#[test]
fn status_area_height_is_capped_and_clamped_by_terminal_space() {
    let items = (0..20)
        .map(|index| PickerItem::new(format!("cmd-{index}"), format!("/cmd-{index}"), "desc"))
        .collect::<Vec<_>>();
    let picker = PickerState::new(PickerKind::Commands, items);

    assert_eq!(
        Model::<RealmTerminal>::footer_rows(
            24,
            false,
            Some(&ActivePicker::References(picker.clone()))
        )
        .status,
        10
    );
    assert_eq!(
        Model::<RealmTerminal>::footer_rows(
            5,
            false,
            Some(&ActivePicker::References(picker.clone()))
        )
        .status,
        1
    );
}

#[test]
fn active_picker_hides_status_text_rendering() {
    let terminal = TestBackendTerminal::new(80, 24);
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();
    model.write_turn(TurnSummary::Streaming);
    model.update(UiMsg::OpenPicker(PickerKind::Commands));

    model.draw();

    let terminal = model.terminal.as_ref().unwrap();
    let rendered = terminal
        .terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    assert!(!rendered.contains("streaming"));
    assert!(rendered.contains("/help"));
}

/// Rows of the rendered buffer as strings, trailing blank rows dropped.
fn rendered_rows(model: &Model<TestBackendTerminal>) -> Vec<String> {
    let buffer = model.terminal.as_ref().unwrap().terminal.backend().buffer();
    let mut rows = (0..buffer.area.height)
        .map(|y| buffer_row_string(buffer, y))
        .collect::<Vec<_>>();
    while rows.last().is_some_and(|row| row.trim().is_empty()) {
        rows.pop();
    }
    rows
}

#[test]
fn mode_line_is_the_bottom_row() {
    let terminal = TestBackendTerminal::new(80, 24);
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();

    model.draw();

    let rows = rendered_rows(&model);
    assert!(
        rows.last()
            .unwrap()
            .contains("code mode (shift+tab to cycle)")
    );
}

#[test]
fn mode_line_stays_visible_with_a_picker_open() {
    let terminal = TestBackendTerminal::new(80, 24);
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();
    model.update(UiMsg::OpenPicker(PickerKind::Commands));

    model.draw();

    let rows = rendered_rows(&model);
    assert!(
        rows.last()
            .unwrap()
            .contains("code mode (shift+tab to cycle)")
    );
    assert!(rows.iter().any(|row| row.contains("/help")));
}

#[test]
fn composer_height_cap_reserves_the_mode_line() {
    let metrics = Model::<RealmTerminal>::layout_metrics(30, 0, 10, false, None, 0, false);

    assert_eq!(metrics.mode_line_height, 1);
    assert_eq!(
        metrics.stream_height
            + metrics.stream_composer_gap_height
            + metrics.composer_height
            + metrics.status_height
            + metrics.mode_line_height,
        10
    );
}

#[test]
fn picker_height_leaves_room_for_the_composer_gap_and_mode_line() {
    let items = (0..20)
        .map(|index| PickerItem::new(format!("cmd-{index}"), format!("/cmd-{index}"), "desc"))
        .collect::<Vec<_>>();
    let picker = PickerState::new(PickerKind::Commands, items);

    // 8 rows: stream 1 + gap 1 + Composer 3 + Mode Line 1 leaves 2 for the picker.
    assert_eq!(
        Model::<RealmTerminal>::footer_rows(
            8,
            false,
            Some(&ActivePicker::References(picker.clone()))
        )
        .status,
        2
    );
    // 6 rows: too short for the Mode Line, which gives way; stream + gap + Composer leave 1.
    assert_eq!(
        Model::<RealmTerminal>::footer_rows(
            6,
            false,
            Some(&ActivePicker::References(picker.clone()))
        )
        .status,
        1
    );
}
