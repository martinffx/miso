//! An unchanged frame writes nothing, and what else reaches the terminal is never assumed away.

use super::*;
use crate::realm::terminal::{MisoTerminal, RealmTerminal};
use ratatui::widgets::Paragraph;
use std::cell::{Cell as Counter, RefCell};

thread_local! {
    static OUTPUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static FLUSHES: Counter<usize> = const { Counter::new(0) };
}

struct Pipe;

impl Write for Pipe {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        OUTPUT.with(|out| out.borrow_mut().extend_from_slice(bytes));
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        FLUSHES.set(FLUSHES.get() + 1);
        Ok(())
    }
}

const SCREEN: Screen = Screen {
    size: || Ok((20, 4)),
    cursor: || Ok((0, 0)),
};
const HIDE: &str = "\x1b[?25l";
const SHOW: &str = "\x1b[?25h";

/// What was written and how often it was flushed since the last call.
fn taken() -> (String, usize) {
    let bytes = OUTPUT.with(|out| std::mem::take(&mut *out.borrow_mut()));
    (String::from_utf8(bytes).unwrap(), FLUSHES.replace(0))
}

/// A terminal that has drawn `hello` once.
fn drawn() -> RealmTerminal<Pipe> {
    let mut terminal = RealmTerminal::fullscreen(|| Pipe, SCREEN, false).unwrap();
    text(&mut terminal, "hello");
    taken();
    terminal
}

fn text(terminal: &mut RealmTerminal<Pipe>, text: &str) {
    terminal
        .draw(|frame| frame.render_widget(Paragraph::new(text), frame.area()))
        .unwrap();
}

#[test]
fn a_frame_equal_to_the_last_writes_and_flushes_nothing() {
    let mut terminal = drawn();

    text(&mut terminal, "hello");

    assert_eq!(taken(), (String::new(), 0));
}

#[test]
fn the_first_frame_hides_the_cursor() {
    let mut terminal = RealmTerminal::fullscreen(|| Pipe, SCREEN, false).unwrap();
    taken();

    text(&mut terminal, "");

    let (written, flushes) = taken();
    assert_eq!(written, HIDE);
    assert!(flushes > 0);
}

#[test]
fn a_changed_frame_is_flushed_with_the_cursor_hidden_again() {
    let mut terminal = drawn();

    text(&mut terminal, "help!");

    let (written, flushes) = taken();
    assert!(written.contains("p!"), "{written:?}");
    assert!(written.ends_with(HIDE), "{written:?}");
    assert!(flushes > 0);
}

#[test]
fn a_raw_write_between_frames_has_the_cursor_hidden_again() {
    let mut terminal = drawn();
    terminal.write_clipboard(SHOW).unwrap();
    assert_eq!(taken(), (SHOW.to_string(), 1));

    text(&mut terminal, "hello");

    assert_eq!(taken().0, HIDE);
    text(&mut terminal, "hello");
    assert_eq!(taken(), (String::new(), 0));
}

#[test]
fn a_cursor_a_frame_showed_is_hidden_by_the_next_without_one() {
    let mut terminal = drawn();
    terminal
        .draw(|frame| {
            frame.render_widget(Paragraph::new("hello"), frame.area());
            frame.set_cursor_position((1, 1));
        })
        .unwrap();
    assert!(taken().0.contains(SHOW));

    text(&mut terminal, "hello");

    assert_eq!(taken().0, HIDE);
}

/// Draws `text` with the cursor shown at `at`.
fn with_cursor(terminal: &mut RealmTerminal<Pipe>, text: &str, at: (u16, u16)) {
    terminal
        .draw(|frame| {
            frame.render_widget(Paragraph::new(text), frame.area());
            frame.set_cursor_position(at);
        })
        .unwrap();
}

#[test]
fn a_shown_cursor_that_stays_where_it_was_writes_nothing() {
    let mut terminal = drawn();
    with_cursor(&mut terminal, "hello", (1, 1));
    assert_eq!(taken().0, format!("{SHOW}\x1b[2;2H"));

    with_cursor(&mut terminal, "hello", (1, 1));
    assert_eq!(taken(), (String::new(), 0));

    with_cursor(&mut terminal, "hello", (2, 1));
    assert_eq!(taken().0, "\x1b[2;3H", "a move alone");
}

#[test]
fn a_changed_frame_hides_a_shown_cursor_while_its_cells_are_written() {
    let mut terminal = drawn();
    with_cursor(&mut terminal, "hello", (1, 1));
    taken();

    with_cursor(&mut terminal, "help!", (1, 1));

    let written = taken().0;
    assert!(written.starts_with(HIDE), "{written:?}");
    assert!(written.contains("p!"), "{written:?}");
    assert!(
        written.ends_with(&format!("{SHOW}\x1b[2;2H")),
        "{written:?}"
    );
}

#[test]
fn a_raw_write_between_frames_has_a_shown_cursor_placed_again() {
    let mut terminal = drawn();
    with_cursor(&mut terminal, "hello", (1, 1));
    terminal.write_clipboard("x").unwrap();
    taken();

    with_cursor(&mut terminal, "hello", (1, 1));

    assert_eq!(taken().0, format!("{SHOW}\x1b[2;2H"));
}

/// Each of these reaches the terminal without going through a frame.
#[test]
fn every_other_operation_forgets_that_the_cursor_is_hidden() {
    type Operation = fn(&mut ScreenBackend<Pipe>) -> io::Result<()>;
    let operations: [(&str, Operation); 8] = [
        ("show_cursor", |b| b.show_cursor()),
        ("clear", |b| b.clear()),
        ("clear_region", |b| b.clear_region(ClearType::CurrentLine)),
        ("append_lines", |b| b.append_lines(1)),
        ("set_cursor_position", |b| b.set_cursor_position((0, 0))),
        ("scroll_region_up", |b| b.scroll_region_up(0..2, 1)),
        ("scroll_region_down", |b| b.scroll_region_down(0..2, 1)),
        ("write", |b| b.write_all(b"x")),
    ];
    for (name, operation) in operations {
        let mut backend = ScreenBackend::new(Pipe, SCREEN);
        backend.hide_cursor().unwrap();
        operation(&mut backend).unwrap();
        Backend::flush(&mut backend).unwrap();
        taken();

        backend.hide_cursor().unwrap();

        assert_eq!(taken().0, HIDE, "after {name}");
    }
}

#[test]
fn the_terminal_says_whether_it_wrote_since_it_was_last_asked() {
    let mut terminal = drawn();
    assert!(
        terminal.take_screen_changed(),
        "the start and the first frame"
    );

    text(&mut terminal, "hello");
    assert!(!terminal.take_screen_changed());

    text(&mut terminal, "help!");
    assert!(terminal.take_screen_changed());
    assert!(!terminal.take_screen_changed());
}
