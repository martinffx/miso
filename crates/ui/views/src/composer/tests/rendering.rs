use super::*;

#[test]
fn it_measures_the_lines_of_the_draft() {
    let mut composer = Composer::detached();
    assert_eq!(composer.desired_height(80), 1, "an empty draft is a line");
    load(&mut composer, "one\ntwo\nthree");
    assert_eq!(composer.desired_height(80), 3);
}

const LONG_DRAFT: &str = "alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima";

#[test]
fn a_long_draft_measures_more_rows_at_a_narrower_width() {
    let mut composer = Composer::detached();
    load(&mut composer, LONG_DRAFT);
    assert_eq!(composer.desired_height(80), 1, "it fits a wide Composer");
    let narrow = composer.desired_height(32);
    let narrower = composer.desired_height(17);
    assert!(narrow > 1, "wraps at 32 columns: {narrow}");
    assert!(
        narrower > narrow,
        "wraps further at 17: {narrower} vs {narrow}"
    );
}

#[test]
fn a_long_draft_draws_over_several_rows_with_no_sideways_scroll() {
    let mut composer = Composer::detached();
    load(&mut composer, LONG_DRAFT);
    let width = 22;
    let height = composer.desired_height(width) + 2;
    assert!(height > 3);

    let buffer = render_composer_buffer(&mut composer, width, height);

    let shown = (1..height - 1)
        .map(|row| {
            let line = buffer_row_string(&buffer, row);
            line.chars().skip(2).collect::<String>()
        })
        .collect::<Vec<_>>();
    assert!(
        buffer_row_string(&buffer, 1).starts_with("> alpha"),
        "{shown:?}"
    );
    assert_eq!(
        shown
            .iter()
            .map(|row| row.trim())
            .collect::<Vec<_>>()
            .join(" "),
        LONG_DRAFT,
        "every word is drawn once, in order: {shown:?}"
    );
}

#[test]
fn drawing_a_wrapped_draft_twice_gives_the_same_buffer() {
    let mut composer = Composer::detached();
    load(&mut composer, LONG_DRAFT);
    let height = composer.desired_height(22) + 2;

    let first = render_composer_buffer(&mut composer, 22, height);
    let second = render_composer_buffer(&mut composer, 22, height);

    assert_eq!(first, second);
}

#[test]
fn input_limit_error_takes_priority_over_skill_hint_and_clear_resets_both() {
    let mut composer = skill_composer();
    load(&mut composer, "/review ");
    composer.on(&Event::Paste("x".repeat(32_000)));
    let buffer = render_composer_buffer(&mut composer, 60, 3);
    assert!(buffer_row_string(&buffer, 2).contains(INPUT_LIMIT_ERROR));
    assert!(!buffer_row_string(&buffer, 1).contains("<path>"));
    composer.on(&key(Key::Backspace));
    composer.on(&key(Key::Char(' ')));
    let buffer = render_composer_buffer(&mut composer, 60, 3);
    assert!(buffer_row_string(&buffer, 1).contains("<path>"));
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
    assert!(buffer_row_string(&buffer, 1).contains("<path> focus"));
    assert_eq!(buffer_row_string(&buffer, 2), "─".repeat(30));
    assert_eq!(composer_text(&composer), "/focus ");
    composer.store.borrow_mut().clear();
    let buffer = render_composer_buffer(&mut composer, 30, 3);
    assert!(!buffer_row_string(&buffer, 1).contains("<path>"));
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
        .dispatch(UiAction::Theme(ThemeName::Catppuccin));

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

#[test]
fn every_line_of_the_draft_is_drawn_in_one_style() {
    let mut composer = Composer::detached();
    load(&mut composer, "one\ntwo");

    let buffer = render_composer_buffer(&mut composer, 20, 4);

    // Row 1 is "> one", row 2 is "  two" with the cursor after it.
    assert_eq!(buffer[(2, 1)].style(), buffer[(2, 2)].style());
}

#[test]
fn a_shell_draft_shows_a_bang_glyph_and_an_accent_border() {
    let accent = miso_ui_components::theme::resolve("default").accent;
    let mut composer = Composer::detached();

    let prompt = render_composer_buffer(&mut composer, 12, 3);
    assert_eq!(buffer_row_string(&prompt, 1), ">           ");
    assert_ne!(prompt[(0, 0)].fg, accent);

    composer.on(&key(Key::Char('!')));
    composer.on(&key(Key::Char('l')));
    let shell = render_composer_buffer(&mut composer, 12, 3);

    assert_eq!(buffer_row_string(&shell, 0), "────────────");
    assert_eq!(buffer_row_string(&shell, 1), "! l         ");
    assert_eq!(buffer_row_string(&shell, 2), "────────────");
    assert_eq!(shell[(0, 0)].fg, accent);
    assert_eq!(shell[(0, 2)].fg, accent);
    assert_eq!(shell[(0, 1)].fg, accent);
}

#[test]
fn closing_a_shell_draft_restores_the_prompt_glyph_and_border() {
    let accent = miso_ui_components::theme::resolve("default").accent;
    let mut composer = Composer::detached();
    composer.on(&key(Key::Char('!')));
    composer.on(&key(Key::Backspace));

    let buffer = render_composer_buffer(&mut composer, 12, 3);

    assert_eq!(buffer_row_string(&buffer, 1), ">           ");
    assert_ne!(buffer[(0, 0)].fg, accent);
}

#[test]
fn the_cursor_takes_the_ui_stores_style_on_the_next_frame() {
    use miso_core::view_state::{CursorShape, CursorStyle};
    use ratatui::style::Modifier;
    let mut composer = Composer::detached();
    composer.attr(Attribute::Focus, AttrValue::Flag(true));
    load(&mut composer, "hi");
    let cell = |composer: &mut Composer| render_composer_buffer(composer, 12, 3)[(4, 1)].modifier;
    assert!(cell(&mut composer).contains(Modifier::REVERSED));

    composer
        .ui
        .borrow_mut()
        .dispatch(UiAction::Cursor(CursorStyle {
            shape: CursorShape::Underline,
            blink: true,
        }));

    let cell = cell(&mut composer);
    assert!(cell.contains(Modifier::UNDERLINED));
    assert!(!cell.contains(Modifier::REVERSED));
}
