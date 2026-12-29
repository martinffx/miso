use super::*;
use ratatui::backend::{Backend, TestBackend};
use ratatui::buffer::Buffer;
use ratatui::layout::Position;
use ratatui::style::Modifier;
use std::sync::Mutex;

const WIDTH: u16 = 8;

/// An editor of `text` with the keyboard, on a clock the test moves.
fn focused(text: &str, shape: CursorShape, blink: bool) -> (TextEditor, Arc<Mutex<Instant>>) {
    let now = Arc::new(Mutex::new(Instant::now()));
    let reader = now.clone();
    let mut editor = editor().with_clock(Arc::new(move || *reader.lock().unwrap()));
    editor.paste(text);
    editor.set_focused(true);
    editor.set_cursor(CursorStyle { shape, blink });
    (editor, now)
}

/// What a frame draws, and where it puts the terminal's own cursor. A backend no frame moved the
/// cursor of says (0, 0), where no test expects one.
fn drawn(editor: &mut TextEditor) -> (Buffer, Option<Position>) {
    let mut terminal = ratatui::Terminal::new(TestBackend::new(WIDTH + 2, 5)).unwrap();
    let area = Rect::new(1, 1, WIDTH, 3);
    terminal.draw(|frame| editor.view(frame, area)).unwrap();
    let at = terminal.backend_mut().get_cursor_position().unwrap();
    let buffer = terminal.backend().buffer().clone();
    (buffer, (at != Position::ORIGIN).then_some(at))
}

#[test]
fn a_block_reverses_and_an_underline_underlines_the_cell_alone() {
    for (shape, modifier) in [
        (CursorShape::Block, Modifier::REVERSED),
        (CursorShape::Underline, Modifier::UNDERLINED),
    ] {
        let (mut editor, _) = focused("ab", shape, true);
        editor.edit(&EditAction::Move(Direction::Left));

        let (buffer, terminal_cursor) = drawn(&mut editor);

        let marked: Vec<_> = (0..buffer.area.width)
            .filter(|&x| buffer[(x, 1)].modifier.contains(modifier))
            .collect();
        assert_eq!(marked, [2], "{shape:?}");
        assert_eq!(buffer[(2, 1)].symbol(), "b");
        assert_eq!(buffer[(2, 1)].fg, default_theme().accent);
        assert_eq!(terminal_cursor, None);
    }
}

#[test]
fn a_bar_is_the_terminals_cursor_and_leaves_the_text_as_it_is() {
    let (mut editor, _) = focused("ab", CursorShape::Bar, true);
    editor.edit(&EditAction::Move(Direction::Left));

    let (with_bar, at) = drawn(&mut editor);
    editor.set_focused(false);
    let (without, none) = drawn(&mut editor);

    assert_eq!(at, Some(Position::new(2, 1)));
    assert_eq!(none, None, "an editor without the keyboard has no cursor");
    assert_eq!(with_bar, without);
}

#[test]
fn a_bar_follows_the_text_to_its_end_and_over_a_wrap() {
    for (text, at) in [
        ("", (1, 1)),
        ("ab", (3, 1)),
        ("ab\n", (1, 2)),
        ("abcd efgh", (5, 2)),
    ] {
        let (mut editor, _) = focused(text, CursorShape::Bar, true);
        assert_eq!(drawn(&mut editor).1, Some(at.into()), "{text:?}");
    }
}

#[test]
fn a_full_last_row_keeps_its_bar() {
    let (mut editor, _) = focused("abcdefgh", CursorShape::Bar, true);
    assert!(drawn(&mut editor).1.is_some());
}

#[test]
fn every_shape_blinks_only_when_told_to() {
    for shape in CursorShape::ALL {
        for blink in [true, false] {
            let (mut editor, now) = focused("ab", shape, blink);
            let shown = drawn(&mut editor);
            *now.lock().unwrap() += BLINK_PERIOD;
            let later = drawn(&mut editor);
            assert_eq!(later == shown, !blink, "{shape:?} {blink}");
            *now.lock().unwrap() += BLINK_PERIOD;
            assert_eq!(drawn(&mut editor), shown, "{shape:?} {blink}");
        }
    }
}
