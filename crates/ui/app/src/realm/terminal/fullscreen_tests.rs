//! Fullscreen Mode at the byte level: every way out gives the shell back once, and the whole
//! screen is Miso's while it runs.

use super::*;
use std::cell::{Cell, RefCell};
use std::num::NonZeroU16;
use std::panic::{AssertUnwindSafe, catch_unwind};

thread_local! {
    static OUTPUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static SIZE: Cell<(u16, u16)> = const { Cell::new((40, 10)) };
    /// A write containing this fails, to stop a start half way.
    static BROKEN: Cell<Option<&'static str>> = const { Cell::new(None) };
}

struct Pipe;

impl Write for Pipe {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let written = String::from_utf8_lossy(bytes).into_owned();
        if BROKEN.get().is_some_and(|broken| written.contains(broken)) {
            return Err(io::Error::other("broken pipe"));
        }
        OUTPUT.with(|out| out.borrow_mut().extend_from_slice(bytes));
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

const SCREEN: Screen = Screen {
    size: || Ok(SIZE.get()),
    cursor: || Ok((0, 0)),
};

fn output() -> String {
    OUTPUT.with(|out| String::from_utf8_lossy(&std::mem::take(&mut *out.borrow_mut())).into_owned())
}

/// Fullscreen Mode never asks where the cursor is: a terminal slow to answer would end the UI.
fn start(keyboard: bool) -> io::Result<RealmTerminal<Pipe>> {
    let screen = Screen {
        cursor: || Err(io::Error::other("the cursor was asked for")),
        ..SCREEN
    };
    RealmTerminal::fullscreen(|| Pipe, screen, keyboard)
}

/// Buttons (1000) and drags (1002), reported in SGR form (1006); never every pointer move (1003).
const MOUSE_ON: &str = "\x1b[?1000h\x1b[?1002h\x1b[?1006h";
const MOUSE_OFF: &str = "\x1b[?1006l\x1b[?1002l\x1b[?1000l";

/// Everything a start writes, with keyboard flags.
fn started() -> String {
    format!("\x1b[?1049h\x1b[2J{MOUSE_ON}\x1b[?2004h\x1b[6 q\x1b[>1u")
}

/// Everything a whole run writes when nothing is drawn: the mouse is released while the
/// alternate screen is still shown.
fn whole_run() -> String {
    format!(
        "{}{MOUSE_OFF}\x1b[<1u\x1b[?1049l\x1b[?2004l\x1b[0 q\x1b[?25h",
        started()
    )
}

/// What a kitty-protocol terminal remembers of the bytes: the screen shown, the keyboard flags of
/// each of its two screens, and bracketed paste.
#[derive(Debug, Default, PartialEq)]
struct Shell {
    alternate: bool,
    /// Pushed keyboard flags, of the main screen and of the alternate one.
    flags: [usize; 2],
    /// Pops with nothing of Miso's to pop: they would take the shell's own flags.
    stray_pops: usize,
    paste: bool,
    entered: usize,
    left: usize,
}

impl Shell {
    fn after(bytes: &str) -> Self {
        let mut shell = Self::default();
        for sequence in bytes.split('\x1b') {
            let stack = usize::from(shell.alternate);
            if sequence.starts_with("[?1049h") {
                shell.alternate = true;
                shell.entered += 1;
            } else if sequence.starts_with("[?1049l") {
                shell.alternate = false;
                shell.left += 1;
            } else if sequence.starts_with("[?2004h") {
                shell.paste = true;
            } else if sequence.starts_with("[?2004l") {
                shell.paste = false;
            } else if sequence.starts_with("[>") && sequence.contains('u') {
                shell.flags[stack] += 1;
            } else if sequence.starts_with("[<") && sequence.contains('u') {
                match shell.flags[stack].checked_sub(1) {
                    Some(rest) => shell.flags[stack] = rest,
                    None => shell.stray_pops += 1,
                }
            }
        }
        shell
    }
}

/// The shell as it was, after one visit to the alternate screen.
const GIVEN_BACK: Shell = Shell {
    alternate: false,
    flags: [0, 0],
    stray_pops: 0,
    paste: false,
    entered: 1,
    left: 1,
};

#[test]
fn start_enters_the_alternate_screen_then_pushes_that_screens_keyboard_flags() {
    let terminal = start(true).unwrap();

    assert_eq!(output(), started());
    drop(terminal);
}

#[test]
fn quit_then_drop_gives_the_shell_back_once() {
    let mut terminal = start(true).unwrap();

    terminal.restore().unwrap();
    terminal.restore().unwrap();
    drop(terminal);

    let bytes = output();
    assert_eq!(bytes, whole_run());
    assert_eq!(Shell::after(&bytes), GIVEN_BACK);
}

#[test]
fn quit_alone_releases_the_mouse() {
    let mut terminal = start(true).unwrap();

    terminal.restore().unwrap();

    assert_eq!(output(), whole_run());
    std::mem::forget(terminal);
}

#[test]
fn drop_alone_pops_the_keyboard_flags_before_leaving_the_alternate_screen() {
    drop(start(true).unwrap());

    let bytes = output();
    assert_eq!(bytes, whole_run());
    assert_eq!(Shell::after(&bytes), GIVEN_BACK);
}

#[test]
fn a_panic_gives_the_shell_back() {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let _terminal = start(true).unwrap();
        panic!("boom");
    }));

    assert!(result.is_err());
    let bytes = output();
    assert_eq!(bytes, whole_run());
    assert_eq!(Shell::after(&bytes), GIVEN_BACK);
}

#[test]
fn a_hard_exit_gives_the_shell_back() {
    let terminal = start(true).unwrap();

    restore_modes_to(&mut Pipe, DisplayMode::Fullscreen).unwrap();
    // The process ends here, so nothing is dropped.
    std::mem::forget(terminal);

    let bytes = output();
    assert_eq!(bytes, whole_run());
    assert_eq!(Shell::after(&bytes), GIVEN_BACK);
}

#[test]
fn a_hard_exit_in_scrollback_mode_leaves_the_alternate_screen_before_popping() {
    output();

    restore_modes_to(&mut Pipe, DisplayMode::Scrollback).unwrap();

    assert_eq!(output(), "\x1b[?1049l\x1b[<1u\x1b[?2004l\x1b[0 q\x1b[?25h");
}

#[test]
fn scrollback_mode_sends_no_mouse_mode() {
    let mut terminal =
        RealmTerminal::over(|| Pipe, SCREEN, Rect::new(0, 0, 40, 8)).expect("a terminal");
    // As a started one, which has modes to give back.
    terminal.restored = false;

    terminal.set_inspection(true).unwrap();
    drop(terminal);

    let bytes = output();
    assert!(bytes.contains("\x1b[?2004l"), "{bytes:?}");
    assert!(!bytes.contains("\x1b[?100"), "{bytes:?}");
}

#[test]
fn a_terminal_without_keyboard_flags_has_none_popped() {
    drop(start(false).unwrap());

    assert_eq!(Shell::after(&output()), GIVEN_BACK);
}

#[test]
fn a_start_that_fails_half_way_gives_the_shell_back() {
    BROKEN.set(Some("\x1b[?2004h"));

    let result = start(true);

    assert!(result.is_err());
    let bytes = output();
    assert_eq!(
        bytes,
        format!("\x1b[?1049h\x1b[2J{MOUSE_ON}{MOUSE_OFF}\x1b[?1049l\x1b[?2004l\x1b[0 q\x1b[?25h")
    );
    assert_eq!(Shell::after(&bytes), GIVEN_BACK);
}

fn draw(terminal: &mut RealmTerminal<Pipe>, text: &'static str) {
    // Fullscreen Mode reserves no rows, so the height asked for is not the height drawn.
    terminal
        .draw_with_height(3, |frame| {
            let rows = (0..frame.area().height).map(|row| Line::from(format!("{text} {row}")));
            frame.render_widget(Paragraph::new(rows.collect::<Vec<_>>()), frame.area());
        })
        .unwrap();
}

fn rows(text: &str, count: u16) -> Vec<String> {
    (0..count).map(|row| format!("{text} {row}")).collect()
}

fn shown(parser: &vt100::Parser) -> Vec<String> {
    let (_, width) = parser.screen().size();
    parser
        .screen()
        .rows(0, width.get())
        .map(|row| row.trim_end().to_string())
        .collect()
}

#[test]
fn a_resize_repaints_the_whole_screen_and_inserts_nothing() {
    let mut terminal = start(false).unwrap();
    let mut parser = vt100::Parser::new(
        NonZeroU16::new(10).unwrap(),
        NonZeroU16::new(40).unwrap(),
        100,
    );
    draw(&mut terminal, "frame");
    parser.process(output().as_bytes());
    assert_eq!(shown(&parser), rows("frame", 10));

    for (width, height) in [(20, 6), (50, 12)] {
        SIZE.set((width, height));
        parser.screen_mut().set_size(
            NonZeroU16::new(height).unwrap(),
            NonZeroU16::new(width).unwrap(),
        );
        // The same text again: only a full repaint can put it on a resized screen.
        draw(&mut terminal, "frame");
        let bytes = output();
        assert!(!bytes.contains('\n'), "{bytes:?}");
        parser.process(bytes.as_bytes());
        assert_eq!(shown(&parser), rows("frame", height));
    }
}

/// GNU screen by default, and tmux with `alternate-screen off`, ignore the alternate screen.
#[test]
fn the_first_frame_replaces_the_shells_text_where_the_alternate_screen_is_ignored() {
    let mut parser = vt100::Parser::new(
        NonZeroU16::new(10).unwrap(),
        NonZeroU16::new(40).unwrap(),
        100,
    );
    parser.process(["$ what the shell showed"; 10].join("\r\n").as_bytes());

    let mut terminal = start(false).unwrap();
    draw(&mut terminal, "frame");
    parser.process(output().replace("\x1b[?1049h", "").as_bytes());

    assert_eq!(shown(&parser), rows("frame", 10));
}

#[test]
fn inspection_is_ignored_and_history_is_refused_without_writing() {
    let mut terminal = start(false).unwrap();
    output();

    terminal.set_inspection(true).unwrap();
    terminal.set_inspection(false).unwrap();
    let inserted = terminal.insert_history(vec![Line::from("history")]);

    assert!(inserted.is_err());
    assert_eq!(output(), "");
}

#[test]
fn a_clipboard_sequence_is_written_verbatim() {
    let mut terminal = start(false).unwrap();
    output();

    terminal.write_clipboard("\x1b]52;c;aGVsbG8=\x07").unwrap();

    assert_eq!(output(), "\x1b]52;c;aGVsbG8=\x07");
}
