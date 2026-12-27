//! A selection over the Session as it was when it began, which it reads while the live one moves
//! on: what a press and a drag take, the cells it covers and the text it copies.
//!
//! Derived from OpenAI Codex, `codex-rs/tui/src/transcript_view/selection.rs` and the unit
//! boundaries of `text_selection.rs` at commit af74524125 (Apache-2.0, see `LICENSE-CODEX`).
//! Modified for Miso: an end names a line and a character of an entry, a word or a line stays
//! within one logical line, and the view's position is passed in. Tables, bidi, links and the
//! clipboard are left out; keyboard motions are in [`super::select_mode`]. Codex's snapshot is
//! the pinned props here: the Session is persistent, so no layout or entry is copied.

use super::cache::{TranscriptCache, TranscriptProps};
use super::position::{Placed, Position, TranscriptLayout};
use super::text::TextLayout;
use crate::markdown::copy::{markdown, plain_text};
use ratatui::layout::Rect;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

/// What a press takes, and a drag extends by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionUnit {
    Character,
    Word,
    Line,
}

/// A place between two characters, ordered as they are drawn. The pinned Session and Verbosity
/// keep the entries, and another width keeps their line numbers but cuts some lines shorter, so
/// it counts characters of a line rather than an offset into the entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct End {
    pub(super) entry: usize,
    pub(super) line: usize,
    pub(super) character: usize,
}

impl End {
    /// The place at `offset` of the text of the entry at `entry`.
    pub(super) fn at(text: &TextLayout, entry: usize, offset: usize) -> Self {
        let (line, character) = text.line_of(offset);
        Self {
            entry,
            line,
            character,
        }
    }

    /// Whether it is in a table, whose lines another width draws anew.
    pub(super) fn in_table(self, layout: &TranscriptLayout) -> bool {
        layout.entries()[self.entry]
            .entry
            .layout
            .in_table(self.line)
    }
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
        self.span().is_empty()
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
        let span = self.span();
        let width = self.pinned.width;
        let layout = self.lay_out(cache);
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

    /// The text of [`Self::copied`].
    pub fn text(&self, cache: &mut TranscriptCache) -> Option<String> {
        self.copied(cache).map(|copied| copied.text)
    }

    /// The selected source: no gutters, padding or soft wraps, and a newline for each hard break
    /// and blank row, with the list and quote markers of an answer. `None` when that leaves
    /// nothing but newlines.
    pub fn copied(&self, cache: &mut TranscriptCache) -> Option<Copied> {
        let span = self.span();
        let layout = self.lay_out(cache);
        let mut lines = Vec::new();
        for index in span.start.entry..=span.end.entry {
            let Placed { entry, gap, .. } = &layout.entries()[index];
            if entry.layout.rows().is_empty() {
                continue;
            }
            let joins = !lines.is_empty();
            let at = lines.len();
            lines.extend(
                entry
                    .layout
                    .selected_lines(offsets(&entry.layout, index, &span)),
            );
            if joins && let Some(line) = lines.get_mut(at) {
                line.newlines = 1 + gap;
            }
        }
        let trimmed = |text: String| {
            let text = text.trim_matches('\n');
            (!text.is_empty()).then(|| text.to_string())
        };
        Some(Copied {
            text: trimmed(plain_text(&lines))?,
            markdown: markdown(&lines).and_then(trimmed),
        })
    }

    fn span(&self) -> Range<End> {
        self.origin.start.min(self.head.start)..self.origin.end.max(self.head.end)
    }
}

/// The part of an entry's text that is in `span`, which reaches the entry.
fn offsets(text: &TextLayout, index: usize, span: &Range<End>) -> Range<usize> {
    let offset = |end: End| text.offset_of(end.line, end.character);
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
        let (index, text_row) = layout.locate(layout.top(position, height) + usize::from(row));
        let text = &layout.entries()[index].entry.layout;
        let end = |offset| End::at(text, index, offset);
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
