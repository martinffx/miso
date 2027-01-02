//! Select mode's cursor and mark over a [`Selection`]: where the cursor starts, how it moves and
//! what a mark selects.
//!
//! Derived from OpenAI Codex, `codex-rs/tui/src/transcript_view/select_mode.rs` and
//! `select_mode/motion.rs` at commit af74524125 (Apache-2.0, see `LICENSE-CODEX`). Modified for
//! Miso: the arrows, Home, End and the page keys are the only motions; counts, word and block
//! motions, tables, links and history pages are left out.

use super::cache::{TranscriptCache, TranscriptProps};
use super::position::{Placed, Position, TranscriptLayout};
use super::selection::{End, Selection, SelectionUnit};
use super::text::TextLayout;
use ratatui::layout::Rect;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motion {
    Left,
    Right,
    Up,
    Down,
    LineStart,
    LineEnd,
    PageUp,
    PageDown,
}

/// The cursor is on a character, named by its place in the text rather than by a cell: one with
/// no width has none. While the cursor's entry is gone it is not drawn and does not move, and a
/// mark or cursor whose entry is gone selects nothing.
#[derive(Clone, Copy)]
pub struct SelectMode {
    cursor: End,
    mark: Option<End>,
    /// The column Up and Down look for, kept until the cursor moves along a row.
    column: Option<u16>,
}

/// A character the cursor can be on: an entry and the offset of its text.
type Stop = (usize, usize);

impl SelectMode {
    /// Puts the cursor at the start of the last row of the view that has text, or of the nearest
    /// one above it. `None` when there is none, or the view has no rows.
    pub fn start(
        cache: &mut TranscriptCache,
        pinned: TranscriptProps,
        position: Position,
        height: u16,
    ) -> Option<(Self, Selection)> {
        if height == 0 {
            return None;
        }
        let layout = cache.lay_out(pinned.clone());
        if layout.entries().is_empty() {
            return None;
        }
        let bottom = layout.top(position, height) + usize::from(height);
        let cursor = (0..bottom).rev().find_map(|row| {
            let (index, text_row) = layout.locate(row);
            if layout.is_gap(index) {
                return None;
            }
            let text = text_of(layout, index);
            let source = text.source(text_row?);
            (!source.is_empty()).then(|| End::at(layout, index, source.start))
        })?;
        let mode = Self {
            cursor,
            mark: None,
            column: None,
        };
        let selection = Selection {
            pinned,
            unit: SelectionUnit::Character,
            origin: cursor..cursor,
            head: cursor..cursor,
        };
        Some((mode, selection))
    }

    /// Moves the cursor, and returns the Position that shows it.
    pub fn motion(
        &mut self,
        selection: &mut Selection,
        cache: &mut TranscriptCache,
        position: Position,
        height: u16,
        motion: Motion,
    ) -> Position {
        let layout = selection.lay_out(cache);
        let Some(from) = stop(layout, self.cursor) else {
            return position;
        };
        let text = text_of(layout, from.0);
        // A page keeps one row of the last view, as in Codex.
        let page = height.saturating_sub(1).max(1);
        let column = self
            .column
            .take()
            .unwrap_or_else(|| text.position_of(from.1).1);
        let mut along_rows = |down, rows| {
            self.column = Some(column);
            vertical(layout, from, down, rows, column)
        };
        let (index, offset) = match motion {
            Motion::Up => along_rows(false, 1),
            Motion::Down => along_rows(true, 1),
            Motion::PageUp => along_rows(false, page),
            Motion::PageDown => along_rows(true, page),
            Motion::Left => before(layout, from).unwrap_or(from),
            Motion::Right => after(layout, from).unwrap_or(from),
            Motion::LineStart => (from.0, text.drawn_line(from.1).start),
            Motion::LineEnd => (from.0, text.previous_grapheme(text.drawn_line(from.1).end)),
        };
        let text = text_of(layout, index);
        self.cursor = End::at(layout, index, offset);
        let Placed { top, gap, .. } = layout.entries()[index];
        let position = layout.reveal(position, height, top + gap + text.position_of(offset).0);
        self.select(selection, cache);
        position
    }

    /// Moves to another width. A cursor in a table goes to the start of its row, and the mark
    /// is cleared if either of them was in one.
    pub fn resize(&mut self, selection: &mut Selection, cache: &mut TranscriptCache, width: u16) {
        if selection.pinned.width == width {
            return;
        }
        let layout = selection.lay_out(cache);
        let cursor_in_table = self.cursor.in_table(layout);
        if cursor_in_table || self.mark.is_some_and(|mark| mark.in_table(layout)) {
            self.mark = None;
        }
        if cursor_in_table {
            self.cursor.character = 0;
            self.column = None;
        }
        selection.pinned.width = width;
        self.select(selection, cache);
    }

    /// Sets the mark at the cursor, or takes it away.
    pub fn toggle_mark(&mut self, selection: &mut Selection, cache: &mut TranscriptCache) {
        self.mark = match self.mark {
            Some(_) => None,
            None => Some(self.cursor),
        };
        self.select(selection, cache);
    }

    pub fn has_mark(&self) -> bool {
        self.mark.is_some()
    }

    /// The cursor's cells relative to the view, `None` while it is scrolled out of it. A
    /// character with no cell of its own shows where it is in the row.
    pub fn cursor_cells(
        &self,
        selection: &Selection,
        cache: &mut TranscriptCache,
        position: Position,
        height: u16,
    ) -> Option<Rect> {
        let width = selection.pinned.width;
        let layout = selection.lay_out(cache);
        let (index, offset) = stop(layout, self.cursor)?;
        let text = text_of(layout, index);
        let (text_row, column) = text.position_of(offset);
        let Placed { top, gap, .. } = layout.entries()[index];
        let row = (top + gap + text_row).checked_sub(layout.top(position, height))?;
        let row = u16::try_from(row).ok().filter(|row| *row < height)?;
        let mut cells = text.cells(text_row, &(offset..text.next_grapheme(offset)));
        if cells.is_empty() {
            cells = column..column.saturating_add(1);
        }
        // A row cut at the view's edge can hold characters past it.
        let start = cells.start.min(width.saturating_sub(1));
        let end = cells.end.min(width).max(start + 1);
        Some(Rect::new(start, row, end - start, 1))
    }

    /// Selects from the mark through the character under the cursor; nothing without a mark.
    fn select(&self, selection: &mut Selection, cache: &mut TranscriptCache) {
        let layout = selection.lay_out(cache);
        let through = |end: End| {
            let (index, offset) = stop(layout, end)?;
            let past = text_of(layout, index).next_grapheme(offset);
            Some(End::at(layout, index, offset)..End::at(layout, index, past))
        };
        let (origin, head) = match self.mark {
            // The ends that are left name the gone entry, so nothing is selected.
            Some(mark) => match (through(mark), through(self.cursor)) {
                (Some(mark), Some(cursor)) => (mark, cursor),
                _ => return,
            },
            None => (self.cursor..self.cursor, self.cursor..self.cursor),
        };
        selection.origin = origin;
        selection.head = head;
    }
}

fn text_of(layout: &TranscriptLayout, index: usize) -> &TextLayout {
    &layout.entries()[index].entry.layout
}

/// Where a cursor is now, `None` once its entry is gone. A resize can cut its line short of it,
/// and it goes to the line's end.
fn stop(layout: &TranscriptLayout, end: End) -> Option<Stop> {
    let index = layout.index_of(end.key)?;
    let text = text_of(layout, index);
    let offset = text.offset_of(end.line, end.character);
    let line = text.drawn_line(offset);
    if offset == line.end && offset > line.start {
        Some((index, text.previous_grapheme(offset)))
    } else {
        Some((index, offset))
    }
}

/// Whether a character starts at `offset`; a hard break is not one.
fn is_stop(text: &TextLayout, offset: usize) -> bool {
    let grapheme = text.text(offset..text.next_grapheme(offset));
    !grapheme.is_empty() && !grapheme.contains('\n')
}

/// The text of the entry at `index`, unless it draws nothing.
fn drawn_text(layout: &TranscriptLayout, index: usize) -> Option<&TextLayout> {
    Some(text_of(layout, index)).filter(|text| !text.rows().is_empty())
}

/// The character before this one.
fn before(layout: &TranscriptLayout, (mut index, mut offset): Stop) -> Option<Stop> {
    loop {
        let text = text_of(layout, index);
        while offset > 0 {
            offset = text.previous_grapheme(offset);
            if is_stop(text, offset) {
                return Some((index, offset));
            }
        }
        let (above, text) = (0..index)
            .rev()
            .take_while(|at| !layout.is_gap(*at))
            .find_map(|index| Some((index, drawn_text(layout, index)?)))?;
        index = above;
        // One past the last offset of the entry.
        offset = text.offset_of(usize::MAX, 0);
    }
}

/// The character after this one.
fn after(layout: &TranscriptLayout, (index, offset): Stop) -> Option<Stop> {
    let mut from = text_of(layout, index).next_grapheme(offset);
    let mut reached = (index..layout.entries().len()).take_while(|at| !layout.is_gap(*at));
    reached.find_map(|at| {
        let text = drawn_text(layout, at)?;
        let mut offset = std::mem::take(&mut from);
        while offset < text.offset_of(usize::MAX, 0) {
            if is_stop(text, offset) {
                return Some((at, offset));
            }
            offset = text.next_grapheme(offset);
        }
        None
    })
}

/// The next row down, or up, that has text, as an entry and a row of it.
fn next_row(
    layout: &TranscriptLayout,
    (mut index, mut row): (usize, usize),
    down: bool,
) -> Option<(usize, usize)> {
    loop {
        let rows = text_of(layout, index).rows().len();
        if down && row + 1 < rows {
            row += 1;
        } else if !down && row > 0 {
            row -= 1;
        } else if down {
            index = (index + 1..layout.entries().len())
                .take_while(|at| !layout.is_gap(*at))
                .find(|at| drawn_text(layout, *at).is_some())?;
            row = 0;
        } else {
            index = (0..index)
                .rev()
                .take_while(|at| !layout.is_gap(*at))
                .find(|at| drawn_text(layout, *at).is_some())?;
            row = text_of(layout, index).rows().len() - 1;
        }
        if !text_of(layout, index).source(row).is_empty() {
            return Some((index, row));
        }
    }
}

/// Up to `rows` rows of text down or up, at `column` or the row's last character before it.
fn vertical(layout: &TranscriptLayout, from: Stop, down: bool, rows: u16, column: u16) -> Stop {
    let start = (from.0, text_of(layout, from.0).position_of(from.1).0);
    let to = std::iter::successors(Some(start), |at| next_row(layout, *at, down))
        .take(usize::from(rows) + 1)
        .last();
    match to {
        Some((index, row)) if (index, row) != start => {
            let text = text_of(layout, index);
            // A row can start inside a grapheme that wrapped, which is then on the row above.
            let source = text.source(row);
            let last = text.previous_grapheme(source.end).max(source.start);
            (index, text.offset_at(row, column).min(last))
        }
        _ => from,
    }
}
