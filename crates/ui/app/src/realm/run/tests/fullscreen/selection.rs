//! Fullscreen Mode: the mouse selection, from the press to the copy.

use super::mouse::{deliver, mouse, top_line, wheel_down, wheel_up};
use super::*;
use crate::realm::clipboard::{Clipboard, Delivery, TerminalCopy};
use miso_ui_components::transcript::selection::Copied;
use miso_ui_store::ui::CopyId;
use ratatui::style::Modifier;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;
use tuirealm::event::{MouseButton, MouseEventKind};
use unicode_width::UnicodeWidthStr;

mod footer;
mod keyboard;

const COPIED: &str = "Copied to clipboard";

#[derive(Default)]
struct Board {
    /// Every copy asked for, in order; a copy's id is its index.
    copied: Vec<Copied>,
    finished: Vec<Delivery>,
    /// Copies are answered as they are asked for, unless the test answers them itself.
    held: bool,
    fails: bool,
}

/// The test's clipboard, which the Runtime drains and the Transcript copies to.
#[derive(Clone, Default)]
struct Fake(Rc<RefCell<Board>>);

impl Fake {
    fn copied(&self) -> Vec<String> {
        let board = self.0.borrow();
        board
            .copied
            .iter()
            .map(|copied| copied.text.clone())
            .collect()
    }

    /// The only copy asked for.
    #[track_caller]
    fn only(&self) -> Copied {
        let board = self.0.borrow();
        assert_eq!(board.copied.len(), 1, "{:?}", board.copied);
        board.copied[0].clone()
    }

    fn answer(&self, id: usize, native: Result<(), &str>) {
        self.0.borrow_mut().finished.push(Delivery {
            id: CopyId(id as u64),
            native: native.map_err(String::from),
            terminal: TerminalCopy::NotAsked,
        });
    }
}

impl Clipboard for Fake {
    fn copy(&mut self, copied: Copied) -> CopyId {
        let (id, held, fails) = {
            let mut board = self.0.borrow_mut();
            board.copied.push(copied);
            (board.copied.len() - 1, board.held, board.fails)
        };
        if !held {
            self.answer(id, if fails { Err("boom") } else { Ok(()) });
        }
        CopyId(id as u64)
    }

    fn finished(&mut self) -> Vec<Delivery> {
        std::mem::take(&mut self.0.borrow_mut().finished)
    }
}

/// `harness` with a clipboard, its frame drawn.
fn with_clipboard(mut harness: UiHarness) -> (UiHarness, Fake) {
    let fake = Fake::default();
    *harness.model.clipboard.borrow_mut() = Some(Box::new(fake.clone()));
    harness.frame();
    (harness, fake)
}

fn selectable() -> (UiHarness, Fake) {
    with_clipboard(long_root(20))
}

type Cell = (u16, usize);

/// The cell where `needle` is first drawn.
#[track_caller]
fn at(harness: &UiHarness, needle: &str) -> Cell {
    let frame = harness.last_frame();
    let row = row_of(&frame, needle);
    let line = frame.lines().nth(row).unwrap();
    let before = &line[..line.find(needle).unwrap()];
    (u16::try_from(before.width()).unwrap(), row)
}

/// The cell just past `needle`.
#[track_caller]
fn after(harness: &UiHarness, needle: &str) -> Cell {
    let (column, row) = at(harness, needle);
    (column + u16::try_from(needle.width()).unwrap(), row)
}

fn press(harness: &mut UiHarness, (column, row): Cell) {
    mouse(
        harness,
        MouseEventKind::Down(MouseButton::Left),
        column,
        row,
    );
}

fn drag(harness: &mut UiHarness, (column, row): Cell) {
    mouse(
        harness,
        MouseEventKind::Drag(MouseButton::Left),
        column,
        row,
    );
}

fn release(harness: &mut UiHarness, (column, row): Cell) {
    mouse(harness, MouseEventKind::Up(MouseButton::Left), column, row);
}

fn click(harness: &mut UiHarness, cell: Cell) {
    press(harness, cell);
    release(harness, cell);
}

/// Press, drag and hold, then draw.
fn select(harness: &mut UiHarness, from: &str, to: &str) -> String {
    let (from, to) = (at(harness, from), after(harness, to));
    press(harness, from);
    drag(harness, to);
    harness.frame()
}

/// The text drawn highlighted above the Composer, a line for each row with some.
fn highlighted(harness: &UiHarness) -> String {
    let buffer = harness
        .model
        .terminal
        .as_ref()
        .unwrap()
        .buffer
        .as_ref()
        .unwrap();
    let frame = harness.last_frame();
    let composer = frame
        .lines()
        .position(|row| row.starts_with('─'))
        .unwrap_or(usize::from(buffer.area.height));
    (0..composer)
        .filter_map(|row| {
            let text: String = (0..buffer.area.width)
                .map(|column| &buffer[(column, row as u16)])
                .filter(|cell| cell.modifier.contains(Modifier::REVERSED))
                .map(|cell| cell.symbol())
                .collect();
            (!text.is_empty()).then_some(text)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn top(harness: &UiHarness) -> String {
    harness.last_frame().lines().next().unwrap().to_owned()
}

/// Whether a Composer row draws its cursor.
fn cursor_shows(harness: &UiHarness) -> bool {
    let buffer = harness
        .model
        .terminal
        .as_ref()
        .unwrap()
        .buffer
        .as_ref()
        .unwrap();
    let frame = harness.last_frame();
    let row = row_of(&frame, "> ") as u16;
    (0..buffer.area.width).any(|column| buffer[(column, row)].modifier.contains(Modifier::REVERSED))
}

/// Puts `turn` where the root's first is, and returns what was there.
fn swap_first_turn(harness: &mut UiHarness, mut turn: Turn) -> Turn {
    harness.model.update_published(|session| {
        std::mem::swap(&mut session.turns_mut_for_test()[0], &mut turn);
    });
    turn
}

/// Rewrites the text a selection over [`long_root`] is made on.
fn rewrite_the_answer(harness: &mut UiHarness) -> Turn {
    let changed = assistant_turn(&numbered("changed", 40), TurnStatus::Finalized);
    swap_first_turn(harness, changed)
}

/// A root with a running turn, held by nothing.
fn working() -> (UiHarness, Fake) {
    let mut harness = long_root(20);
    harness.model.update_published(|session| {
        session
            .turns_mut_for_test()
            .push(assistant_turn("working", TurnStatus::Streaming));
    });
    with_clipboard(harness)
}

#[test]
fn a_drag_highlights_and_the_release_copies_the_source() {
    let (mut harness, clipboard) = selectable();
    let idle = harness.last_frame();

    let selecting = select(&mut harness, "line 38", "line 39");
    assert_eq!(highlighted(&harness), "line 38\nline 39", "{selecting}");
    assert!(clipboard.copied().is_empty());
    assert_eq!(harness.frame(), selecting);

    let end = after(&harness, "line 39");
    release(&mut harness, end);
    assert_eq!(clipboard.copied(), ["line 38\nline 39"]);

    let done = settle(&mut harness);
    assert_eq!(highlighted(&harness), "", "{done}");
    assert!(done.contains(COPIED), "{done}");
    settle(&mut harness);
    assert_eq!(position(&harness), Position::Latest, "nothing arrived");
    assert_eq!(top(&harness), idle.lines().next().unwrap());
}

#[test]
fn a_click_selects_nothing_and_keeps_following() {
    // A drag within the pressed cell is still a click.
    for drags in [false, true] {
        let (mut harness, clipboard) = selectable();
        let cell = at(&harness, "line 38");

        press(&mut harness, cell);
        if drags {
            drag(&mut harness, cell);
        }
        harness.frame();
        assert_eq!(position(&harness), Position::Latest);
        release(&mut harness, cell);
        says(&mut harness, "something new");

        let frame = settle(&mut harness);
        assert!(frame.contains("something new"), "{frame}");
        assert_eq!(position(&harness), Position::Latest);
        assert_eq!(highlighted(&harness), "");
        assert!(clipboard.copied().is_empty());
    }
}

#[test]
fn a_selection_of_only_the_break_between_blocks_copies_nothing_and_goes() {
    let mut harness = fullscreen(20);
    harness.root(Session::new());
    says(&mut harness, "first");
    says(&mut harness, "second");
    let (mut harness, clipboard) = with_clipboard(harness);
    let from = after(&harness, "first");
    let (_, row) = at(&harness, "second");

    press(&mut harness, from);
    drag(&mut harness, (0, row));
    release(&mut harness, (0, row));
    let held_at = position(&harness);
    assert_ne!(held_at, Position::Latest, "something was selected");
    harness.key(Key::Esc);

    assert!(clipboard.copied().is_empty());
    assert_eq!(
        position(&harness),
        Position::Latest,
        "Esc was free to follow"
    );
}

#[test]
fn output_during_a_selection_moves_nothing_and_changes_nothing_selected() {
    let (mut harness, clipboard) = selectable();
    let before = select(&mut harness, "line 38", "line 39");

    let original = rewrite_the_answer(&mut harness);
    says(&mut harness, "something new");
    let during = harness.frame();

    assert_eq!(top(&harness), before.lines().next().unwrap());
    assert!(during.contains(NEW), "{during}");
    assert!(!during.contains("something new"), "{during}");
    assert!(!during.contains("changed"), "{during}");
    assert_eq!(highlighted(&harness), "line 38\nline 39");

    let end = after(&harness, "line 39");
    release(&mut harness, end);
    assert_eq!(clipboard.copied(), ["line 38\nline 39"]);
    swap_first_turn(&mut harness, original);
    // The live view shows the same text at the top, and stays held: there is more below.
    let done = settle(&mut harness);
    assert_eq!(top(&harness), before.lines().next().unwrap(), "{done}");
    assert!(done.contains(NEW), "{done}");
    assert_ne!(position(&harness), Position::Latest);
}

#[test]
fn a_drag_in_a_scrolled_up_view_leaves_it_where_it_is() {
    let (mut harness, _) = selectable();
    wheel_up(&mut harness, 0);
    wheel_up(&mut harness, 0);
    let shown = top_line(&harness.frame());

    press(&mut harness, (2, 2));
    drag(&mut harness, (8, 3));
    let frame = harness.frame();

    assert_ne!(highlighted(&harness), "", "{frame}");
    assert_eq!(top_line(&frame), shown, "{frame}");
}

#[test]
fn a_double_click_takes_a_word_and_a_triple_click_its_line() {
    let (mut harness, clipboard) = selectable();
    let cell = at(&harness, "38");

    click(&mut harness, cell);
    press(&mut harness, cell);
    harness.frame();
    assert_eq!(highlighted(&harness), "38");
    release(&mut harness, cell);
    settle(&mut harness);

    press(&mut harness, cell);
    harness.frame();
    assert_eq!(highlighted(&harness), "line 38");
    release(&mut harness, cell);
    settle(&mut harness);

    assert_eq!(clipboard.copied(), ["38", "line 38"]);
}

#[test]
fn clicks_apart_in_time_or_place_are_single() {
    let (mut harness, clipboard) = selectable();
    let cell = at(&harness, "38");

    click(&mut harness, cell);
    harness.advance(Duration::from_millis(400));
    click(&mut harness, cell);
    harness.advance(Duration::from_millis(399));
    click(&mut harness, (cell.0 + 1, cell.1));
    harness.frame();

    assert_eq!(highlighted(&harness), "");
    assert!(clipboard.copied().is_empty());

    // Just inside the interval, on the same cell, is a second click.
    harness.advance(Duration::from_millis(399));
    click(&mut harness, (cell.0 + 1, cell.1));
    assert_eq!(clipboard.copied(), ["38"]);
}

#[test]
fn a_drag_ends_the_click_sequence() {
    let (mut harness, clipboard) = selectable();
    let cell = at(&harness, "38");
    press(&mut harness, cell);
    drag(&mut harness, (cell.0 + 1, cell.1));
    release(&mut harness, (cell.0 + 1, cell.1));
    settle(&mut harness);

    click(&mut harness, cell);

    assert_eq!(clipboard.copied(), ["3"]);
}

#[test]
fn typing_or_pasting_over_a_selection_clears_it_and_reaches_the_draft() {
    let (mut harness, clipboard) = selectable();
    select(&mut harness, "line 38", "line 39");

    harness.key(Key::Char('h'));
    harness.frame();
    assert_eq!(highlighted(&harness), "");
    assert_eq!(harness.model.composer_text(), "h");

    select(&mut harness, "line 38", "line 39");
    let paste = tuirealm::event::Event::Paste("i".to_string());
    harness
        .model
        .app
        .get_component_mut(&Id::Composer)
        .unwrap()
        .on(&paste);
    harness.frame();
    assert_eq!(highlighted(&harness), "");
    assert_eq!(harness.model.composer_text(), "hi");

    // The release after it copies nothing.
    let end = at(&harness, "line 39");
    release(&mut harness, end);
    assert!(clipboard.copied().is_empty());
}

#[test]
fn ctrl_c_over_a_selection_clears_it_and_interrupts_as_usual() {
    let (mut harness, _) = working();
    select(&mut harness, "line 38", "line 39");

    harness.ctrl_c();

    assert!(cancels(&harness.commands()));
    harness.frame();
    assert_eq!(highlighted(&harness), "");
}

#[test]
fn esc_clears_the_selection_then_follows_then_cancels() {
    let (mut harness, _) = working();
    select(&mut harness, "line 38", "line 39");
    let held_at = position(&harness);

    harness.key(Key::Esc);
    assert_eq!(position(&harness), held_at);
    assert!(harness.commands().is_empty());
    harness.frame();
    assert_eq!(highlighted(&harness), "");

    harness.key(Key::Esc);
    assert_eq!(position(&harness), Position::Latest);
    assert!(harness.commands().is_empty());

    harness.key(Key::Esc);
    assert!(cancels(&harness.commands()));
}

#[test]
fn esc_clears_the_selection_before_a_picker_a_pending_sequence_and_a_locked_composer() {
    let (mut harness, _) = selectable();
    harness.key(Key::Char('/'));
    harness.frame();
    select(&mut harness, "line 38", "line 39");
    harness.key(Key::Esc);
    assert!(harness.model.ui.borrow().select(picker_open).is_some());
    harness.frame();
    assert_eq!(highlighted(&harness), "");
    harness.key(Key::Esc);
    harness.key(Key::Backspace);

    let pending = |harness: &UiHarness| {
        harness
            .model
            .ui
            .borrow()
            .select(miso_ui_store::ui::pending)
            .is_some()
    };
    harness.key_with_modifiers(Key::Char('x'), KeyModifiers::CONTROL);
    harness.frame();
    select(&mut harness, "line 38", "line 39");
    harness.key(Key::Esc);
    assert!(pending(&harness));
    harness.key(Key::Esc);

    for ch in "hello".chars() {
        harness.key(Key::Char(ch));
    }
    harness.key(Key::Enter);
    harness.commands();
    settle(&mut harness);
    select(&mut harness, "line 38", "line 39");
    harness.key(Key::Esc);
    assert!(harness.commands().is_empty());
}

#[test]
fn a_page_key_that_clears_a_selection_scrolls_the_text_it_showed() {
    let (mut harness, _) = selectable();
    select(&mut harness, "line 38", "line 39");
    let before = top_line(&harness.last_frame());
    says(&mut harness, &numbered("later", 40));
    harness.frame();

    key_in_view(&mut harness, Key::PageDown);
    let frame = harness.frame();

    // It stops at the end of what was selected from, not at the end of what has arrived.
    assert_ne!(position(&harness), Position::Latest);
    assert_eq!(top_line(&frame), before, "{frame}");
    assert!(frame.contains(NEW), "{frame}");
    assert_eq!(highlighted(&harness), "");
}

#[test]
fn a_copy_that_fails_keeps_the_highlight_and_says_why() {
    let (mut harness, clipboard) = selectable();
    clipboard.0.borrow_mut().fails = true;
    select(&mut harness, "line 38", "line 39");
    let end = after(&harness, "line 39");
    release(&mut harness, end);

    let frame = settle(&mut harness);
    assert!(frame.contains("Copy failed: boom"), "{frame}");
    assert_eq!(highlighted(&harness), "line 38\nline 39", "{frame}");
    // A later drag event does not reopen it.
    let elsewhere = at(&harness, "line 30");
    drag(&mut harness, elsewhere);
    harness.frame();
    assert_eq!(highlighted(&harness), "line 38\nline 39");

    harness.key(Key::Esc);
    harness.frame();
    assert_eq!(highlighted(&harness), "");
}

#[test]
fn a_result_for_another_copy_leaves_the_one_that_waits() {
    let (mut harness, clipboard) = selectable();
    clipboard.0.borrow_mut().held = true;
    select(&mut harness, "line 38", "line 39");
    let end = after(&harness, "line 39");
    release(&mut harness, end);
    settle(&mut harness);
    assert_eq!(highlighted(&harness), "line 38\nline 39", "it waits");

    // A second press while it waits starts another selection.
    select(&mut harness, "line 30", "line 31");
    let end = after(&harness, "line 31");
    release(&mut harness, end);
    clipboard.answer(0, Ok(()));
    settle(&mut harness);
    assert_eq!(highlighted(&harness), "line 30\nline 31");

    clipboard.answer(1, Ok(()));
    settle(&mut harness);
    assert_eq!(highlighted(&harness), "");
}

#[test]
fn a_result_that_arrives_after_the_selection_is_gone_does_nothing() {
    let (mut harness, clipboard) = selectable();
    clipboard.0.borrow_mut().held = true;
    select(&mut harness, "line 38", "line 39");
    let end = after(&harness, "line 39");
    release(&mut harness, end);
    harness.key(Key::Esc);
    let held_at = position(&harness);

    clipboard.answer(0, Err("boom"));
    let frame = settle(&mut harness);

    assert_eq!(highlighted(&harness), "", "{frame}");
    // With the selection gone, the view follows again as any view at its end does.
    assert_ne!(held_at, Position::Latest);
    assert_eq!(position(&harness), Position::Latest);
}

/// The time one row of edge scrolling takes.
const SCROLL_STEP: Duration = Duration::from_millis(16);

#[test]
fn edge_scrolling_moves_a_row_every_second_tick_however_often_it_comes() {
    let (mut harness, _) = selectable();
    let from = at(&harness, "line 35");
    press(&mut harness, from);
    drag(&mut harness, (0, 0));
    harness.frame();
    let first = top_line(&harness.last_frame());
    let moved_after = |harness: &mut UiHarness, ms| {
        harness.advance(Duration::from_millis(ms));
        harness.tick();
        harness.frame();
        first - top_line(&harness.last_frame())
    };

    assert_eq!(
        moved_after(&mut harness, 8),
        1,
        "the first Tick on the edge"
    );
    assert_eq!(moved_after(&mut harness, 8), 1, "half a step later");
    assert_eq!(moved_after(&mut harness, 8), 2);
    assert_eq!(
        moved_after(&mut harness, 100),
        3,
        "a late Tick moves one row"
    );
}

#[test]
fn a_late_tick_does_not_make_edge_scrolling_skip_the_next_row() {
    let (mut harness, _) = selectable();
    let from = at(&harness, "line 35");
    press(&mut harness, from);
    drag(&mut harness, (0, 0));
    harness.frame();
    let first = top_line(&harness.last_frame());
    let moved_after = |harness: &mut UiHarness, by| {
        harness.advance(by);
        harness.tick();
        harness.frame();
        first - top_line(&harness.last_frame())
    };
    assert_eq!(moved_after(&mut harness, FRAME_INTERVAL), 1);

    // The row's first Tick ran 1 ms late, so the second comes only 15.7 ms after it.
    assert_eq!(moved_after(&mut harness, FRAME_INTERVAL), 1);
    let early = FRAME_INTERVAL - Duration::from_millis(1);
    assert_eq!(moved_after(&mut harness, early), 2);
}

#[test]
fn a_still_pointer_on_an_edge_scrolls_until_the_end() {
    let (mut harness, _) = selectable();
    let from = at(&harness, "line 35");
    press(&mut harness, from);
    drag(&mut harness, (0, 0));
    harness.frame();
    let first = top_line(&harness.last_frame());

    for moved in 1..=3 {
        harness.advance(SCROLL_STEP);
        harness.tick();
        harness.frame();
        assert_eq!(top_line(&harness.last_frame()), first - moved);
    }
    // What scrolls into view under the pointer is selected.
    assert!(highlighted(&harness).starts_with(&format!("line {}", first - 3)));

    for _ in 0..80 {
        harness.advance(SCROLL_STEP);
        harness.tick();
    }
    let at_top = harness.frame();
    assert!(at_top.contains("version: "), "{at_top}");
    let held_at = position(&harness);
    harness.advance(SCROLL_STEP);
    harness.tick();
    assert_eq!(position(&harness), held_at);
    assert_eq!(harness.frame(), at_top);

    // And down again, from the view's last row, stopping at the end.
    let last = row_of(&at_top, BACK.split(' ').next().unwrap()) - 1;
    drag(&mut harness, (40, last));
    for _ in 0..80 {
        harness.advance(SCROLL_STEP);
        harness.tick();
        harness.frame();
    }
    let at_end = harness.frame();
    assert!(at_end.contains("line 40"), "{at_end}");
    assert_ne!(
        position(&harness),
        Position::Latest,
        "a selection never follows"
    );
}

#[test]
fn a_drag_along_an_edge_row_or_a_wheel_turn_does_not_scroll() {
    let (mut harness, _) = selectable();
    let shown = top_line(&harness.last_frame());
    press(&mut harness, (2, 0));
    drag(&mut harness, (6, 0));
    harness.frame();
    harness.advance(SCROLL_STEP);
    harness.tick();
    harness.frame();
    assert_eq!(top_line(&harness.last_frame()), shown);

    // Off its row and back: now it scrolls.
    drag(&mut harness, (6, 1));
    drag(&mut harness, (6, 0));
    harness.frame();
    harness.advance(SCROLL_STEP);
    harness.tick();
    harness.frame();
    assert_eq!(top_line(&harness.last_frame()), shown - 1);

    // The wheel stops it until the pointer is dragged again, and keeps the selection.
    wheel_up(&mut harness, 0);
    harness.frame();
    harness.advance(SCROLL_STEP);
    harness.tick();
    harness.frame();
    assert_eq!(top_line(&harness.last_frame()), shown - 4);
    assert_ne!(highlighted(&harness), "");

    drag(&mut harness, (6, 0));
    harness.advance(SCROLL_STEP);
    harness.tick();
    harness.frame();
    assert_eq!(top_line(&harness.last_frame()), shown - 5);
}

#[test]
fn the_wheel_scrolls_the_pinned_text() {
    let (mut harness, _) = selectable();
    select(&mut harness, "line 38", "line 39");
    says(&mut harness, "something new");

    for _ in 0..3 {
        wheel_down(&mut harness, 0);
    }
    let frame = settle(&mut harness);

    assert!(!frame.contains("something new"), "{frame}");
    assert_ne!(position(&harness), Position::Latest);
    assert_eq!(highlighted(&harness), "line 38\nline 39");
}

#[test]
fn a_prompt_that_arrives_mid_drag_leaves_the_selection_to_be_copied() {
    let (mut harness, clipboard) = selectable();
    select(&mut harness, "line 28", "line 29");
    let root = harness.root.unwrap();

    harness.waiting(
        root,
        vec![simple_call(uuid::Uuid::new_v4(), "Approval test")],
    );
    let prompting = harness.frame();
    assert_eq!(harness.focus(), Some(Id::Approval));
    assert_eq!(highlighted(&harness), "line 28\nline 29", "{prompting}");

    let end = after(&harness, "line 29");
    release(&mut harness, end);
    assert_eq!(clipboard.copied(), ["line 28\nline 29"]);
    settle(&mut harness);
    assert_eq!(highlighted(&harness), "");
    assert_eq!(harness.focus(), Some(Id::Approval));
}

#[test]
fn a_modal_and_the_permissions_panel_end_the_selection() {
    for open in [
        (|harness: &mut UiHarness| harness.open_picker(PickerKind::Help)) as fn(&mut UiHarness),
        |harness| harness.open_permissions(),
    ] {
        let (mut harness, clipboard) = selectable();
        select(&mut harness, "line 38", "line 39");
        let end = after(&harness, "line 39");

        open(&mut harness);
        harness.frame();
        harness.tick();
        harness.key(Key::Esc);
        harness.frame();
        release(&mut harness, end);
        harness.frame();

        assert_eq!(highlighted(&harness), "");
        assert!(clipboard.copied().is_empty());
        // The UI Store was told, so Esc is free to follow.
        harness.key(Key::Esc);
        assert_eq!(position(&harness), Position::Latest);
    }
}

#[test]
fn a_prompt_that_fills_the_frame_ends_the_selection() {
    let (mut harness, _) = with_clipboard(long_root(8));
    select(&mut harness, "line 40", "line 40");
    assert_eq!(highlighted(&harness), "line 40");
    let root = harness.root.unwrap();

    harness.waiting(
        root,
        vec![simple_call(uuid::Uuid::new_v4(), "Approval test")],
    );
    harness.frame();
    harness.clear_waiting(root);
    let back = harness.frame();

    assert_eq!(highlighted(&harness), "", "{back}");
}

#[test]
fn another_viewed_agent_ends_the_selection() {
    let (mut harness, clipboard) = with_clipboard(viewing_a_child(DisplayMode::Fullscreen));
    let child = harness.model.screen().viewed();
    let view = |harness: &mut UiHarness, agent| {
        harness
            .model
            .ui
            .borrow_mut()
            .dispatch(miso_ui_store::ui::UiAction::Inspect(agent));
    };
    select(&mut harness, "child line 38", "child line 39");
    assert_eq!(highlighted(&harness), "child line 38\nchild line 39");
    let end = after(&harness, "child line 39");

    view(&mut harness, None);
    release(&mut harness, end);
    harness.frame();
    assert_eq!(highlighted(&harness), "");
    assert!(clipboard.copied().is_empty());

    view(&mut harness, child);
    harness.frame();
    assert_eq!(highlighted(&harness), "");
    // Esc is the child view's again.
    harness.key(Key::Esc);
    assert!(harness.model.screen().viewed().is_none());
}

#[test]
fn a_new_session_ends_the_selection() {
    let (mut harness, _) = selectable();
    select(&mut harness, "line 38", "line 39");
    let mut next = Session::new();
    next.turns_mut_for_test()
        .push(assistant_turn(&numbered("line", 40), TurnStatus::Streaming));

    harness.root(next);
    harness.frame();

    assert_eq!(highlighted(&harness), "");
    harness.commands();
    harness.key(Key::Esc);
    assert!(cancels(&harness.commands()));
}

#[test]
fn a_resize_keeps_the_same_text_selected() {
    let (mut harness, clipboard) = selectable();
    select(&mut harness, "line 38", "line 39");

    harness.model.terminal.as_mut().unwrap().width = 30;
    harness.model.terminal.as_mut().unwrap().screen_height = Some(24);
    let frame = harness.frame();

    assert_eq!(highlighted(&harness), "line 38\nline 39", "{frame}");
    let end = after(&harness, "line 39");
    release(&mut harness, end);
    assert_eq!(clipboard.copied(), ["line 38\nline 39"]);
}

#[test]
fn a_release_outside_the_view_copies_to_its_edge() {
    let (mut harness, clipboard) = selectable();
    let from = at(&harness, "line 39");

    press(&mut harness, from);
    drag(&mut harness, (10, 19));
    release(&mut harness, (10, 19));

    assert_eq!(clipboard.copied().len(), 1);
    assert!(clipboard.copied()[0].starts_with("line 39\nline 40"));
}

#[test]
fn after_the_wheel_a_release_copies_what_was_dragged_over() {
    let (mut harness, clipboard) = selectable();
    select(&mut harness, "line 36", "line 37");
    let end = after(&harness, "line 37");

    wheel_up(&mut harness, 0);
    harness.frame();
    release(&mut harness, end);

    assert_eq!(clipboard.copied(), ["line 36\nline 37"]);
}

#[test]
fn a_release_that_never_comes_is_ended_by_the_next_press() {
    let (mut harness, clipboard) = selectable();
    select(&mut harness, "line 30", "line 31");
    assert_eq!(highlighted(&harness), "line 30\nline 31");

    let cell = at(&harness, "line 38");
    press(&mut harness, cell);
    harness.frame();
    assert_eq!(highlighted(&harness), "");
    release(&mut harness, cell);
    assert!(clipboard.copied().is_empty());
    settle(&mut harness);
    assert_eq!(position(&harness), Position::Latest);

    // A lost release of a bare press is ended by a key, and the view follows again.
    // Not a second click on the same cell.
    harness.advance(Duration::from_secs(1));
    press(&mut harness, cell);
    says(&mut harness, "something new");
    let pressed = harness.frame();
    assert!(!pressed.contains("something new"), "pinned: {pressed}");
    let h = tuirealm::event::KeyEvent::from(Key::Char('h'));
    deliver(&mut harness, tuirealm::event::Event::Keyboard(h));
    assert!(harness.frame().contains("something new"));
}

#[test]
fn a_press_on_the_follow_control_follows_and_selects_nothing() {
    let (mut harness, clipboard) = selectable();
    select(&mut harness, "line 38", "line 39");
    says(&mut harness, "something new");
    let control = row_of(&harness.frame(), NEW);

    press(&mut harness, (3, control));
    let frame = harness.frame();

    assert_eq!(position(&harness), Position::Latest);
    assert!(frame.contains("something new"), "{frame}");
    assert_eq!(highlighted(&harness), "");
    drag(&mut harness, (9, control - 3));
    release(&mut harness, (9, control - 3));
    assert!(clipboard.copied().is_empty());
}

#[test]
fn the_composers_cursor_stays_visible_during_a_selection() {
    let (mut harness, _) = selectable();
    assert!(cursor_shows(&harness));

    select(&mut harness, "line 38", "line 39");

    assert!(cursor_shows(&harness));
    assert_eq!(harness.focus(), Some(Id::Composer));
}

#[test]
fn scrollback_modes_child_view_takes_no_selection() {
    let (mut harness, clipboard) = with_clipboard(viewing_a_child(DisplayMode::Scrollback));
    let plain = harness.last_frame();

    let frame = select(&mut harness, "child line 38", "child line 39");
    let end = after(&harness, "child line 39");
    release(&mut harness, end);

    assert_eq!(frame, plain);
    assert_eq!(highlighted(&harness), "");
    assert!(clipboard.copied().is_empty());
}

/// A root whose answer draws without its Markdown delimiters.
fn formatted() -> (UiHarness, Fake) {
    let mut harness = long_root(20);
    says(&mut harness, "Some **bold** and `code` words");
    with_clipboard(harness)
}

fn formatted_copy() -> Copied {
    Copied {
        text: "bold and code".into(),
        markdown: Some("**bold** and `code`".into()),
    }
}

#[test]
fn a_mouse_copy_of_formatted_prose_carries_its_text_and_markdown() {
    let (mut harness, clipboard) = formatted();

    select(&mut harness, "bold", "code");
    let end = after(&harness, "code");
    release(&mut harness, end);

    assert_eq!(clipboard.only(), formatted_copy());
}

#[test]
fn a_keyboard_copy_of_formatted_prose_carries_its_text_and_markdown() {
    let (mut harness, clipboard) = formatted();
    let key = |harness: &mut UiHarness, code, modifiers| {
        let key = tuirealm::event::KeyEvent::new(code, modifiers);
        deliver(harness, tuirealm::event::Event::Keyboard(key));
        harness.frame();
    };

    // Select mode's cursor starts on the last line, which is the formatted one.
    key(&mut harness, Key::Char(' '), KeyModifiers::CONTROL);
    key(&mut harness, Key::Home, KeyModifiers::NONE);
    for _ in 0.."Some ".len() {
        key(&mut harness, Key::Right, KeyModifiers::NONE);
    }
    key(&mut harness, Key::Char(' '), KeyModifiers::NONE);
    for _ in 1.."bold and code".len() {
        key(&mut harness, Key::Right, KeyModifiers::NONE);
    }
    key(&mut harness, Key::Enter, KeyModifiers::NONE);

    assert_eq!(clipboard.only(), formatted_copy());
}
