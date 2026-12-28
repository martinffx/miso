//! Selections, cursors and held views across widths that draw a table's lines anew.

use super::*;
use crate::transcript::select_mode::{Motion, SelectMode};
use crate::transcript::selection::{Selection, SelectionUnit};
use Motion::{Left, LineEnd, LineStart, Up};
use SelectionUnit::{Character, Line as Lines};

/// A grid at `WIDE` and `WRAPPED`, records at `NARROW`, their labels stacked on their values.
const SOURCE: &str = "above text\n\n| Name | Notes |\n|---|---|\n\
    | alphabetical | one two three four five six |\n| betaparticle | seven eight nine ten eleven |\n\n\
    below text\n\nmore\n\nand more\n\nlast";
const WIDE: u16 = 60;
const WRAPPED: u16 = 40;
const NARROW: u16 = 18;

fn view(width: u16, height: u16) -> (View, Session) {
    let mut view = View::new(height);
    view.width = width;
    (view, session_of(vec![answer(SOURCE)]))
}

/// The row and cell where `needle` is first drawn.
#[track_caller]
fn cell(view: &mut View, session: &Session, needle: &str) -> (u16, u16) {
    let rows = view.all(session);
    let found = rows.iter().enumerate().find_map(|(row, line)| {
        let at = line.find(needle)?;
        Some((row as u16, line[..at].chars().count() as u16))
    });
    found.unwrap_or_else(|| panic!("no {needle:?} in {rows:?}"))
}

/// A selection from the start of `from` to the end of `to`.
fn drag(view: &mut View, session: &Session, from: &str, to: &str) -> Selection {
    let start = cell(view, session, from);
    let (row, column) = cell(view, session, to);
    let pinned = view.props(session);
    let position = Position::Latest;
    let mut selection = Selection::start(
        &mut view.cache,
        pinned,
        position,
        view.height,
        start,
        Character,
    )
    .expect("a selection");
    let end = (row, column + to.chars().count() as u16);
    selection.extend(&mut view.cache, position, view.height, end);
    selection
}

#[test]
fn a_resize_keeps_a_selection_with_both_ends_outside_the_table() {
    for (from, to) in [
        ("above", "above text"),
        ("below", "below text"),
        ("above", "below text"),
    ] {
        let (mut view, session) = view(WIDE, u16::MAX);
        let mut selection = drag(&mut view, &session, from, to);
        let before = selection.copied(&mut view.cache).unwrap().text;

        assert!(selection.resize(&mut view.cache, NARROW), "{from} {to}");

        let after = selection.copied(&mut view.cache).unwrap().text;
        assert!(after.starts_with(from) && after.ends_with(to), "{after:?}");
        assert_eq!(before.contains("alpha"), after.contains("alpha"));
    }
}

#[test]
fn a_resize_drops_a_selection_with_an_end_in_the_table() {
    for (from, to) in [
        ("above", "alpha"),
        ("beta", "below text"),
        ("alpha", "beta"),
        ("Name", "Notes"),
    ] {
        let (mut view, session) = view(WIDE, u16::MAX);
        let mut selection = drag(&mut view, &session, from, to);

        assert!(selection.resize(&mut view.cache, WIDE), "the same width");
        assert!(!selection.resize(&mut view.cache, NARROW), "{from} {to}");
    }
}

#[test]
fn a_held_view_stays_on_the_same_table_row_across_widths() {
    for (held, narrow) in [
        // The header, which records do not draw.
        ("Name", ["Name", "alphabetical"]),
        ("alpha", ["Name", "alphabetical"]),
        ("beta", ["Name", "betaparticle"]),
        ("below", ["below text", ""]),
    ] {
        let (mut view, session) = view(WIDE, 3);
        let row = view.all(&session).iter().position(|row| row.contains(held));
        let position = view.hold_row(&session, row.unwrap());

        view.width = NARROW;
        let rows = view.rows(&session, position);
        assert_eq!([rows[0].trim(), rows[1].trim()], narrow);
        view.width = WIDE;
        view.assert_top(&session, position, held);
    }
}

#[test]
fn a_view_held_inside_a_row_goes_to_the_rows_start_at_another_width() {
    let (mut view, session) = view(WRAPPED, 3);
    let all = view.all(&session);
    let first = all.iter().position(|row| row.contains("alpha")).unwrap();
    let position = view.hold_row(&session, first + 1);
    view.assert_top(&session, position, all[first + 1].as_str());

    view.width = NARROW;
    view.assert_top(&session, position, "Name");
    view.width = WIDE;
    view.assert_top(&session, position, "alpha");
    view.width = WRAPPED;
    view.assert_top(&session, position, all[first + 1].as_str());
}

/// Select mode in a view of the whole answer.
struct Cursor {
    view: View,
    session: Session,
    mode: SelectMode,
    selection: Selection,
}

impl Cursor {
    fn new(width: u16) -> Self {
        let (mut view, session) = view(width, 100);
        let pinned = view.props(&session);
        let (mode, selection) =
            SelectMode::start(&mut view.cache, pinned, Position::Latest, view.height).unwrap();
        Self {
            view,
            session,
            mode,
            selection,
        }
    }

    fn go(&mut self, motion: Motion) {
        self.mode.motion(
            &mut self.selection,
            &mut self.view.cache,
            Position::Latest,
            self.view.height,
            motion,
        );
    }

    /// Up to the first row holding `needle`, and to its start.
    fn up_to(&mut self, needle: &str) {
        let target = cell(&mut self.view, &self.session, needle).0;
        while self.row() > target {
            self.go(Up);
        }
        self.go(LineStart);
    }

    fn mark(&mut self) {
        self.mode
            .toggle_mark(&mut self.selection, &mut self.view.cache);
    }

    fn resize(&mut self, width: u16) {
        self.mode
            .resize(&mut self.selection, &mut self.view.cache, width);
        self.view.width = width;
    }

    /// The cursor's row of the whole transcript, and its cell in it.
    fn cell(&mut self) -> (u16, u16) {
        let cells = self
            .mode
            .cursor_cells(&self.selection, &mut self.view.cache, Position::Latest, 100)
            .unwrap();
        // The view is taller than the transcript, so its rows are the transcript's.
        (cells.y, cells.x)
    }

    fn row(&mut self) -> u16 {
        self.cell().0
    }

    /// What is drawn on the cursor's row.
    fn line(&mut self) -> String {
        let row = usize::from(self.row());
        self.view.all(&self.session)[row].clone()
    }

    fn copied(&mut self) -> Option<String> {
        self.selection
            .copied(&mut self.view.cache)
            .map(|copied| copied.text)
    }
}

#[test]
fn a_resize_keeps_the_cursor_and_mark_outside_the_table() {
    let mut cursor = Cursor::new(WIDE);
    cursor.up_to("below");
    cursor.mark();
    cursor.go(LineEnd);

    cursor.resize(NARROW);

    assert!(cursor.mode.has_mark());
    assert_eq!(cursor.copied().as_deref(), Some("below text"));
}

#[test]
fn a_resize_moves_a_cursor_in_the_table_to_the_start_of_its_row() {
    let mut cursor = Cursor::new(WIDE);
    cursor.up_to("beta");
    cursor.go(LineEnd);

    cursor.resize(NARROW);

    assert_eq!(cursor.line().trim(), "Name");
    let below = usize::from(cursor.row()) + 1;
    let value = cursor.view.all(&cursor.session)[below].clone();
    assert_eq!(value.trim(), "betaparticle");
    assert_eq!(cursor.copied(), None);
}

#[test]
fn a_resize_clears_the_mark_when_either_end_is_in_the_table() {
    for (mark, end) in [("alpha", "below"), ("below", "alpha"), ("beta", "alpha")] {
        let mut cursor = Cursor::new(WIDE);
        cursor.up_to(mark);
        cursor.mark();
        let target = cell(&mut cursor.view, &cursor.session, end).0;
        while cursor.row() > target {
            cursor.go(Up);
        }
        while cursor.row() < target {
            cursor.go(Motion::Down);
        }

        cursor.resize(NARROW);

        assert!(!cursor.mode.has_mark(), "{mark} {end}");
        assert_eq!(cursor.copied(), None, "{mark} {end}");
        let expected = if end == "below" { "below text" } else { "Name" };
        assert!(cursor.line().contains(expected), "{}", cursor.line());
    }
}

#[test]
fn a_resize_clears_a_mark_set_on_the_row_records_do_not_draw() {
    let mut cursor = Cursor::new(WIDE);
    cursor.up_to("Name");
    // The cursor keeps the header's number, which no record line has.
    cursor.resize(NARROW);
    cursor.mark();

    cursor.resize(WIDE);

    assert!(!cursor.mode.has_mark());
}

#[test]
fn home_and_end_take_the_drawn_line_of_a_record() {
    let mut cursor = Cursor::new(NARROW);
    let second = cell(&mut cursor.view, &cursor.session, "alphabetical").0;
    while cursor.row() > second {
        cursor.go(Up);
    }
    let line = cursor.line();
    assert_eq!(line.trim(), "alphabetical");

    cursor.go(LineEnd);
    cursor.go(LineStart);
    assert_eq!(cursor.row(), second);
    cursor.mark();
    cursor.go(LineEnd);

    assert_eq!(cursor.row(), second);
    assert_eq!(
        cursor.copied().as_deref().map(str::trim),
        Some("alphabetical")
    );
    cursor.go(Left);
    assert_eq!(cursor.row(), second);
}

#[test]
fn a_triple_click_takes_the_drawn_line_of_a_record() {
    let (mut view, session) = view(NARROW, u16::MAX);
    let (row, _) = cell(&mut view, &session, "alphabetical");
    let pinned = view.props(&session);

    let selection = Selection::start(
        &mut view.cache,
        pinned,
        Position::Latest,
        view.height,
        (row, 6),
        Lines,
    )
    .expect("a selection");

    let copied = selection.copied(&mut view.cache).unwrap();
    assert_eq!(copied.text.trim(), "alphabetical");
}
