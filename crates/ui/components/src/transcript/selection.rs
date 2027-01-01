//! A selection over the Session as it was when it began, which it reads while the live one moves
//! on: what a press and a drag take, the cells it covers and the text it copies.
//!
//! Derived from OpenAI Codex, `codex-rs/tui/src/transcript_view/selection.rs` and the unit
//! boundaries of `text_selection.rs` at commit af74524125 (Apache-2.0, see `LICENSE-CODEX`).
//! Modified for Miso: an end names an entry by its key, and a line and a character of it, a word
//! or a line stays within one logical line, and the view's position is passed in. Tables, bidi,
//! links and the clipboard are left out; keyboard motions are in [`super::select_mode`]. Codex's
//! snapshot is the pinned props here: the Session is persistent, so no layout or entry is copied.

use super::cache::{TranscriptCache, TranscriptProps};
use super::gather::{Chunk, Gather, copied};
use super::position::{EntryKey, Position, TranscriptLayout};
use super::text::TextLayout;
use miso_core::types::TurnId;
use ratatui::layout::Rect;
use std::ops::Range;
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;

/// What a press takes, and a drag extends by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionUnit {
    Character,
    Word,
    Line,
}

/// A place between two characters. The pinned Session and Verbosity keep the entries, and another
/// width keeps their line numbers but cuts some lines shorter, so it counts characters of a line
/// rather than an offset into the entry. An end whose entry is gone is nowhere: a selection that
/// has one selects nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct End {
    pub(super) key: EntryKey,
    pub(super) line: usize,
    pub(super) character: usize,
}

impl End {
    /// The place at `offset` of the text of the entry at `index`.
    pub(super) fn at(layout: &TranscriptLayout, index: usize, offset: usize) -> Self {
        let entry = &layout.entries()[index].entry;
        let (line, character) = entry.layout.line_of(offset);
        Self {
            key: entry.key,
            line,
            character,
        }
    }

    /// Where it is in `layout`.
    fn found(self, layout: &TranscriptLayout) -> Option<Found> {
        Some(Found {
            entry: layout.index_of(self.key)?,
            line: self.line,
            character: self.character,
        })
    }

    /// Whether it is in a table, whose lines another width draws anew.
    pub(super) fn in_table(self, layout: &TranscriptLayout) -> bool {
        self.found(layout)
            .is_some_and(|at| layout.entries()[at.entry].entry.layout.in_table(at.line))
    }
}

/// An [`End`] as one layout has it, ordered as drawn. The entry's index holds for that layout only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Found {
    entry: usize,
    line: usize,
    character: usize,
}

/// What a selection puts on the clipboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Copied {
    /// The words as drawn, with list and quote markers and pipe tables.
    pub text: String,
    /// The same selection with its formatting. `None` for code alone and for what draws as typed.
    pub markdown: Option<String>,
}

pub struct Selection {
    /// What the selection reads, which the view draws while it lasts.
    pub pinned: TranscriptProps,
    pub(super) unit: SelectionUnit,
    /// The unit first pressed, and the unit under the pointer: both are selected, with all
    /// between them.
    pub(super) origin: Range<End>,
    pub(super) head: Range<End>,
}

impl Selection {
    /// A press at a cell of the view, as `(row, column)`. `None` when there is nothing to
    /// select: an empty transcript, or a word or line pressed where there is no text.
    pub fn start(
        cache: &mut TranscriptCache,
        pinned: TranscriptProps,
        position: Position,
        height: u16,
        cell: (u16, u16),
        unit: SelectionUnit,
    ) -> Option<Self> {
        let width = pinned.width;
        let layout = cache.lay_out(pinned.clone());
        let hit = Hit::at(layout, width, position, height, cell, unit)?;
        if unit != SelectionUnit::Character && !hit.on_text {
            return None;
        }
        Some(Self {
            pinned,
            unit,
            origin: hit.range.clone(),
            head: hit.range,
        })
    }

    /// Drags to a cell of the view.
    pub fn extend(
        &mut self,
        cache: &mut TranscriptCache,
        position: Position,
        height: u16,
        cell: (u16, u16),
    ) {
        let width = self.pinned.width;
        let layout = self.lay_out(cache);
        if let Some(hit) = Hit::at(layout, width, position, height, cell, self.unit) {
            self.head = hit.range;
        }
    }

    /// Moves to another width. `false` when an end is in a table: it names no text there, and
    /// the selection is to be dropped.
    pub fn resize(&mut self, cache: &mut TranscriptCache, width: u16) -> bool {
        if self.pinned.width == width {
            return true;
        }
        let ends = [&self.origin, &self.head];
        let ends = ends.map(|unit| [unit.start, unit.end]);
        let layout = self.lay_out(cache);
        let kept = !ends.as_flattened().iter().any(|end| end.in_table(layout));
        self.pinned.width = width;
        kept
    }

    pub fn is_empty(&self) -> bool {
        self.origin == self.head && self.origin.start == self.origin.end
    }

    /// The layout of the pinned Session, to draw in place of the live one.
    pub(crate) fn lay_out<'cache>(
        &self,
        cache: &'cache mut TranscriptCache,
    ) -> &'cache TranscriptLayout {
        cache.lay_out(self.pinned.clone())
    }

    /// The selected cells of a view, relative to it, one rect for each row that has some.
    pub fn highlighted(
        &self,
        cache: &mut TranscriptCache,
        position: Position,
        height: u16,
    ) -> Vec<Rect> {
        let width = self.pinned.width;
        let layout = self.lay_out(cache);
        let Some(span) = self.span(layout) else {
            return Vec::new();
        };
        let top = layout.top(position, height);
        (0..height)
            .filter_map(|y| {
                let (index, text_row) = layout.locate(top + usize::from(y));
                if !(span.start.entry..=span.end.entry).contains(&index) {
                    return None;
                }
                let text = &layout.entries()[index].entry.layout;
                let cells = text.cells(text_row?, &offsets(text, index, &span));
                let end = cells.end.min(width);
                (cells.start < end).then(|| Rect::new(cells.start, y, end - cells.start, 1))
            })
            .collect()
    }

    /// The selected source: no gutters, padding or soft wraps, and a newline for each hard break
    /// and blank row, with the list and quote markers of an answer. `None` when that leaves
    /// nothing but newlines.
    pub fn copied(&self, cache: &mut TranscriptCache) -> Option<Copied> {
        let layout = self.lay_out(cache);
        let span = self.span(layout)?;
        copied((span.start.entry..=span.end.entry).filter_map(|index| chunk(layout, index, &span)))
    }

    /// The copy to gather page by page, when turns that are selected are not held. `None` when
    /// they all are, and [`Self::copied`] has them.
    pub fn gather(&self, cache: &mut TranscriptCache) -> Option<Gather> {
        let layout = self.lay_out(cache);
        let span = self.span(layout)?;
        let turns = self.pinned.session.turns();
        let mut gather = Gather::new(self.pinned.clone());
        let mut missing = false;
        for index in span.start.entry..=span.end.entry {
            let key = layout.entries()[index].entry.key;
            if let EntryKey::Gap(before) = key {
                let at = turns.iter().position(|turn| turn.id() == before)?;
                let after = at.checked_sub(1).and_then(|at| turns.get(at));
                gather.missing(after.map(|turn| turn.id()), before);
                missing = true;
            } else if let Some(chunk) = chunk(layout, index, &span) {
                gather.held(chunk);
            }
        }
        missing.then_some(gather)
    }

    /// The turns the ends are in, which must stay held for the selection to stand.
    pub fn end_turns(&self) -> Vec<TurnId> {
        [
            self.origin.start,
            self.origin.end,
            self.head.start,
            self.head.end,
        ]
        .into_iter()
        .filter_map(|end| end.key.turn())
        .collect()
    }

    /// Takes in the turns `live` has loaded or dropped between those pinned, so that the view
    /// can move through them. Nothing is taken while an end's turn is not there.
    pub fn follow(&mut self, live: &TranscriptProps) {
        let held = |id| live.session.turns().iter().any(|turn| turn.id() == id);
        if !self.end_turns().into_iter().all(held) {
            return;
        }
        if let Some(session) = self.pinned.session.following(&live.session) {
            self.pinned.session = session;
        }
        self.pinned.edges = Arc::clone(&live.edges);
    }

    /// What is selected, `None` once the entry of an end is gone.
    fn span(&self, layout: &TranscriptLayout) -> Option<Range<Found>> {
        let found = |end: End| end.found(layout);
        let start = found(self.origin.start)?.min(found(self.head.start)?);
        let end = found(self.origin.end)?.max(found(self.head.end)?);
        Some(start..end)
    }
}

/// The lines the entry at `index` gives to `span`, which reaches it; none for one that draws
/// nothing or stands for missing turns.
fn chunk(layout: &TranscriptLayout, index: usize, span: &Range<Found>) -> Option<Chunk> {
    let entry = &layout.entries()[index].entry;
    if entry.layout.rows().is_empty() || layout.is_gap(index) {
        return None;
    }
    Some(Chunk {
        joined: entry.joined,
        lines: entry.layout.kept_lines(offsets(&entry.layout, index, span)),
    })
}

/// The part of an entry's text that is in `span`, which reaches the entry.
fn offsets(text: &TextLayout, index: usize, span: &Range<Found>) -> Range<usize> {
    let offset = |end: Found| text.offset_of(end.line, end.character);
    let from = if index == span.start.entry {
        offset(span.start)
    } else {
        0
    };
    let to = if index == span.end.entry {
        offset(span.end)
    } else {
        text.offset_of(usize::MAX, 0)
    };
    from..to
}

/// What a cell of the view names.
struct Hit {
    /// The unit there: empty for a character, and where there is no text.
    range: Range<End>,
    /// Whether the cell is on a row's text or its gutter.
    on_text: bool,
}

impl Hit {
    fn at(
        layout: &TranscriptLayout,
        width: u16,
        position: Position,
        height: u16,
        (row, column): (u16, u16),
        unit: SelectionUnit,
    ) -> Option<Self> {
        if layout.entries().is_empty() {
            return None;
        }
        let row = row.min(height.saturating_sub(1));
        let (mut index, mut text_row) =
            layout.locate(layout.top(position, height) + usize::from(row));
        // The line for missing turns goes as they load, so no end names it: the cell is the
        // start of what is below.
        if layout.is_gap(index) && index + 1 < layout.entries().len() {
            (index, text_row) = (index + 1, None);
        }
        let text = &layout.entries()[index].entry.layout;
        let end = |offset| End::at(layout, index, offset);
        // A blank row between entries is the start of the one below.
        let Some(text_row) = text_row else {
            return Some(Self {
                range: end(0)..end(0),
                on_text: false,
            });
        };
        // A row can fill the view, leaving no cell past its text to drag to.
        let last_column = unit == SelectionUnit::Character && column >= width.saturating_sub(1);
        let offset = text.offset_at(text_row, if last_column { u16::MAX } else { column });
        let on_text = offset < text.offset_at(text_row, u16::MAX);
        let line = text.drawn_line(offset);
        let range = match unit {
            SelectionUnit::Word if on_text => text
                .text(line.clone())
                .split_word_bound_indices()
                .map(|(at, word)| line.start + at..line.start + at + word.len())
                .find(|word| word.contains(&offset))
                .unwrap_or(offset..offset),
            SelectionUnit::Character | SelectionUnit::Word => offset..offset,
            SelectionUnit::Line => line,
        };
        Some(Self {
            range: end(range.start)..end(range.end),
            on_text,
        })
    }
}
