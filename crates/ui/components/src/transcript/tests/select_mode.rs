//! Keyboard motions in, the character under the cursor and copied text out.

use super::*;
use crate::transcript::select_mode::{Motion, SelectMode};
use crate::transcript::selection::Selection;
use Motion::{Down, Left, LineEnd, LineStart, PageDown, PageUp, Right, Up};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// Select mode in a view over one Session.
struct Walk {
    view: View,
    position: Position,
    mode: SelectMode,
    selection: Selection,
}

impl Walk {
    fn new(turns: Vec<Turn>) -> Self {
        Self::over(turns, View::new(20))
    }

    #[track_caller]
    fn over(turns: Vec<Turn>, mut view: View) -> Self {
        let session = session_of(turns);
        let (mode, selection) = start(&mut view, &session).expect("a cursor");
        Self {
            view,
            position: Position::Latest,
            mode,
            selection,
        }
    }

    fn go(&mut self, motions: &[Motion]) -> &mut Self {
        for motion in motions {
            self.position = self.mode.motion(
                &mut self.selection,
                &mut self.view.cache,
                self.position,
                self.view.height,
                *motion,
            );
        }
        self
    }

    fn mark(&mut self) -> &mut Self {
        self.mode
            .toggle_mark(&mut self.selection, &mut self.view.cache);
        self
    }

    fn rows(&mut self) -> Vec<String> {
        let layout = self.selection.lay_out(&mut self.view.cache);
        text(&layout.rows(self.position, self.view.height))
    }

    /// The cursor's cell as `(row, column)` of the view, which it must be in.
    #[track_caller]
    fn cell(&mut self) -> (u16, u16) {
        let cells = self
            .mode
            .cursor_cells(
                &self.selection,
                &mut self.view.cache,
                self.position,
                self.view.height,
            )
            .expect("the cursor is in view");
        assert!(cells.x + cells.width <= self.view.width, "{cells:?}");
        (cells.y, cells.x)
    }

    /// The row the cursor is on, and what is drawn there from its cell on.
    #[track_caller]
    fn under(&mut self) -> String {
        let (row, column) = self.cell();
        let line = self.rows()[usize::from(row)].clone();
        let mut left = 0;
        line.graphemes(true)
            .filter(|grapheme| {
                let at = left;
                left += grapheme.width();
                at >= usize::from(column)
            })
            .collect()
    }

    fn copied(&mut self) -> Option<String> {
        let copied = self.selection.copied(&mut self.view.cache);
        copied.map(|copied| copied.text)
    }
}

fn some(text: &str) -> Option<String> {
    Some(text.to_string())
}

fn start(view: &mut View, session: &Session) -> Option<(SelectMode, Selection)> {
    let pinned = view.props(session);
    SelectMode::start(&mut view.cache, pinned, Position::Latest, view.height)
}

#[test]
fn the_cursor_starts_at_the_start_of_the_last_row_with_text() {
    let mut walk = Walk::new(vec![user("go"), answer("first\nlast words\n\n")]);

    assert_eq!(walk.under(), "last words");
    assert_eq!(walk.copied(), None, "nothing is marked");
}

#[test]
fn there_is_no_cursor_without_text_or_rows() {
    let mut view = View::new(20);
    assert!(start(&mut view, &session_of(Vec::new())).is_none());

    let mut view = View::new(0);
    assert!(start(&mut view, &session_of(vec![answer("text")])).is_none());
}

#[test]
fn left_and_right_step_a_character_across_lines_and_turns_and_stop_at_the_ends() {
    let mut walk = Walk::new(vec![user("go"), answer("a日\n\nb")]);
    assert_eq!(walk.under(), "b");

    // Over the blank row, and over both cells of a wide character.
    assert_eq!(walk.go(&[Left]).under(), "日");
    assert_eq!(walk.go(&[Left]).under(), "a日");
    // Into the turn above, past the blank row between them.
    assert_eq!(walk.go(&[Left]).under(), "o");
    assert_eq!(walk.go(&[Left]).under(), "go");
    assert_eq!(walk.go(&[Left, Left]).under(), "go", "the first character");

    assert_eq!(walk.go(&[Right, Right]).under(), "a日");
    assert_eq!(walk.go(&[Right, Right]).under(), "b");
    assert_eq!(walk.go(&[Right]).under(), "b", "the last character");
}

#[test]
fn home_and_end_go_to_the_ends_of_the_line_across_its_soft_wraps() {
    let mut view = View::new(20);
    view.width = 12;
    let mut walk = Walk::over(vec![answer("before\nalpha beta gamma")], view);
    assert_eq!(walk.under(), "gamma");

    assert_eq!(walk.go(&[LineStart]).under(), "alpha");
    assert_eq!(walk.go(&[LineEnd]).under(), "a");
    assert_eq!(walk.cell().0, 3, "the last row of the line");
    assert_eq!(walk.go(&[LineStart]).under(), "alpha");
}

#[test]
fn up_and_down_keep_the_wanted_column_through_shorter_and_blank_rows() {
    let mut walk = Walk::new(vec![answer("abcdefgh\n\nij\nklmnopqr")]);
    assert_eq!(walk.under(), "klmnopqr");
    assert_eq!(walk.go(&[LineEnd]).under(), "r");

    assert_eq!(walk.go(&[Up]).under(), "j", "the end of a shorter row");
    assert_eq!(walk.go(&[Up]).under(), "h", "the blank row is passed");
    assert_eq!(walk.go(&[Up]).under(), "h", "the first row");
    assert_eq!(walk.go(&[Down, Down]).under(), "r");
    assert_eq!(walk.go(&[Down]).under(), "r", "the last row");

    // A step along the row takes another column as the wanted one.
    assert_eq!(walk.go(&[Left, Left, Up, Up]).under(), "fgh");
}

#[test]
fn down_passes_a_row_that_holds_only_the_rest_of_a_joined_emoji() {
    let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}\u{200d}\u{1f466}";
    let mut view = View::new(20);
    view.width = 20;
    let text = format!("abcdefghijklm{family}\nsix\nten");
    let mut walk = Walk::over(vec![answer(&text)], view);
    walk.go(&[Up, Up, Up]);
    assert_eq!(walk.cell().0, 0);

    for row in 1..=3 {
        assert_eq!(walk.go(&[Down]).cell().0, row);
    }
}

#[test]
fn up_stops_at_the_last_character_of_a_row_shorter_than_the_column() {
    let mut view = View::new(20);
    view.width = 12;
    let mut walk = Walk::over(vec![answer("alpha beta gamma-gam")], view);

    walk.go(&[LineEnd, Up]);

    assert_eq!(walk.cell(), (1, 6));
}

#[test]
fn a_page_is_the_view_less_one_row_and_the_view_follows_the_cursor() {
    let mut walk = Walk::over(vec![answer(&numbered("line", 30))], View::new(5));
    assert_eq!(walk.under(), "line 30");

    assert_eq!(walk.go(&[PageUp]).under(), "line 26");
    assert_eq!(walk.cell().0, 0);
    assert_eq!(walk.position, Position::Latest, "still in view");

    assert_eq!(walk.go(&[PageUp]).under(), "line 22");
    assert_eq!(walk.cell().0, 0);
    assert_eq!(walk.go(&[PageDown]).under(), "line 26");
    assert_eq!(walk.cell().0, 4);
    assert_eq!(walk.go(&[PageDown]).under(), "line 30");
    assert_eq!(walk.cell().0, 4);

    for _ in 0..20 {
        walk.go(&[PageUp]);
    }
    assert_eq!(walk.under(), "line 1");
}

#[test]
fn every_motion_scrolls_a_view_of_one_row_to_the_cursor() {
    let mut walk = Walk::over(vec![answer("one\ntwo\nsix")], View::new(1));

    assert_eq!(walk.go(&[Left]).under(), "o");
    assert_eq!(walk.go(&[LineStart]).under(), "two");
    assert_eq!(walk.go(&[Up]).under(), "one");
    assert_eq!(walk.go(&[Down]).under(), "two");
    assert_eq!(walk.go(&[LineEnd, Right]).under(), "six");
    assert_eq!(walk.go(&[PageUp]).under(), "two");
    assert_eq!(walk.go(&[PageDown]).under(), "six");
}

#[test]
fn a_mark_selects_through_the_character_under_the_cursor_either_way() {
    let mut walk = Walk::new(vec![answer("abc def")]);
    walk.go(&[Right]).mark();
    assert_eq!(walk.copied(), some("b"));

    walk.go(&[Right, Right, Right]);
    assert_eq!(walk.copied(), some("bc d"));
    walk.go(&[LineStart]);
    assert_eq!(walk.copied(), some("ab"));

    walk.mark();
    assert_eq!(walk.copied(), None, "a second Space takes the mark away");
    walk.go(&[Right]);
    assert_eq!(walk.copied(), None);
}

#[test]
fn a_character_with_no_width_neither_stops_the_cursor_nor_is_lost() {
    let mut walk = Walk::new(vec![answer("a\u{200b}b\u{200b}")]);
    walk.mark();

    walk.go(&[Right, Right, Right]);

    assert_eq!(walk.copied(), some("a\u{200b}b\u{200b}"));
    walk.cell();
    walk.go(&[Left, Left, Left]);
    assert_eq!(walk.copied(), some("a"));
}

#[test]
fn a_character_with_no_width_that_no_row_shows_is_still_passed_over_and_selected() {
    // Two cells of room: "ab" fills the row, the space is dropped, U+200B joins the row.
    let mut view = View::new(20);
    view.width = 5;
    let mut walk = Walk::over(vec![answer("ab \u{200b} cd")], view);
    walk.go(&[LineStart]).mark();

    walk.go(&[Right, Right]);
    assert_eq!(walk.cell(), (0, 4));
    walk.go(&[Right]);
    assert_eq!(walk.copied(), some("ab \u{200b}"));
    walk.cell();
    // It is at the third column, so Down lands on the second row's last character.
    walk.go(&[Down]);
    assert_eq!(walk.under(), "d");
    walk.go(&[Up, Right, Right, Right, Right, Right, Right]);
    assert_eq!(walk.copied(), some("ab \u{200b} cd"));
}

#[test]
fn a_resize_keeps_the_cursor_on_its_character() {
    let mut walk = Walk::new(vec![answer("alpha beta gamma delta")]);
    for _ in 0..6 {
        walk.go(&[Right]);
    }
    assert_eq!(walk.under(), "beta gamma delta");

    walk.selection.pinned.width = 12;

    assert_eq!(walk.under(), "beta");
    assert_eq!(walk.go(&[Right]).under(), "eta");
}

#[test]
fn a_mark_and_cursor_keep_their_characters_when_entries_are_added_above_and_below() {
    let mut walk = Walk::new(vec![answer("alpha beta")]);
    walk.mark().go(&[Motion::Right, Motion::Right]);
    let selected = walk.copied();

    walk.selection
        .pinned
        .session
        .edit_for_test(|session| surround(session, answer("earlier"), answer("later")));

    assert_eq!(walk.copied(), selected);
    assert_eq!(walk.under(), "pha beta");
    assert_eq!(walk.go(&[Motion::Right]).under(), "ha beta");
}
