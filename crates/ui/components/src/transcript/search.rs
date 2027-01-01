//! Literal search over the Transcript's text as drawn, a bounded amount of it each step.
//!
//! Derived from OpenAI Codex, `codex-rs/tui/src/transcript_view/search.rs` at commit af74524125
//! (Apache-2.0, see `LICENSE-CODEX`). Modified for Miso: it keeps every match, so that they are
//! counted, lit together and walked round, and searches again only what changed; `ß` matches
//! `ss`. The query editor, footer, history pages, links, select mode and drawing are left out.

use super::position::{EntryKey, Position, TranscriptLayout};
use super::text::TextLayout;
use miso_core::find::{MAX_QUERY_BYTES, fold_char};
use ratatui::layout::Rect;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;
use unicode_segmentation::GraphemeCursor;

/// The text one step reads, as in Codex: folding and matching it takes a small part of a frame,
/// and a mebibyte is read in about a second of frames.
const STEP_BYTES: usize = 16 * 1024;

/// The matches of a query. They are kept by entry key and as offsets, so another width needs a new
/// search only where the view cuts a row off.
#[derive(Default)]
pub struct Search {
    query: String,
    /// The query as compared; empty when it can match nothing.
    folded: String,
    /// What was found in each entry, in drawn order.
    entries: Vec<Searched>,
    /// Where each key is in `entries`.
    places: HashMap<EntryKey, usize>,
    /// The current match: its entry, and which of that entry's matches it is.
    current: Option<(EntryKey, usize)>,
    /// The width of the view last stepped over.
    width: u16,
    /// The current match before another width drew its entry's text anew, until it is chosen
    /// again: its line's number, and its place among that line's matches.
    moved: Option<(EntryKey, usize, usize)>,
    /// The current match is the one [`Self::point`] named, which a step leaves alone.
    pointed: bool,
}

impl Search {
    /// One frame's work: follows the query and the layout, drawn `width` cells wide, and searches
    /// more of the newest text not yet searched. `true` when it chose a current match, the newest,
    /// which the view should then reveal.
    pub fn step(&mut self, query: &str, layout: &TranscriptLayout, width: u16) -> bool {
        if query != self.query {
            *self = Self {
                query: query.to_string(),
                folded: query.chars().flat_map(fold_char).collect(),
                ..Self::default()
            };
        }
        // A match never crosses a hard break.
        if self.folded.is_empty() || query.len() > MAX_QUERY_BYTES || query.contains('\n') {
            return false;
        }
        self.follow(layout, width);
        let mut budget = STEP_BYTES;
        for entry in self.entries.iter_mut().rev() {
            if budget == 0 {
                break;
            }
            entry.search(&self.folded, width, &mut budget);
        }
        !self.pointed && self.choose()
    }

    /// The current match: its entry, and which of that entry's matches it is.
    pub fn current(&self) -> Option<(EntryKey, usize)> {
        self.current
    }

    /// Makes the `nth` match of the entry `key` current, whether the text drawn has it or not,
    /// and searches that entry at once.
    pub fn point(&mut self, (key, nth): (EntryKey, usize), layout: &TranscriptLayout, width: u16) {
        self.follow(layout, width);
        if let Some(&at) = self.places.get(&key) {
            let mut budget = usize::MAX;
            self.entries[at].search(&self.folded, width, &mut budget);
        }
        self.current = Some((key, nth));
        self.moved = None;
        self.pointed = true;
    }

    /// The matches drawn in the entries that are no turn's, in drawn order: each entry with its
    /// count.
    pub fn outside_turns(&mut self) -> Vec<(EntryKey, usize)> {
        let outside = self.entries.iter_mut().filter(|e| e.key.turn().is_none());
        outside
            .map(|entry| {
                let mut budget = usize::MAX;
                entry.search(&self.folded, self.width, &mut budget);
                (entry.key, entry.matches.len())
            })
            .collect()
    }

    /// Whether all the text has been searched, so that the number and the total are final.
    pub fn finished(&self) -> bool {
        self.entries.iter().all(Searched::finished)
    }

    /// The current match's place among those found, from 1 for the oldest.
    pub fn number(&self) -> Option<usize> {
        let (index, nth) = self.place()?;
        let before: usize = self.entries[..index].iter().map(|e| e.matches.len()).sum();
        Some(before + nth + 1)
    }

    /// The matches found so far.
    pub fn total(&self) -> usize {
        self.entries.iter().map(|e| e.matches.len()).sum()
    }

    /// Moves to the next, newer match, and from the newest round to the oldest. It stays put while
    /// text on the way is not yet searched.
    pub fn next(&mut self) {
        self.walk(true);
    }

    /// Moves to the previous, older match, wrapping as [`Self::next`] does.
    pub fn previous(&mut self) {
        self.walk(false);
    }

    fn walk(&mut self, newer: bool) {
        self.moved = None;
        let Some((index, nth)) = self.place() else {
            return;
        };
        let entry = &self.entries[index];
        let within = if newer {
            Some(nth + 1).filter(|nth| *nth < entry.matches.len())
        } else {
            nth.checked_sub(1)
        };
        if let Some(nth) = within {
            self.current = Some((entry.key, nth));
            return;
        }
        // Past the last entry that way, the walk comes round through this one.
        let (older, rest) = self.entries.split_at(index);
        // A match may still be found in text not yet searched, so a step stops there.
        let stops = |entry: &&Searched| !entry.finished() || !entry.matches.is_empty();
        let other = if newer {
            let from = usize::from(entry.finished());
            rest[from..]
                .iter()
                .chain(older)
                .chain(&rest[..1])
                .find(stops)
        } else {
            older.iter().rev().chain(rest.iter().rev()).find(stops)
        };
        if let Some(entry) = other.filter(|entry| entry.finished()) {
            let nth = if newer { 0 } else { entry.matches.len() - 1 };
            self.current = Some((entry.key, nth));
        }
    }

    /// The cells of a view that show matches, relative to it, and whether each is the current
    /// match's. `layout` may be newer than the one last stepped over: a match is lit where its
    /// text still reads the same.
    pub fn highlighted(
        &self,
        layout: &TranscriptLayout,
        position: Position,
        width: u16,
        height: u16,
    ) -> Vec<(Rect, bool)> {
        let mut lit = Vec::new();
        if layout.entries().is_empty() {
            return lit;
        }
        let top = layout.top(position, height);
        for y in 0..height {
            let (index, text_row) = layout.locate(top + usize::from(y));
            let entry = &layout.entries()[index].entry;
            let text = &entry.layout;
            let searched = self.places.get(&entry.key).map(|&at| &self.entries[at]);
            let (Some(row), Some(searched)) = (text_row, searched) else {
                continue;
            };
            let source = text.source(row);
            let first = searched.matches.partition_point(|m| m.end <= source.start);
            for (nth, range) in searched.matches.iter().enumerate().skip(first) {
                if range.start >= source.end {
                    break;
                }
                if !searched.holds(text, range) {
                    continue;
                }
                let cells = text.cells(row, range);
                let end = cells.end.min(width);
                if cells.start < end {
                    let area = Rect::new(cells.start, y, end - cells.start, 1);
                    lit.push((area, self.current == Some((searched.key, nth))));
                }
            }
        }
        lit
    }

    /// The Position that shows the rows of the current match, its start before its end, moving no
    /// further than it takes: `position` itself when they are in view, or when there is no
    /// current match. A match pointed at that is not in the drawn text shows the top of its
    /// entry.
    pub fn reveal(&self, layout: &TranscriptLayout, position: Position, height: u16) -> Position {
        let Some((index, nth)) = self.place() else {
            let pointed = self.current.filter(|_| self.pointed);
            return match pointed.and_then(|(key, _)| layout.index_of(key)) {
                Some(at) => {
                    let placed = &layout.entries()[at];
                    layout.reveal(position, height, placed.top + placed.gap)
                }
                None => position,
            };
        };
        let searched = &self.entries[index];
        let range = &searched.matches[nth];
        let Some(placed) = layout
            .index_of(searched.key)
            .map(|at| &layout.entries()[at])
            .filter(|placed| searched.holds(&placed.entry.layout, range))
        else {
            return position;
        };
        let row = |offset| placed.top + placed.gap + placed.entry.layout.position_of(offset).0;
        // The end first, so that the start wins in a small view.
        let position = layout.reveal(position, height, row(range.end - 1));
        layout.reveal(position, height, row(range.start))
    }

    /// The current match as an index of `entries` and of its matches, unless it is waiting to be
    /// found again.
    fn place(&self) -> Option<(usize, usize)> {
        let (key, nth) = self.current?;
        let index = *self.places.get(&key)?;
        (nth < self.entries[index].matches.len()).then_some((index, nth))
    }

    /// Takes the layout's entries, keeping what was found in those it already had.
    fn follow(&mut self, layout: &TranscriptLayout, width: u16) {
        let placed = layout.entries();
        let old_width = std::mem::replace(&mut self.width, width);
        let unchanged = old_width == width
            && placed.len() == self.entries.len()
            && placed.iter().zip(&self.entries).all(|(placed, searched)| {
                placed.entry.key == searched.key
                    && Arc::ptr_eq(&placed.entry.layout, &searched.layout)
            });
        if unchanged {
            return;
        }
        // A table is drawn anew at another width, so a match's place in the entry may name
        // other text there; its line's number does not change.
        if old_width != width && self.moved.is_none() {
            self.moved = self.place().map(|(index, nth)| {
                let entry = &self.entries[index];
                let line = entry.line(nth);
                let of_line = (0..nth).filter(|&at| entry.line(at) == line).count();
                (entry.key, line, of_line)
            });
        }
        let mut old: HashMap<EntryKey, Searched> = std::mem::take(&mut self.entries)
            .into_iter()
            .map(|searched| (searched.key, searched))
            .collect();
        let overlap = overlap(&self.folded);
        self.entries = placed
            .iter()
            // A gap's line is not the Session's text.
            .filter(|placed| !matches!(placed.entry.key, EntryKey::Gap(_)))
            .map(|placed| {
                let (key, layout) = (placed.entry.key, &placed.entry.layout);
                match old.remove(&key) {
                    Some(mut searched) => {
                        // What is cut off, and so what is found, goes by the width.
                        if old_width != width
                            && (searched.layout.overflows(old_width) || layout.overflows(width))
                        {
                            searched.matches.clear();
                            searched.scanned = 0;
                        }
                        searched.read(layout, overlap);
                        searched
                    }
                    None => Searched {
                        key,
                        layout: Arc::clone(layout),
                        matches: Vec::new(),
                        scanned: 0,
                    },
                }
            })
            .collect();
        let keys = self.entries.iter().map(|searched| searched.key);
        self.places = keys.zip(0..).collect();
    }

    /// Keeps the current match where it still is, and otherwise takes the newest, once every
    /// newer entry is searched.
    fn choose(&mut self) -> bool {
        if let Some((key, nth)) = self.current
            && let Some(&at) = self.places.get(&key)
        {
            let entry = &self.entries[at];
            if !entry.finished() {
                return false;
            }
            if let Some((moved, line, of_line)) = self.moved.take()
                && moved == key
                && let Some(nth) = entry.nearest(line, of_line)
            {
                self.current = Some((key, nth));
                return false;
            }
            if let Some(last) = entry.matches.len().checked_sub(1) {
                self.current = Some((key, nth.min(last)));
                return nth > last;
            }
        }
        self.current = self
            .entries
            .iter()
            .rev()
            .take_while(|entry| entry.finished())
            .find_map(|entry| Some((entry.key, entry.matches.len().checked_sub(1)?)));
        self.current.is_some()
    }
}

/// One entry's matches.
struct Searched {
    key: EntryKey,
    /// The text searched, held so that its pointer stays unique to it.
    layout: Arc<TextLayout>,
    /// Ranges of the text, on grapheme boundaries, in order and apart.
    matches: Vec<Range<usize>>,
    /// Every match that starts before this offset is found.
    scanned: usize,
}

impl Searched {
    fn finished(&self) -> bool {
        self.scanned == source(&self.layout).len()
    }

    /// The number of the line of the `nth` match.
    fn line(&self, nth: usize) -> usize {
        self.layout.number_at(self.matches[nth].start)
    }

    /// The `of_line`th match, or the last, of those on the lines nearest to the one numbered
    /// `line`.
    fn nearest(&self, line: usize, of_line: usize) -> Option<usize> {
        let away = |nth: &usize| self.line(*nth).abs_diff(line);
        let least = (0..self.matches.len()).map(|nth| away(&nth)).min()?;
        (0..self.matches.len())
            .filter(|nth| away(nth) == least)
            .take(of_line + 1)
            .last()
    }

    /// Whether the match at `range` still reads the same in `layout`, which text streamed since
    /// the step may have replaced.
    fn holds(&self, layout: &Arc<TextLayout>, range: &Range<usize>) -> bool {
        Arc::ptr_eq(&self.layout, layout)
            || source(layout).get(range.clone()) == source(&self.layout).get(range.clone())
    }

    /// Takes a new layout of the entry. What comes before the first change to its text, less a
    /// match's reach, is not searched again, so streamed text costs what was added.
    fn read(&mut self, layout: &Arc<TextLayout>, overlap: usize) {
        if Arc::ptr_eq(&self.layout, layout) {
            return;
        }
        let (old, new) = (source(&self.layout), source(layout));
        // A theme, and a width for all but tables, gives equal text, which this compares far faster
        // than bytes.
        if old != new {
            let same = old
                .bytes()
                .zip(new.bytes())
                .take_while(|(a, b)| a == b)
                .count();
            let mut from = self
                .scanned
                .min(new.floor_char_boundary(same.saturating_sub(overlap)));
            while let Some(last) = self.matches.pop_if(|last| last.end > from) {
                from = from.min(last.start);
            }
            self.scanned = from;
        }
        self.layout = Arc::clone(layout);
    }

    /// Searches on from `scanned`, through at most `budget` bytes of the text, leaving out what a
    /// view of `width` cells does not draw.
    fn search(&mut self, query: &str, width: u16, budget: &mut usize) {
        let text = source(&self.layout);
        let from = self.scanned;
        if from == text.len() {
            return;
        }
        let limit = text.floor_char_boundary(from.saturating_add(*budget));
        if limit == from {
            *budget = 0;
            return;
        }
        *budget -= limit - from;
        // A match that starts before the limit may end past it.
        let end = text.floor_char_boundary(limit + overlap(query));
        let mut folded = String::new();
        // Where each character's folded form ends, and where the character is in the text.
        let mut spans: Vec<(usize, Range<usize>)> = Vec::new();
        for (at, character) in text[from..end].char_indices() {
            folded.extend(fold_char(character));
            let start = from + at;
            spans.push((folded.len(), start..start + character.len_utf8()));
        }
        let mut at = 0;
        let mut scanned = limit;
        while let Some(found) = folded[at..].find(query) {
            let found = at + found;
            let first = spans.partition_point(|(end, _)| *end <= found);
            let last = spans.partition_point(|(end, _)| *end < found + query.len());
            let range = graphemes(text, spans[first].1.start..spans[last].1.end);
            if range.start >= limit {
                break;
            }
            let after = spans.partition_point(|(_, source)| source.start < range.end);
            at = spans[..after].last().map_or(0, |(end, _)| *end);
            scanned = scanned.max(range.end);
            if !self.layout.cut(range.start, width) {
                self.matches.push(range);
            }
        }
        self.scanned = scanned;
    }
}

/// All of an entry's text.
fn source(layout: &TextLayout) -> &str {
    layout.text(0..layout.offset_at(layout.rows().len(), 0))
}

/// The most text a match of `query` covers: each character gives at least a byte of its folded
/// form, and takes at most four.
fn overlap(query: &str) -> usize {
    query.len() * 4
}

/// `range`, widened to whole graphemes.
fn graphemes(text: &str, range: Range<usize>) -> Range<usize> {
    // With all of the text at hand, a cursor never asks for more.
    let at = |offset| GraphemeCursor::new(offset, text.len(), true);
    let start = match at(range.start).is_boundary(text, 0) {
        Ok(true) => range.start,
        _ => at(range.start)
            .prev_boundary(text, 0)
            .ok()
            .flatten()
            .unwrap_or(0),
    };
    let end = match at(range.end).is_boundary(text, 0) {
        Ok(true) => range.end,
        _ => at(range.end)
            .next_boundary(text, 0)
            .ok()
            .flatten()
            .unwrap_or(text.len()),
    };
    start..end
}
