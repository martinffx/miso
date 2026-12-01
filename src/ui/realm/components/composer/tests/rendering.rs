use super::*;

#[test]
fn textarea_has_no_status_bar() {
    let composer = Composer::detached();

    assert!(
        composer
            .query(Attribute::Custom(tui_realm_textarea::TEXTAREA_STATUS_FMT))
            .is_none()
    );
}

#[test]
fn it_measures_the_lines_of_the_draft() {
    let mut composer = Composer::detached();
    assert_eq!(composer.desired_height(80), 1, "an empty draft is a line");
    load(&mut composer, "one\ntwo\nthree");
    assert_eq!(composer.desired_height(80), 3);
}

#[test]
fn input_limit_error_takes_priority_over_skill_hint_and_clear_resets_both() {
    let mut composer = skill_composer();
    load(&mut composer, "/review ");
    composer.on(&Event::Paste("x".repeat(32_000)));
    let buffer = render_composer_buffer(&mut composer, 60, 3);
    assert!(buffer_row_string(&buffer, 2).contains(INPUT_LIMIT_ERROR));
    assert!(!buffer_row_string(&buffer, 2).contains("<path>"));
    composer.on(&key(Key::Backspace));
    composer.on(&key(Key::Char(' ')));
    let buffer = render_composer_buffer(&mut composer, 60, 3);
    assert!(buffer_row_string(&buffer, 2).contains("<path>"));
    composer.on(&Event::Paste("x".repeat(32_000)));
    assert!(shows_limit_error(&mut composer));
    composer.store.borrow_mut().clear();
    assert!(!shows_limit_error(&mut composer));
    assert!(composer.store.borrow().argument_hint().is_empty());
}

#[test]
fn argument_hint_renders_sanitized_without_changing_submission() {
    let mut composer = skill_composer();
    load(&mut composer, "/focus ");
    let buffer = render_composer_buffer(&mut composer, 30, 3);
    assert!(buffer_row_string(&buffer, 2).contains("<path> focus"));
    assert_eq!(composer_text(&composer), "/focus ");
    composer.store.borrow_mut().clear();
    let buffer = render_composer_buffer(&mut composer, 30, 3);
    assert!(!buffer_row_string(&buffer, 2).contains("<path>"));
    assert!(composer.store.borrow().argument_hint().is_empty());
}

#[test]
fn composer_renders_separator_chrome() {
    let mut composer = Composer::detached();

    let buffer = render_composer_buffer(&mut composer, 12, 3);

    assert_eq!(buffer_row_string(&buffer, 0), "────────────");
    assert_eq!(buffer_row_string(&buffer, 1), ">           ");
    assert_eq!(buffer_row_string(&buffer, 2), "────────────");
}

#[test]
fn theme_change_preserves_borderless_separator_chrome() {
    let mut composer = Composer::detached();
    composer
        .ui
        .borrow_mut()
        .dispatch(UiAction::Theme(Box::new(ActiveTheme::named("catppuccin"))));

    let buffer = render_composer_buffer(&mut composer, 12, 3);

    assert_eq!(buffer_row_string(&buffer, 0), "────────────");
    assert_eq!(buffer_row_string(&buffer, 1), ">           ");
    assert_eq!(buffer_row_string(&buffer, 2), "────────────");
}

#[test]
fn composer_inner_rows_use_plain_terminal_background() {
    let mut composer = Composer::detached();

    let buffer = render_composer_buffer(&mut composer, 12, 3);

    assert_eq!(buffer_cell_bg(&buffer, 0, 1), ratatui::style::Color::Reset);
    assert_eq!(buffer_cell_bg(&buffer, 5, 1), ratatui::style::Color::Reset);
}

#[test]
fn textarea_has_no_title() {
    let composer = Composer::detached();

    assert!(composer.query(Attribute::Title).is_none());
}

#[test]
fn multiline_composer_renders_first_line_prompt_and_indented_continuations() {
    let mut composer = Composer::detached();
    for event in [
        key(Key::Char('a')),
        key(Key::Char('s')),
        key(Key::Char('d')),
        key(Key::Char('a')),
        key(Key::Char('s')),
        key(Key::Char('f')),
        key(Key::Char('f')),
        key(Key::Char('a')),
        key(Key::Char('s')),
        key_with_modifiers(Key::Enter, KeyModifiers::SHIFT),
        key(Key::Char('a')),
        key(Key::Char('s')),
        key(Key::Char('d')),
        key(Key::Char('a')),
        key(Key::Char('d')),
        key_with_modifiers(Key::Enter, KeyModifiers::SHIFT),
        key(Key::Char('q')),
        key(Key::Char('s')),
        key(Key::Char('d')),
        key(Key::Char('a')),
        key(Key::Char('f')),
        key(Key::Char('a')),
        key(Key::Char('s')),
        key(Key::Char('d')),
        key(Key::Char('g')),
        key(Key::Char('d')),
    ] {
        composer.on(&event);
    }

    let buffer = render_composer_buffer(&mut composer, 14, 5);

    assert_eq!(buffer_row_string(&buffer, 0), "──────────────");
    assert_eq!(buffer_row_string(&buffer, 1), "> asdasffas   ");
    assert_eq!(buffer_row_string(&buffer, 2), "  asdad       ");
    assert_eq!(buffer_row_string(&buffer, 3), "  qsdafasdgd  ");
    assert_eq!(buffer_row_string(&buffer, 4), "──────────────");
}
