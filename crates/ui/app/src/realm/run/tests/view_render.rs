use super::*;

#[test]
fn view_draws_the_whole_terminal_height() {
    let terminal = TestBackendTerminal::new(80, 24);
    let mut model = Runtime::new_test(
        RuntimeOpts::test(miso_core::config::ThemeName::Default).with_terminal(terminal),
    )
    .unwrap();

    model.draw();

    let terminal = model.terminal.as_ref().unwrap();
    assert_eq!(terminal.last_height, 24);
}

#[test]
fn view_height_grows_with_composer_lines_within_the_frame() {
    let terminal = TestBackendTerminal::new(80, 24);
    let mut model = Runtime::new_test(
        RuntimeOpts::test(miso_core::config::ThemeName::Default).with_terminal(terminal),
    )
    .unwrap();

    // Insert 3 lines into composer
    for _ in 0..3 {
        let msg = model.app.get_component_mut(&Id::Composer).unwrap().on(
            &tuirealm::event::Event::Keyboard(tuirealm::event::KeyEvent {
                code: tuirealm::event::Key::Char('a'),
                modifiers: tuirealm::event::KeyModifiers::NONE,
            }),
        );
        model.handle_event(msg.into_iter().collect());
        let msg = model.app.get_component_mut(&Id::Composer).unwrap().on(
            &tuirealm::event::Event::Keyboard(tuirealm::event::KeyEvent {
                code: tuirealm::event::Key::Enter,
                modifiers: tuirealm::event::KeyModifiers::SHIFT,
            }),
        );
        model.handle_event(msg.into_iter().collect());
    }

    model.draw();

    let terminal = model.terminal.as_ref().unwrap();
    // The whole frame is drawn; the Composer takes its 4 lines and two borders.
    assert_eq!(terminal.last_height, 24);
    assert_eq!(model.layout_at(80, 24).composer_height, 6);
}

#[test]
fn a_long_draft_still_fills_only_the_terminal_height() {
    let terminal = TestBackendTerminal::new(80, 10);
    let mut model = Runtime::new_test(
        RuntimeOpts::test(miso_core::config::ThemeName::Default).with_terminal(terminal),
    )
    .unwrap();

    // Insert many lines into composer
    for _ in 0..10 {
        let msg = model.app.get_component_mut(&Id::Composer).unwrap().on(
            &tuirealm::event::Event::Keyboard(tuirealm::event::KeyEvent {
                code: tuirealm::event::Key::Char('a'),
                modifiers: tuirealm::event::KeyModifiers::NONE,
            }),
        );
        model.handle_event(msg.into_iter().collect());
        let msg = model.app.get_component_mut(&Id::Composer).unwrap().on(
            &tuirealm::event::Event::Keyboard(tuirealm::event::KeyEvent {
                code: tuirealm::event::Key::Enter,
                modifiers: tuirealm::event::KeyModifiers::SHIFT,
            }),
        );
        model.handle_event(msg.into_iter().collect());
    }

    model.draw();

    let terminal = model.terminal.as_ref().unwrap();
    assert_eq!(terminal.last_height, 10);
}

#[test]
fn a_signal_quits_the_run_loop_despite_an_unsent_draft_and_an_open_question() {
    let (mut model, _rx) = sink_model();
    paste_text(&mut model, "unsent draft");
    present_question(&mut model);
    assert_eq!(model.app.focus(), Some(&Id::Question));
    assert_eq!(model.composer_text(), "unsent draft");

    let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
    model.set_external_quit(flag.clone());
    flag.store(true, std::sync::atomic::Ordering::SeqCst);

    model.run_loop().unwrap();

    assert!(model.quit());
}

#[test]
fn a_signal_quits_the_run_loop_when_the_input_listener_sends_nothing() {
    let (done, finished) = std::sync::mpsc::channel();
    // On its own thread, so that a loop that never ends fails the test instead of hanging it.
    std::thread::spawn(move || {
        // The test listener has no input and no Tick, as when its thread is stuck.
        let (mut model, _rx) = sink_model();
        let flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        model.set_external_quit(flag.clone());
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        model.run_loop().unwrap();
        done.send(model.quit()).unwrap();
    });

    assert_eq!(finished.recv_timeout(Duration::from_secs(5)), Ok(true));
}

#[test]
fn run_loop_puts_the_startup_banner_over_the_transcript_before_rendering() {
    let terminal = FakeTerminal {
        last_height: 24,
        ..FakeTerminal::default()
    };
    let mut model = Runtime::new_test(
        RuntimeOpts::test(miso_core::config::ThemeName::Default).with_terminal(terminal),
    )
    .unwrap();
    model.request_quit();

    model.run_loop().unwrap();

    let rows = model
        .component_mut::<Transcript>(Id::Transcript)
        .unwrap()
        .exit_rows();
    assert!(rows[0].to_string().trim().is_empty(), "{rows:?}");
    assert!(
        rows[1]
            .to_string()
            .contains(concat!("version: ", env!("CARGO_PKG_VERSION"))),
        "{rows:?}"
    );
}

#[test]
fn render_includes_activity_composer_and_status_areas() {
    let terminal = TestBackendTerminal::new(80, 24);
    let mut model = Runtime::new_test(
        RuntimeOpts::test(miso_core::config::ThemeName::Default).with_terminal(terminal),
    )
    .unwrap();

    model.submit_composer("hello".to_string());
    model.draw();

    let metrics = model.layout_at(80, 24);
    let areas = metrics.areas(ratatui::layout::Rect::new(0, 0, 80, 24));
    let terminal = model.terminal.as_ref().unwrap();
    let buffer = &terminal.terminal.backend().buffer();
    let area = buffer.area();

    // The frame fills the terminal: Transcript at top, then the Activity Row (one blank row
    // above its text), then the separator Composer, then plain status.
    assert_eq!(area.width, 80);
    assert_eq!(area.height, 24);

    let activity_blank_row = buffer_row_string(buffer, areas.activity.y);
    let activity_row = buffer_row_string(buffer, areas.activity.y + 1);
    let composer_top_separator_row = buffer_row_string(buffer, areas.composer.y);

    assert!(
        activity_blank_row.trim().is_empty(),
        "one blank row stands the activity text off the Transcript"
    );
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
    let mut model = Runtime::new_test(
        RuntimeOpts::test(miso_core::config::ThemeName::Default).with_terminal(terminal),
    )
    .unwrap();

    model.draw();

    let metrics = model.layout_at(80, 24);
    let areas = metrics.areas(ratatui::layout::Rect::new(0, 0, 80, 24));
    let terminal = model.terminal.as_ref().unwrap();
    let buffer = terminal.terminal.backend().buffer();

    let transcript_row = buffer_row_string(buffer, areas.transcript.y);
    let composer_top_separator_row = buffer_row_string(buffer, areas.composer.y);
    let status_row = buffer_row_string(buffer, areas.status.y);

    assert!(!transcript_row.contains('┌'));
    assert!(!transcript_row.contains('│'));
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
    let mut model = Runtime::new_test(
        RuntimeOpts::test(miso_core::config::ThemeName::Default).with_terminal(terminal),
    )
    .unwrap();
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("hello from stream", TurnStatus::Finalized));
    model.publish(session);
    let rows = model.exit_rows();
    let before = line_texts(&rows);
    open_command_picker(&mut model);

    model.draw();

    let rows = model.exit_rows();
    assert_eq!(line_texts(&rows), before);
    let terminal = model.terminal.as_ref().unwrap();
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
    let mut model = Runtime::new_test(
        RuntimeOpts::test(miso_core::config::ThemeName::Default).with_terminal(terminal),
    )
    .unwrap();
    open_picker(&mut model, PickerKind::Themes);

    model.draw();

    // The Modal replaces the Composer with its title; the frame still fills the terminal.
    let terminal = model.terminal.as_ref().unwrap();
    assert_eq!(terminal.last_height, 24);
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
fn active_picker_hides_status_text_rendering() {
    let terminal = TestBackendTerminal::new(80, 24);
    let mut model = Runtime::new_test(
        RuntimeOpts::test(miso_core::config::ThemeName::Default).with_terminal(terminal),
    )
    .unwrap();
    model.write_turn(TurnSummary::Streaming);
    open_command_picker(&mut model);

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
fn rendered_rows(model: &Runtime<TestBackendTerminal>) -> Vec<String> {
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
fn mode_line_stays_visible_with_a_picker_open() {
    let terminal = TestBackendTerminal::new(80, 24);
    let mut model = Runtime::new_test(
        RuntimeOpts::test(miso_core::config::ThemeName::Default).with_terminal(terminal),
    )
    .unwrap();
    open_command_picker(&mut model);

    model.draw();

    let rows = rendered_rows(&model);
    assert!(
        rows.last()
            .unwrap()
            .contains("code mode (shift+tab to cycle)")
    );
    assert!(rows.iter().any(|row| row.contains("/help")));
}
