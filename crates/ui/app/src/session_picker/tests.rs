//! The Session Picker driven by keys into a ratatui test buffer: what it draws, where the
//! selection starts and goes, and what Enter, Esc and Ctrl-C answer.

use super::*;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use unicode_width::UnicodeWidthStr;

fn rows(pairs: &[(&str, &str)]) -> Vec<Row> {
    pairs
        .iter()
        .map(|(title, recency)| Row {
            title: (*title).to_owned(),
            recency: (*recency).to_owned(),
        })
        .collect()
}

/// Three Sessions, newest first.
fn three() -> Vec<Row> {
    rows(&[
        ("the newer one", "just now"),
        ("the middle one", "5m ago"),
        ("the older one", "2h ago"),
    ])
}

/// `count` Sessions titled `title 0` onwards, all written a day ago.
fn many(count: usize) -> Vec<Row> {
    (0..count)
        .map(|index| Row {
            title: format!("title {index}"),
            recency: "1d ago".to_string(),
        })
        .collect()
}

fn key(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, modifiers)
}

/// A key held down, which the terminal reports as a repeat of the press.
fn repeat(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new_with_kind(code, modifiers, KeyEventKind::Repeat)
}

/// A key released, which a terminal that reports key events sends after the press.
fn release(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new_with_kind(code, modifiers, KeyEventKind::Release)
}

fn up() -> KeyEvent {
    key(KeyCode::Up, KeyModifiers::NONE)
}

fn down() -> KeyEvent {
    key(KeyCode::Down, KeyModifiers::NONE)
}

fn enter() -> KeyEvent {
    key(KeyCode::Enter, KeyModifiers::NONE)
}

fn esc() -> KeyEvent {
    key(KeyCode::Esc, KeyModifiers::NONE)
}

fn ctrl_c() -> KeyEvent {
    key(KeyCode::Char('c'), KeyModifiers::CONTROL)
}

fn ctrl(ch: char) -> KeyEvent {
    key(KeyCode::Char(ch), KeyModifiers::CONTROL)
}

/// The theme the tests draw with: the default one.
fn theme() -> &'static UiTheme {
    colors(ThemeName::Default)
}

/// The drawn screen as lines of text, trimmed on the right for reading.
fn drawn(picker: &mut Picker<'_>, width: u16, height: u16) -> Vec<String> {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|frame| picker.draw(frame, theme())).unwrap();
    let buffer = terminal.backend().buffer().clone();
    (0..height)
        .map(|y| {
            // A cell a wide symbol covers is hidden behind it, as ratatui's own Debug shows it.
            let mut line = String::new();
            let mut skip = 0usize;
            for x in 0..width {
                let cell = &buffer[(x, y)];
                if skip == 0 {
                    line.push_str(cell.symbol());
                }
                skip = skip.max(cell.symbol().width()).saturating_sub(1);
            }
            line.trim_end().to_string()
        })
        .collect()
}

/// The row the highlight mark is on, in a drawn screen.
fn highlighted(rows: &[String]) -> Option<&String> {
    rows.iter().find(|row| row.starts_with(HIGHLIGHT))
}

/// The title of the row the highlight is on, in a screen drawn at `width` by `height`: where
/// the user sees the mark.
fn marked(picker: &mut Picker<'_>, rows: &[Row], width: u16, height: u16) -> String {
    let drawn = drawn(picker, width, height);
    let row = highlighted(&drawn).cloned().unwrap_or_default();
    rows.iter()
        .find(|known| row.starts_with(&format!("{HIGHLIGHT}{} ", known.title)))
        .map(|known| known.title.clone())
        .unwrap_or_else(|| panic!("the mark is on a known row: {row:?}"))
}

#[test]
fn the_newest_session_is_first_and_selected() {
    let rows = three();
    let mut picker = Picker::new(&rows);

    let drawn = drawn(&mut picker, 40, 5);

    assert_eq!(drawn[0], TITLE);
    assert!(drawn[1].starts_with("> the newer one"), "{drawn:?}");
    assert!(drawn[1].ends_with("just now"), "{drawn:?}");
    assert!(drawn[2].starts_with("  the middle one"), "{drawn:?}");
    assert!(drawn[2].ends_with("5m ago"), "{drawn:?}");
    assert!(drawn[3].starts_with("  the older one"), "{drawn:?}");
    assert!(drawn[3].ends_with("2h ago"), "{drawn:?}");
    // Every row is padded out to the terminal, so the recencies line up at the right edge.
    for row in &drawn[1..4] {
        assert_eq!(display_width(row), 40, "{row:?}");
    }
    assert_eq!(
        highlighted(&drawn).map(String::as_str),
        Some(drawn[1].as_str())
    );
}

#[test]
fn enter_answers_with_the_highlighted_row() {
    let rows = three();
    let mut picker = Picker::new(&rows);
    drawn(&mut picker, 40, 5);

    assert_eq!(picker.on_key(&down()), Some(Answer::Moved));

    assert_eq!(picker.on_key(&enter()), Some(Answer::Chosen(1)));
}

#[test]
fn the_first_row_is_what_enter_answers_with_before_any_move() {
    let rows = three();
    let mut picker = Picker::new(&rows);

    assert_eq!(picker.on_key(&enter()), Some(Answer::Chosen(0)));
}

#[test]
fn esc_and_ctrl_c_leave_with_nothing() {
    for leaving in [esc(), ctrl_c()] {
        let rows = three();
        let mut picker = Picker::new(&rows);

        assert_eq!(picker.on_key(&leaving), Some(Answer::Left), "{leaving:?}");
    }
}

#[test]
fn movement_stops_at_the_first_and_last_row() {
    let rows = three();
    let mut picker = Picker::new(&rows);

    picker.on_key(&up());
    assert_eq!(
        marked(&mut picker, &rows, 40, 5),
        "the newer one",
        "up on the first row stays"
    );
    for expected in ["the middle one", "the older one", "the older one"] {
        picker.on_key(&down());
        assert_eq!(marked(&mut picker, &rows, 40, 5), expected);
    }
    picker.on_key(&up());
    assert_eq!(marked(&mut picker, &rows, 40, 5), "the middle one");
}

#[test]
fn ctrl_p_and_ctrl_n_move_like_up_and_down() {
    let rows = three();
    let mut picker = Picker::new(&rows);

    picker.on_key(&ctrl('n'));
    assert_eq!(marked(&mut picker, &rows, 40, 5), "the middle one");
    picker.on_key(&ctrl('p'));
    assert_eq!(marked(&mut picker, &rows, 40, 5), "the newer one");
    // An unmodified n or p is not a movement.
    assert_eq!(
        picker.on_key(&key(KeyCode::Char('n'), KeyModifiers::NONE)),
        None
    );
    assert_eq!(marked(&mut picker, &rows, 40, 5), "the newer one");
}

#[test]
fn home_and_end_go_to_the_ends_of_the_list() {
    let rows = three();
    let mut picker = Picker::new(&rows);

    picker.on_key(&key(KeyCode::End, KeyModifiers::NONE));
    assert_eq!(marked(&mut picker, &rows, 40, 5), "the older one");
    picker.on_key(&key(KeyCode::Home, KeyModifiers::NONE));
    assert_eq!(marked(&mut picker, &rows, 40, 5), "the newer one");
}

#[test]
fn a_key_the_picker_does_not_bind_does_nothing() {
    let rows = three();
    let mut picker = Picker::new(&rows);

    for code in [KeyCode::Tab, KeyCode::Char('q'), KeyCode::Backspace] {
        assert_eq!(
            picker.on_key(&key(code, KeyModifiers::NONE)),
            None,
            "{code:?}"
        );
    }
    assert_eq!(marked(&mut picker, &rows, 40, 5), "the newer one");
}

#[test]
fn a_held_down_movement_repeats_but_enter_does_not() {
    let rows = three();
    let mut picker = Picker::new(&rows);

    // Holding Down moves once per repeat.
    picker.on_key(&down());
    assert_eq!(marked(&mut picker, &rows, 40, 5), "the middle one");
    assert_eq!(
        picker.on_key(&repeat(KeyCode::Down, KeyModifiers::NONE)),
        Some(Answer::Moved)
    );
    assert_eq!(marked(&mut picker, &rows, 40, 5), "the older one");
    // A release moves nothing.
    assert_eq!(
        picker.on_key(&release(KeyCode::Down, KeyModifiers::NONE)),
        None
    );
    assert_eq!(marked(&mut picker, &rows, 40, 5), "the older one");
    // Enter, Esc and Ctrl-C act on the press alone: a repeat or a release does nothing.
    assert_eq!(
        picker.on_key(&repeat(KeyCode::Enter, KeyModifiers::NONE)),
        None,
        "a repeated Enter does not choose a second time"
    );
    assert_eq!(
        picker.on_key(&release(KeyCode::Enter, KeyModifiers::NONE)),
        None
    );
    assert_eq!(
        picker.on_key(&repeat(KeyCode::Esc, KeyModifiers::NONE)),
        None
    );
    assert_eq!(
        picker.on_key(&repeat(KeyCode::Char('c'), KeyModifiers::CONTROL)),
        None
    );
    // The press still chooses.
    assert_eq!(picker.on_key(&enter()), Some(Answer::Chosen(2)));
}

#[test]
fn a_held_down_page_or_home_key_repeats_too() {
    let rows = many(20);
    let mut picker = Picker::new(&rows);
    drawn(&mut picker, 40, 5);

    picker.on_key(&key(KeyCode::End, KeyModifiers::NONE));
    assert_eq!(marked(&mut picker, &rows, 40, 5), "title 19");
    assert_eq!(
        picker.on_key(&repeat(KeyCode::PageUp, KeyModifiers::NONE)),
        Some(Answer::Moved)
    );
    assert_eq!(marked(&mut picker, &rows, 40, 5), "title 17");
    picker.on_key(&repeat(KeyCode::Home, KeyModifiers::NONE));
    assert_eq!(marked(&mut picker, &rows, 40, 5), "title 0");
    picker.on_key(&repeat(KeyCode::Char('n'), KeyModifiers::CONTROL));
    assert_eq!(marked(&mut picker, &rows, 40, 5), "title 1");
    picker.on_key(&repeat(KeyCode::Char('p'), KeyModifiers::CONTROL));
    assert_eq!(marked(&mut picker, &rows, 40, 5), "title 0");
}

#[test]
fn a_long_list_scrolls_to_keep_the_highlighted_row_shown() {
    let rows = many(20);
    let mut picker = Picker::new(&rows);

    let first = drawn(&mut picker, 40, 5);
    assert!(first[1].starts_with("> title 0 "), "{first:?}");
    assert!(first[3].starts_with("  title 2 "), "{first:?}");

    for _ in 0..3 {
        picker.on_key(&down());
    }
    let scrolled = drawn(&mut picker, 40, 5);
    assert!(scrolled[3].starts_with("> title 3 "), "{scrolled:?}");
    assert_eq!(
        highlighted(&scrolled).map(String::as_str),
        Some(scrolled[3].as_str())
    );

    // Scrolling stops once the last row is at the bottom of the window.
    for _ in 0..30 {
        picker.on_key(&down());
    }
    let end = drawn(&mut picker, 40, 5);
    assert!(end[1].starts_with("  title 17 "), "{end:?}");
    assert!(end[3].starts_with("> title 19 "), "{end:?}");
}

#[test]
fn a_page_moves_a_window_of_rows_less_one() {
    let rows = many(20);
    let mut picker = Picker::new(&rows);
    // Three rows of body, so a page is two rows: no row is skipped.
    drawn(&mut picker, 40, 5);

    picker.on_key(&key(KeyCode::PageDown, KeyModifiers::NONE));
    assert_eq!(marked(&mut picker, &rows, 40, 5), "title 2");
    picker.on_key(&key(KeyCode::PageUp, KeyModifiers::NONE));
    assert_eq!(marked(&mut picker, &rows, 40, 5), "title 0");
    picker.on_key(&key(KeyCode::PageUp, KeyModifiers::NONE));
    assert_eq!(
        marked(&mut picker, &rows, 40, 5),
        "title 0",
        "a page up on the first row stays"
    );

    picker.on_key(&key(KeyCode::End, KeyModifiers::NONE));
    picker.on_key(&key(KeyCode::PageUp, KeyModifiers::NONE));
    assert_eq!(marked(&mut picker, &rows, 40, 5), "title 17");
    picker.on_key(&key(KeyCode::PageDown, KeyModifiers::NONE));
    assert_eq!(marked(&mut picker, &rows, 40, 5), "title 19");
}

#[test]
fn a_narrow_terminal_cuts_the_title_and_keeps_the_recency() {
    let rows = rows(&[("a title far too long to fit", "just now")]);
    let mut picker = Picker::new(&rows);

    let drawn = drawn(&mut picker, 20, 4);

    let row = &drawn[1];
    assert_eq!(row, "> a title … just now");
    assert_eq!(display_width(row), 20);
}

#[test]
fn a_terminal_too_narrow_for_the_mark_keeps_the_recency_whole() {
    let rows = rows(&[("a title", "just now")]);
    let mut picker = Picker::new(&rows);

    let drawn = drawn(&mut picker, 8, 4);

    assert_eq!(drawn[1], "just now");
}

#[test]
fn wide_characters_take_their_own_columns_when_a_title_is_cut() {
    let rows = rows(&[("日本語のタイトルです", "5m ago")]);
    let mut picker = Picker::new(&rows);

    let drawn = drawn(&mut picker, 16, 4);

    // Two columns of mark, six of recency and a gap leave seven: three wide characters and the
    // ellipsis.
    assert_eq!(drawn[1], "> 日本語… 5m ago");
    assert_eq!(display_width(&drawn[1]), 16);
}

#[test]
fn an_emoji_is_one_grapheme_when_a_title_is_cut() {
    let rows = rows(&[("👩\u{200d}💻 coding all day", "5m ago")]);
    let mut picker = Picker::new(&rows);

    let drawn = drawn(&mut picker, 16, 4);

    assert_eq!(drawn[1], "> 👩\u{200d}💻 cod… 5m ago");
    assert_eq!(display_width(&drawn[1]), 16);
}

#[test]
fn the_hint_shortens_when_the_terminal_is_too_narrow_for_it() {
    let rows = three();
    let mut picker = Picker::new(&rows);

    let wide = drawn(&mut picker, display_width(HINT) as u16, 5);
    assert_eq!(wide[4], HINT);

    let narrow = drawn(&mut picker, display_width(HINT_SHORT) as u16, 5);
    assert_eq!(narrow[4], HINT_SHORT);

    // Narrower than even the short hint: it is cut, and never wraps onto the rows above.
    let tiny = drawn(&mut picker, 20, 5);
    assert!(tiny[4].starts_with("↑/↓ select"), "{tiny:?}");
    assert_eq!(display_width(&tiny[4]), 20);
}

#[test]
fn escape_sequences_in_a_stored_title_never_reach_the_terminal() {
    let rows = rows(&[("hello \u{1b}[31mred\u{1b}[0m\nworld", "5m ago")]);
    let mut picker = Picker::new(&rows);

    let drawn = drawn(&mut picker, 40, 4);

    assert!(drawn[1].starts_with("> hello red world "), "{drawn:?}");
    assert!(drawn[1].ends_with("5m ago"), "{drawn:?}");
    assert_eq!(display_width(&drawn[1]), 40);
}

#[test]
fn a_terminal_with_no_room_for_the_list_still_draws_the_title() {
    let rows = three();
    let mut picker = Picker::new(&rows);

    assert_eq!(drawn(&mut picker, 40, 1), [TITLE]);
    assert!(drawn(&mut picker, 0, 4).iter().all(String::is_empty));
    assert!(drawn(&mut picker, 40, 0).is_empty());
}

#[test]
fn drawing_twice_gives_the_same_buffer() {
    let rows = three();
    let mut picker = Picker::new(&rows);

    assert_eq!(drawn(&mut picker, 40, 5), drawn(&mut picker, 40, 5));
}

#[test]
fn a_wider_terminal_gives_the_whole_title_back() {
    let rows = rows(&[(
        "a title far too long to fit in a narrow terminal",
        "just now",
    )]);
    let mut picker = Picker::new(&rows);

    let narrow = drawn(&mut picker, 20, 4);
    let wide = drawn(&mut picker, 60, 4);

    assert!(narrow[1].contains('…'), "{narrow:?}");
    assert!(
        wide[1].starts_with("> a title far too long to fit"),
        "{wide:?}"
    );
    assert!(!wide[1].contains('…'), "{wide:?}");
}
