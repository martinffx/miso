//! Cells in, copied text and highlighted rects out.

use super::*;
use crate::transcript::selection::{Copied, Selection, SelectionUnit};
use SelectionUnit::{Character, Line as Lines, Word};
use ratatui::layout::Rect;
use unicode_width::UnicodeWidthStr;

/// A selection in a view over one Session, following its output unless a test holds it.
struct Selecting {
    view: View,
    session: Session,
    position: Position,
}

impl Selecting {
    fn new(turns: Vec<Turn>) -> Self {
        Self::over(session_of(turns), View::new(20))
    }

    fn over(session: Session, view: View) -> Self {
        Self {
            view,
            session,
            position: Position::Latest,
        }
    }

    fn rows(&mut self) -> Vec<String> {
        self.view.rows(&self.session, self.position)
    }

    /// The row and cell where `needle` is first drawn.
    #[track_caller]
    fn cell(&mut self, needle: &str) -> (u16, u16) {
        let rows = self.rows();
        cell_in(&rows, needle)
    }

    /// The cell just past `needle`.
    #[track_caller]
    fn after(&mut self, needle: &str) -> (u16, u16) {
        let (row, column) = self.cell(needle);
        (row, column + needle.width() as u16)
    }

    fn start(&mut self, cell: (u16, u16), unit: SelectionUnit) -> Option<Selection> {
        let pinned = self.view.props(&self.session);
        Selection::start(
            &mut self.view.cache,
            pinned,
            self.position,
            self.view.height,
            cell,
            unit,
        )
    }

    fn extend(&mut self, selection: &mut Selection, cell: (u16, u16)) {
        selection.extend(&mut self.view.cache, self.position, self.view.height, cell);
    }

    fn drag(&mut self, from: (u16, u16), to: (u16, u16), unit: SelectionUnit) -> Selection {
        let mut selection = self.start(from, unit).expect("a selection");
        self.extend(&mut selection, to);
        selection
    }

    fn copied(&mut self, from: (u16, u16), to: (u16, u16), unit: SelectionUnit) -> Option<String> {
        let selection = self.drag(from, to, unit);
        self.text(&selection)
    }

    fn text(&mut self, selection: &Selection) -> Option<String> {
        let copied = selection.copied(&mut self.view.cache);
        copied.map(|copied| copied.text)
    }

    fn highlighted(&mut self, selection: &Selection) -> Vec<Rect> {
        selection.highlighted(&mut self.view.cache, self.position, self.view.height)
    }

    /// The rows the pinned Session draws.
    fn pinned_rows(&mut self, selection: &Selection) -> Vec<String> {
        let layout = selection.lay_out(&mut self.view.cache);
        text(&layout.rows(self.position, self.view.height))
    }
}

#[track_caller]
fn cell_in(rows: &[String], needle: &str) -> (u16, u16) {
    rows.iter()
        .enumerate()
        .find_map(|(row, line)| {
            let at = line.find(needle)?;
            Some((row as u16, line[..at].width() as u16))
        })
        .unwrap_or_else(|| panic!("no {needle:?} in {rows:?}"))
}

fn some(text: &str) -> Option<String> {
    Some(text.to_string())
}

fn two_turns() -> Vec<Turn> {
    vec![user("go now"), answer("alpha beta gamma\nsecond line")]
}

#[test]
fn a_drag_across_turns_copies_the_source_with_the_blank_row_between() {
    let mut view = Selecting::new(two_turns());
    let (from, to) = (view.cell("now"), view.after("second"));

    assert_eq!(
        view.copied(from, to, Character),
        some("now\n\nalpha beta gamma\nsecond")
    );
}

#[test]
fn a_backward_drag_takes_the_cell_under_the_pointer_and_leaves_the_pressed_one() {
    let mut view = Selecting::new(two_turns());
    let (pressed, pointer) = (view.cell("gamma"), view.cell("now"));

    assert_eq!(
        view.copied(pressed, pointer, Character),
        some("now\n\nalpha beta ")
    );
}

#[test]
fn joined_blocks_copy_on_lines_of_their_own() {
    let skill = ToolItem::fixture(
        "skill",
        r#"{"name":"review","arguments":"all of it"}"#,
        ToolItemStatus::Completed,
        Some(fixture_tool_result(
            ToolItemStatus::Completed,
            String::new(),
        )),
    )
    .with_origin(ToolItemOrigin::user_context("skill"));
    let turn = Turn::User(
        UserTurn::for_test(Uuid::new_v4(), at(), &["please"], UserTurnStatus::Done)
            .with_tool_item(skill),
    );
    let mut view = Selecting::new(vec![turn]);
    let card = view.rows()[1].clone();
    let from = view.cell("please");

    let copied = view.copied(from, (1, 59), Character);

    // The card without its marker, one newline under the text.
    let header = card.chars().skip(2).collect::<String>();
    assert_eq!(copied, some(&format!("please\n{header}")));
}

#[test]
fn soft_wraps_are_not_copied_and_hard_breaks_are() {
    // A zero-width word after a full row, and spaces dropped where rows wrap.
    let source = "one two     three four\n\n    five ab \u{200b} six";
    // Markdown drops a typed indent; an entity draws the space.
    let typed = source.replace("\n    five", "\n&#32;   five");
    let mut view = Selecting::new(vec![answer(&typed)]);
    for width in [8, 9, 12, 60] {
        view.view.width = width;
        let rows = view.rows();
        let last = rows.len() as u16 - 1;

        assert_eq!(
            view.copied((0, 0), (last, width - 1), Character),
            some(source),
            "width {width}: {rows:?}"
        );
    }
}

#[test]
fn wide_characters_and_combining_marks_are_taken_whole() {
    let mut view = Selecting::new(vec![answer("日本語 e\u{301}x")]);
    // The second cell of 本 is 本.
    let (row, book) = view.cell("本");
    let x = view.cell("x");

    assert_eq!(
        view.copied((row, book + 1), x, Character),
        some("本語 e\u{301}")
    );
    assert_eq!(
        view.copied(x, (row, book), Character),
        some("本語 e\u{301}")
    );
}

#[test]
fn a_press_alone_selects_nothing() {
    let mut view = Selecting::new(two_turns());
    let at = view.cell("beta");

    let selection = view.drag(at, at, Character);

    assert!(selection.is_empty());
    assert_eq!(view.text(&selection), None);
    assert_eq!(view.highlighted(&selection), []);
}

#[test]
fn the_gutter_and_the_cells_past_a_line_are_its_ends() {
    // Markdown drops trailing spaces; an entity ends them.
    let mut view = Selecting::new(vec![answer("first  &#32;\nsecond")]);
    view.view.width = 9;
    let rows = view.rows();
    assert_eq!(rows.len(), 2, "{rows:?}");

    // Past the row's end: what the row shows, without the spaces the wrap dropped.
    assert_eq!(view.copied((0, 0), (0, 8), Character), some("first "));
    // From there, the dropped spaces go with what follows.
    assert_eq!(view.copied((1, 0), (0, 8), Character), some("  "));
    // With room for them the row shows them all.
    view.view.width = 60;
    assert_eq!(view.copied((0, 0), (0, 40), Character), some("first   "));
}

#[test]
fn the_last_column_is_the_end_of_a_row_that_fills_the_view() {
    let card = call("read", &"long/".repeat(20), ToolItemStatus::Completed, "");
    let mut view = Selecting::new(vec![assistant(TurnStatus::Finalized, vec![card])]);
    view.view.width = 30;
    let row = view.rows()[0].clone();
    assert!(
        row.width() > 30,
        "the header does not overrun the view: {row:?}"
    );

    let copied = view.copied((0, 2), (0, 29), Character).expect("text");

    assert!(copied.width() > 28, "{copied:?}");
    assert!(copied.ends_with(')'), "{copied:?}");
    // A press there starts at the end too.
    assert_eq!(view.copied((0, 29), (0, 29), Character), None);
    assert!(
        view.copied((0, 29), (0, 2), Character)
            .unwrap()
            .ends_with(')')
    );
}

#[test]
fn below_the_text_and_outside_the_view_are_its_end() {
    let mut view = Selecting::new(two_turns());
    let from = view.cell("second");

    assert_eq!(view.copied(from, (15, 0), Character), some("second line"));
    assert_eq!(view.copied(from, (900, 0), Character), some("second line"));

    // A short view: the row past it is its last row.
    view.view.height = 2;
    let from = view.cell("alpha");
    assert_eq!(
        view.copied(from, (9, 8), Character),
        some("alpha beta gamma\nsecond")
    );
}

#[test]
fn a_blank_row_between_blocks_is_the_start_of_the_block_below() {
    let mut view = Selecting::new(two_turns());
    let (go, alpha) = (view.cell("go"), view.cell("alpha"));
    let blank = (alpha.0 - 1, 9);

    // The newlines at the ends are not copied.
    assert_eq!(view.copied(go, blank, Character), some("go now"));
    let beta = view.cell("beta");
    assert_eq!(view.copied(blank, beta, Character), some("alpha "));
    assert_eq!(view.copied(blank, blank, Character), None);
}

#[test]
fn a_word_drag_takes_whole_words_either_way() {
    let mut view = Selecting::new(two_turns());
    let beta = view.cell("eta");
    let (alpha, gamma) = (view.cell("pha"), view.cell("amma"));

    assert_eq!(view.copied(beta, beta, Word), some("beta"));
    assert_eq!(view.copied(beta, gamma, Word), some("beta gamma"));
    assert_eq!(view.copied(beta, alpha, Word), some("alpha beta"));
    // Back on the first word, the selection is that word again.
    let mut selection = view.drag(beta, gamma, Word);
    view.extend(&mut selection, beta);
    assert_eq!(view.text(&selection), some("beta"));
    // Past a row's end the drag takes nothing more than the row shows.
    let past = view.after("second line");
    assert_eq!(
        view.copied(beta, (past.0, past.1 + 3), Word),
        some("beta gamma\nsecond line")
    );
    // The gutter is the row's start.
    let line = view.cell("second");
    assert_eq!(view.copied((line.0, 0), (line.0, 0), Word), some("second"));
}

#[test]
fn a_line_drag_takes_whole_logical_lines_either_way() {
    let mut view = Selecting::new(two_turns());
    view.view.width = 12;
    let (go, gamma, second) = (view.cell("go"), view.cell("gamma"), view.cell("second"));
    let past = (second.0, 11);

    // A wrapped line, with no newline after it.
    assert_eq!(view.copied(gamma, gamma, Lines), some("alpha beta gamma"));
    assert_eq!(
        view.copied(gamma, second, Lines),
        some("alpha beta gamma\nsecond line")
    );
    assert_eq!(
        view.copied(gamma, go, Lines),
        some("go now\n\nalpha beta gamma")
    );
    // A drag past a row's end still takes that row's line.
    assert_eq!(
        view.copied(gamma, past, Lines),
        some("alpha beta gamma\nsecond line")
    );
}

#[test]
fn a_double_or_triple_click_on_no_text_starts_nothing() {
    let mut view = Selecting::new(vec![user("go"), answer("one\n\ntwo")]);
    let (past, one) = (view.after("one"), view.cell("one"));
    let between_blocks = (one.0 - 1, 2);
    let empty_line = (one.0 + 1, 0);
    let below = (15, 2);

    for unit in [Word, Lines] {
        for cell in [past, between_blocks, empty_line, below] {
            assert!(view.start(cell, unit).is_none(), "{unit:?} at {cell:?}");
        }
    }
    assert!(
        Selecting::new(Vec::new())
            .start((0, 0), Character)
            .is_none()
    );
}

#[test]
fn only_the_selected_graphemes_on_screen_are_highlighted() {
    let mut view = Selecting::new(vec![user("go 日本"), answer("alpha\n\nbeta")]);
    let (from, to) = (view.cell("日"), view.after("be"));
    let selection = view.drag(from, to, Character);

    // Not the gutters, the blank rows or the padding.
    assert_eq!(
        view.highlighted(&selection),
        [
            Rect::new(5, 0, 4, 1),
            Rect::new(2, 2, 5, 1),
            Rect::new(2, 4, 2, 1),
        ]
    );

    // Rows are the view's: scrolled down, the first is out of sight.
    view.view.height = 3;
    assert_eq!(
        view.highlighted(&selection),
        [Rect::new(2, 0, 5, 1), Rect::new(2, 2, 2, 1)]
    );
}

#[test]
fn a_highlight_stops_at_the_views_edge() {
    let card = call("read", &"long/".repeat(20), ToolItemStatus::Completed, "");
    let mut view = Selecting::new(vec![assistant(TurnStatus::Finalized, vec![card])]);
    view.view.width = 30;
    let selection = view.drag((0, 2), (0, 29), Character);

    assert_eq!(view.highlighted(&selection), [Rect::new(2, 0, 28, 1)]);
}

#[test]
fn a_resize_keeps_the_same_text_selected() {
    let thought = Item::Reasoning(ReasoningItem::new(
        "weighing it",
        ReasoningItemStatus::Running,
    ));
    let turn = assistant(
        TurnStatus::Streaming,
        vec![
            call("read", &"long/".repeat(20), ToolItemStatus::Completed, ""),
            thought,
            says("alpha beta gamma delta"),
        ],
    );
    let mut view = Selecting::new(vec![turn]);
    view.view.width = 80;
    let (from, to) = (view.cell("weighing"), view.after("gamma"));
    let mut selection = view.drag(from, to, Character);
    let selected = view.text(&selection);
    assert_eq!(selected, some("weighing it\n\nalpha beta gamma"));

    for width in [14, 40, 80] {
        selection.pinned.width = width;
        view.view.width = width;

        assert_eq!(view.text(&selection), selected, "width {width}");
        assert_eq!(
            view.highlighted(&selection).first().map(|rect| rect.y),
            Some(cell_in(&view.pinned_rows(&selection), "we").0),
            "width {width}"
        );
    }
}

#[test]
fn what_arrives_changes_nothing_selected() {
    let running = call("read", "a.rs", ToolItemStatus::Running, "");
    let thought = Item::Reasoning(ReasoningItem::new(
        "weighing it",
        ReasoningItemStatus::Running,
    ));
    let turn = assistant(
        TurnStatus::Streaming,
        vec![says("alpha beta"), running, thought],
    );
    let mut view = Selecting::new(vec![turn]);
    let (from, to) = (view.cell("alpha"), view.after("weighing"));
    let selection = view.drag(from, to, Character);
    let selected = view.text(&selection);
    let rows = view.pinned_rows(&selection);
    let highlighted = view.highlighted(&selection);
    assert!(selected.is_some() && !highlighted.is_empty());

    // Text streams in, the card finishes, Ctrl+O shows bodies and the pulse blinks.
    append_text(&mut view.session, 0, 0, " and much more");
    edit_items(&mut view.session, 0, |items| {
        items[1] = Arc::new(call("read", "a.rs", ToolItemStatus::Completed, "body"));
    });
    push(&mut view.session, answer("later"));
    view.view.verbosity = Verbosity::Verbose;
    view.view.thinking_tick = 2;
    assert_ne!(view.rows(), rows);

    assert_eq!(view.text(&selection), selected);
    assert_eq!(view.pinned_rows(&selection), rows);
    assert_eq!(view.highlighted(&selection), highlighted);
}

#[test]
fn a_selection_copies_the_same_text_after_entries_are_added_above_and_below_it() {
    let mut view = Selecting::new(two_turns());
    let (from, to) = (view.cell("now"), view.after("second"));
    let selection = view.drag(from, to, Character);
    let selected = view.text(&selection);

    let mut selection = selection;
    selection
        .pinned
        .session
        .edit_for_test(|session| surround(session, user("earlier"), answer("later")));

    assert_eq!(view.text(&selection), selected);
    let rows = view.pinned_rows(&selection);
    let lit: Vec<_> = view.highlighted(&selection);
    assert_eq!(
        lit.first().map(|cells| cells.y),
        Some(cell_in(&rows, "now").0)
    );
    assert_eq!(
        lit.last().map(|cells| cells.y),
        Some(cell_in(&rows, "second").0)
    );
}

#[test]
fn selecting_lays_nothing_out_again() {
    let mut view = Selecting::new(two_turns());
    let before = layouts(&mut view.view, &view.session);
    let (from, to) = (view.cell("go"), view.after("second"));

    let selection = view.drag(from, to, Character);
    assert!(!view.highlighted(&selection).is_empty());
    assert_eq!(
        view.text(&selection),
        some("go now\n\nalpha beta gamma\nsecond")
    );

    let pinned: Vec<_> = selection
        .lay_out(&mut view.view.cache)
        .layouts()
        .cloned()
        .collect();
    assert!(all_same(&before, &pinned));
    // Once it ends, only what changed in the meantime is laid out.
    append_text(&mut view.session, 1, 0, "!");
    let after = layouts(&mut view.view, &view.session);
    assert!(Arc::ptr_eq(&before[0], &after[0]));
    assert!(!Arc::ptr_eq(&before[1], &after[1]));
}

#[test]
fn holding_stops_at_the_end_without_following() {
    let mut session = session_of(vec![answer(&numbered("first", 9))]);
    let mut view = View::new(3);
    let props = view.props(&session);
    let layout = view.cache.lay_out(props);

    let up = layout.hold(Position::Latest, 3, -2);
    let end = layout.hold(up, 3, 100);
    let still = layout.hold(Position::Latest, 3, 0);
    for held in [end, still] {
        assert_ne!(held, Position::Latest);
        assert_eq!(text(&layout.rows(held, 3))[0], "  first 7");
    }
    assert_eq!(text(&layout.rows(up, 3))[0], "  first 5");

    push(&mut session, answer("more"));
    view.assert_top(&session, still, "first 7");
}

#[test]
fn a_selection_inside_a_quote_keeps_its_markers() {
    let mut view = Selecting::new(vec![answer("> quoted **words**\n> > deeper")]);
    for width in [16, 60] {
        view.view.width = width;
        let (from, to) = (view.cell("quoted"), view.after("deeper"));

        assert_eq!(
            view.copied(from, to, Character),
            some("> quoted words\n>\n> > deeper"),
            "width {width}"
        );
    }
}

#[test]
fn a_selection_across_an_answer_and_a_tool_card_marks_only_the_answer() {
    let card = call("read", "a*b\\c.rs", ToolItemStatus::Completed, "");
    let turn = assistant(TurnStatus::Finalized, vec![says("- one\n  - two"), card]);
    let mut view = Selecting::new(vec![turn]);
    let header = view.rows().last().unwrap()[4..].to_string();
    let from = view.cell("one");

    let copied = view.copied(from, (15, 59), Character);

    assert!(header.contains("a*b\\c.rs"), "{header:?}");
    assert_eq!(copied, some(&format!("- one\n  - two\n\n{header}")));
}

#[test]
fn code_alone_copies_as_it_is_written() {
    let code = "value ** 2 \\n\n  a \\\\ b";
    let mut view = Selecting::new(vec![answer(&format!(
        "> ```\n> {}\n> ```",
        code.replace('\n', "\n> ")
    ))]);
    let (from, to) = (view.cell("value"), view.after("b"));

    assert_eq!(view.copied(from, to, Character), some(code));
}

#[test]
fn a_user_message_and_a_tool_card_copy_their_asterisks_and_backslashes() {
    let typed = "**not bold** \\*.rs\n- not a list";
    let card = call("read", "src\\*.rs", ToolItemStatus::Completed, "");
    let mut view = Selecting::new(vec![
        user(typed),
        assistant(TurnStatus::Finalized, vec![card]),
    ]);
    let header = view.rows().last().unwrap()[4..].to_string();
    let from = view.cell("**not");

    let copied = view.copied(from, (15, 59), Character);

    assert_eq!(copied, some(&format!("{typed}\n\n{header}")));
}

#[test]
fn a_drag_over_a_table_copies_a_pipe_table_whatever_its_layout() {
    let table = "| Name | State |\n|---|---:|\n| parser | done |\n| writer | open |";
    let source = format!("Before\n\n{table}\n\nAfter");
    for width in [12, 60] {
        let mut view = Selecting::new(vec![answer(&source)]);
        view.view.width = width;
        let (from, to) = (view.cell("Before"), view.after("After"));

        assert_eq!(
            view.copied(from, to, Character),
            some(&source),
            "width {width}"
        );
        let (from, to) = (view.cell("parser"), view.after("parser"));
        assert_eq!(view.copied(from, to, Character), some("parser"));
    }
}

/// Both forms of a drag from the first `from` to the end of `to`.
#[track_caller]
fn both(turns: Vec<Turn>, from: &str, to: &str) -> Copied {
    let mut view = Selecting::new(turns);
    let (from, to) = (view.cell(from), view.after(to));
    let selection = view.drag(from, to, Character);
    selection.copied(&mut view.view.cache).expect("a copy")
}

#[test]
fn a_formatted_answer_copies_as_text_and_markdown() {
    let copied = both(vec![answer("> **bold** and `code`")], "bold", "code");

    assert_eq!(copied.text, "> bold and code");
    assert_eq!(copied.markdown.as_deref(), Some("> **bold** and `code`"));
}

#[test]
fn what_draws_as_typed_alone_has_no_markdown() {
    let code = both(vec![answer("```\nvalue ** 2\n```")], "value", "** 2");
    assert_eq!(code.markdown, None);

    let typed = both(vec![user("*as typed*")], "*as", "typed*");
    assert_eq!(typed.text, "*as typed*");
    assert_eq!(typed.markdown, None);
}

#[test]
fn what_draws_as_typed_beside_an_answer_stays_literal() {
    let turns = vec![user("*log* <tag>\n- ```"), answer("**Answer**")];

    let copied = both(turns, "*log*", "Answer");

    let markdown = copied.markdown.expect("markdown");
    assert_eq!(markdown, "````\n*log* <tag>\n- ```\n````\n\n**Answer**");
    assert_eq!(
        crate::markdown::render_html(&markdown),
        "<pre><code>*log* &lt;tag&gt;\n- ```\n</code></pre>\n<p><strong>Answer</strong></p>\n"
    );
}
