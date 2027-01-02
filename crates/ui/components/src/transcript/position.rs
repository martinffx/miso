//! Where the Transcript is read from, and the rows that show there.
//!
//! Derived from OpenAI Codex, `codex-rs/tui/src/transcript_view.rs` at commit af74524125
//! (Apache-2.0, see `LICENSE-CODEX`). Modified for Miso: entries are the blocks of a Session's
//! turns, named by id and never by index, and an anchor names a line of its block rather than an
//! offset into all of it. History pages and snapshots are left out.

use super::text::TextLayout;
use crate::projection::{BlockItems, Opened, separator_rows};
use miso_core::types::TurnId;
use ratatui::text::Line;
use std::cell::OnceCell;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

pub use miso_core::view_state::{Anchor, EntryKey, Neighbour, Place, Position};

/// One block of the transcript, laid out.
pub(super) struct Entry {
    pub(super) key: EntryKey,
    pub(super) items: BlockItems,
    pub(super) movable: bool,
    /// Drawn right under the entry before it.
    pub(super) joined: bool,
    pub(super) layout: Arc<TextLayout>,
}

pub(super) struct Placed {
    pub(super) entry: Entry,
    /// The row of the whole transcript where the entry, blank row included, starts.
    pub(super) top: usize,
    /// The blank rows above the entry's text.
    pub(super) gap: usize,
}

impl Placed {
    fn height(&self) -> usize {
        self.gap + self.entry.layout.rows().len()
    }
}

/// What a view is near, in the rows it shows and two views' worth to each side.
#[derive(Debug, Default)]
pub struct Near {
    /// The turns drawn there.
    pub turns: Vec<TurnId>,
    /// The gaps there, by the turn each is before, and whether what follows the turns above it
    /// is wanted rather than what precedes the ones below.
    pub edges: Vec<(TurnId, bool)>,
}

/// A Session's text at one width: every entry, in drawn order.
#[derive(Default)]
pub struct TranscriptLayout {
    entries: Vec<Placed>,
    height: usize,
    /// Each entry's index, made for the first lookup.
    places: OnceCell<HashMap<EntryKey, usize>>,
}

impl TranscriptLayout {
    pub(super) fn new(entries: impl Iterator<Item = Entry>) -> Self {
        let mut laid = Self::default();
        // The banner ends in a blank row of its own, so it counts as nothing drawn above.
        let mut banner = 0;
        for entry in entries {
            let rows = entry.layout.rows().len();
            let gap = separator_rows(entry.joined, laid.height > banner, rows);
            let top = laid.height;
            if entry.key == EntryKey::Banner {
                banner = rows;
            }
            laid.height += gap + rows;
            laid.entries.push(Placed { entry, top, gap });
        }
        laid
    }

    /// The entries' layouts. One that did not change is the same allocation as before.
    #[cfg(test)]
    pub(crate) fn layouts(&self) -> impl Iterator<Item = &Arc<TextLayout>> {
        self.entries.iter().map(|placed| &placed.entry.layout)
    }

    /// The entries, in drawn order.
    pub(super) fn entries(&self) -> &[Placed] {
        &self.entries
    }

    /// Whether the entry at `index` is the line that stands where turns are not held.
    pub(super) fn is_gap(&self, index: usize) -> bool {
        matches!(self.entries[index].entry.key, EntryKey::Gap(_))
    }

    pub fn near(&self, position: Position, height: u16) -> Near {
        let top = self.top(position, height);
        let margin = 2 * usize::from(height);
        let from = self.index_at(top.saturating_sub(margin));
        let to = top + usize::from(height) + margin;
        let mut near = Near::default();
        for (index, placed) in self.entries.iter().enumerate().skip(from) {
            if placed.top >= to {
                break;
            }
            match placed.entry.key {
                EntryKey::Gap(turn) => {
                    // Read into from above: what comes next goes after the turns above. Else,
                    // as when following or with none above, before the ones below.
                    let newer = position != Position::Latest
                        && top < placed.top + placed.gap
                        && !self.is_front(index);
                    near.edges.push((turn, newer));
                }
                key => near.turns.extend(key.turn()),
            }
        }
        near.turns.dedup();
        near
    }

    /// `rows` cut short so that a scroll does not pass over turns that are not held yet: it
    /// stops with the line that stands for them in view.
    pub fn stop_at_gap(&self, position: Position, height: u16, rows: isize) -> isize {
        let top = self.top(position, height);
        let mut to = top.saturating_add_signed(rows);
        for placed in &self.entries {
            if !matches!(placed.entry.key, EntryKey::Gap(_)) {
                continue;
            }
            let row = placed.top + placed.gap;
            if rows < 0 && top >= row {
                to = to.max(row);
            } else if rows > 0 && top < row {
                to = to.min((row - 1).max(top));
            }
        }
        to as isize - top as isize
    }

    /// Whether no turn is drawn above the entry at `index`.
    fn is_front(&self, index: usize) -> bool {
        self.entries[..index]
            .iter()
            .all(|placed| placed.entry.key.turn().is_none())
    }

    /// Where the entry named `key` is now, `None` once it is gone.
    pub(super) fn index_of(&self, key: EntryKey) -> Option<usize> {
        let places = self.places.get_or_init(|| {
            let keys = self.entries.iter().map(|placed| placed.entry.key);
            keys.zip(0..).collect()
        });
        places.get(&key).copied()
    }

    /// The entry holding `row`, and the row of its text there, `None` for the blank row above it.
    /// A row past the last is past the text of the last entry. The layout must not be empty.
    pub(super) fn locate(&self, row: usize) -> (usize, Option<usize>) {
        let index = self.index_at(row);
        let Placed { top, gap, .. } = self.entries[index];
        (index, (row - top).checked_sub(gap))
    }

    /// What to open so that more of the entry `key` is drawn: the detail of its call, or the
    /// Work Group that hides it.
    pub fn hiding(&self, key: EntryKey) -> Option<Opened> {
        if let Some(at) = self.index_of(key) {
            return match self.entries[at].entry.items {
                BlockItems::Call { owner, .. } => Some(Opened::Call(owner)),
                _ => None,
            };
        }
        let EntryKey::Turn {
            turn,
            item: Some(item),
        } = key
        else {
            return None;
        };
        self.entries
            .iter()
            .find_map(|placed| match &placed.entry.items {
                BlockItems::WorkGroup { section, cards }
                    if placed.entry.key.turn() == Some(turn) && cards.contains(&item) =>
                {
                    Some(*section)
                }
                _ => None,
            })
    }

    /// A header toggles across its whole row, including wrapped summaries.
    pub fn target_at(&self, position: Position, height: u16, row: u16) -> Option<Opened> {
        if row >= height {
            return None;
        }
        let row = self.top(position, height) + usize::from(row);
        if row >= self.height {
            return None;
        }
        let (index, within) = self.locate(row);
        self.entries[index].entry.items.target_at(within?)
    }

    /// Pin the top as drawn, even when the view follows or a resize clamped an old anchor.
    /// If a folded run is at the top, its first member will take the header's place.
    pub fn hold_for_open(&self, position: Position, height: u16) -> Position {
        let top = self.top(position, height);
        let mut anchor = self.anchor_at(top);
        let index = self.index_at(top);
        if let Some(call @ Opened::Call(_)) = self.entries[index].entry.items.target()
            && let Some(first) = self.entries[..index]
                .iter()
                .rev()
                .take_while(|placed| {
                    placed.height() == 0 && placed.entry.items.target() == Some(call)
                })
                .last()
        {
            anchor.entry = first.entry.key;
        }
        Position::Reading(anchor)
    }

    /// The rows a view `height` tall shows at `position`.
    pub fn rows(&self, position: Position, height: u16) -> Vec<Line<'static>> {
        let top = self.top(position, height);
        let first = self.index_at(top);
        let blank = Arc::new(Line::default());
        let skipped = self.entries.get(first).map_or(0, |placed| top - placed.top);
        self.entries[first..]
            .iter()
            .flat_map(|placed| {
                std::iter::repeat_n(&blank, placed.gap).chain(placed.entry.layout.rows())
            })
            .skip(skipped)
            .take(usize::from(height))
            .map(|row| Line::clone(row))
            .collect()
    }

    /// The rows of the banner that a view `height` tall shows at `position`. The banner comes
    /// first, so the first of them is the view's top row.
    pub fn banner_rows(&self, position: Position, height: u16) -> Range<usize> {
        let banner = self
            .entries
            .first()
            .filter(|placed| placed.entry.key == EntryKey::Banner)
            .map_or(0, |placed| placed.height());
        let top = self.top(position, height);
        top.min(banner)..banner.min(top + usize::from(height))
    }

    /// The Position `rows` rows down from `position`, up when negative. Reaching the end follows
    /// the output again.
    pub fn scroll(&self, position: Position, height: u16, rows: isize) -> Position {
        let end = self.end(height);
        let top = self.top(position, height).saturating_add_signed(rows);
        if top >= end {
            Position::Latest
        } else {
            Position::Reading(self.anchor_at(top))
        }
    }

    /// [`Self::scroll`], but stopping at the end without following: the view is held whatever it
    /// shows. A held view whose top row stays put keeps its Position: a new anchor there would
    /// read as a move, where a taller window has clamped the old one.
    /// The layout must not be empty.
    pub fn hold(&self, position: Position, height: u16, rows: isize) -> Position {
        let top = self.top(position, height);
        let row = top.saturating_add_signed(rows).min(self.end(height));
        if row == top && position != Position::Latest {
            return position;
        }
        Position::Reading(self.anchor_at(row))
    }

    /// [`Self::hold`], moving no further than it takes to show `row` of the whole transcript.
    pub(super) fn reveal(&self, position: Position, height: u16, row: usize) -> Position {
        let top = self.top(position, height);
        let bottom = top + usize::from(height).saturating_sub(1);
        let rows = match row {
            row if row < top => -((top - row) as isize),
            row if row > bottom => (row - bottom) as isize,
            _ => return position,
        };
        self.hold(position, height, rows)
    }

    /// Whether there are rows under the view.
    pub fn more_below(&self, position: Position, height: u16) -> bool {
        self.top(position, height) < self.end(height)
    }

    /// The top row of a view that shows the last row.
    fn end(&self, height: u16) -> usize {
        self.height.saturating_sub(usize::from(height))
    }

    /// The row of the whole transcript at the top of a view.
    pub(super) fn top(&self, position: Position, height: u16) -> usize {
        let end = self.end(height);
        match position {
            Position::Latest => end,
            Position::Reading(anchor) => self.row_of(anchor).map_or(end, |row| row.min(end)),
        }
    }

    /// The entry holding `row`: the last to start at or above it, as entries that draw nothing
    /// share their start with the next.
    fn index_at(&self, row: usize) -> usize {
        self.entries
            .partition_point(|placed| placed.top <= row)
            .saturating_sub(1)
    }

    /// The anchor of a row no lower than the end, in a layout with entries.
    fn anchor_at(&self, row: usize) -> Anchor {
        let (mut index, mut text_row) = self.locate(row);
        // Turns load where a gap's line stands, and before the first of them above the banner
        // too. A row there is held by the turn after it, which stays as they load.
        let gap = self.entries[index..]
            .iter()
            .position(|placed| matches!(placed.entry.key, EntryKey::Gap(_)))
            .map(|after| index + after)
            .filter(|&gap| gap == index || self.is_front(gap));
        let mut before = None;
        if let Some(gap) = gap.filter(|&gap| gap + 1 < self.entries.len()) {
            index = gap + 1;
            let Placed { top, gap, .. } = self.entries[index];
            before = Some((top + gap).saturating_sub(row));
            text_row = None;
        }
        let entry = &self.entries[index].entry;
        let place = match text_row {
            None => before.map_or(Place::Above, Place::Before),
            Some(text_row) => {
                let (line, character) = entry.layout.line_of(entry.layout.offset_at(text_row, 0));
                if entry.layout.in_table(line) {
                    Place::TableRow {
                        row: line,
                        character,
                        width: entry.layout.width(),
                    }
                } else {
                    Place::Text { line, character }
                }
            }
        };
        // A completed thought with no text contributes time but has no card in Normal.
        // If it starts a group, its first drawn member is the next place to try.
        let next = if let EntryKey::WorkGroup { turn, first } = entry.key
            && let BlockItems::WorkGroup { cards, .. } = &entry.items
            && let Some(&card) = cards.first()
            && card != first
        {
            Some(EntryKey::Turn {
                turn,
                item: Some(card),
            })
        } else {
            self.entries[index + 1..]
                .iter()
                .find(|placed| holds_place(placed))
                .map(|placed| placed.entry.key)
        };
        let neighbour = next.map(Neighbour::Next).or_else(|| {
            self.entries[..index]
                .iter()
                .rev()
                .filter(|_| entry.movable)
                .find(|placed| holds_place(placed))
                .map(|placed| Neighbour::Previous(placed.entry.key))
        });
        Anchor {
            entry: entry.key,
            movable: entry.movable,
            place,
            neighbour,
        }
    }

    /// The row an anchor names, or `None` when nothing is left where it was.
    fn row_of(&self, anchor: Anchor) -> Option<usize> {
        let find = |key| {
            self.entries
                .iter()
                .position(|placed| placed.entry.key == key)
        };
        let stayed = find(anchor.entry)
            .filter(|&index| !(anchor.movable && self.moved(index, anchor.neighbour)));
        let from = stayed
            .or_else(|| self.across_levels(anchor.entry))
            .or_else(|| match anchor.neighbour? {
                Neighbour::Next(key) => find(key).or_else(|| self.across_levels(key)),
                Neighbour::Previous(key) => find(key)
                    .or_else(|| self.across_levels(key))
                    .map(|index| index + 1),
            })?;
        // A folded repeat draws nothing, so what follows it is held.
        let index = from
            + self.entries[from..]
                .iter()
                .position(|placed| placed.height() > 0)?;
        let Placed { entry, top, gap } = &self.entries[index];
        let row = |line, character| {
            let offset = entry.layout.offset_of(line, character);
            gap + entry.layout.position_of(offset).0
        };
        let within = match anchor.place {
            Place::Above => 0,
            Place::Text { line, character } if stayed == Some(index) => row(line, character),
            Place::TableRow {
                row: number,
                character,
                width,
            } if stayed == Some(index) => {
                let same = width == entry.layout.width();
                row(number, if same { character } else { 0 })
            }
            Place::Text { .. } | Place::TableRow { .. } => *gap,
            Place::Before(rows) => return Some((top + gap).saturating_sub(rows)),
        };
        Some(top + within)
    }

    /// Whether delivery moved the result at `index`, which it only does to a later place: past
    /// the entry that followed it, or behind another turn that came after the one before it.
    fn moved(&self, index: usize, neighbour: Option<Neighbour>) -> bool {
        let find = |key| {
            self.entries
                .iter()
                .position(|placed| placed.entry.key == key)
                .or_else(|| self.across_levels(key))
        };
        match neighbour {
            Some(Neighbour::Next(key)) => find(key).is_some_and(|next| next < index),
            Some(Neighbour::Previous(key)) => find(key)
                .and_then(|previous| self.entries.get(previous + 1..index))
                .is_some_and(|between| {
                    between
                        .iter()
                        .any(|placed| holds_place(placed) && placed.entry.key.turn() != key.turn())
                }),
            None => false,
        }
    }

    /// Exact matches win when both a summary and its members are drawn. A line of a
    /// hidden member maps to the start of the summary and vice versa.
    fn across_levels(&self, key: EntryKey) -> Option<usize> {
        match key {
            EntryKey::Turn {
                turn,
                item: Some(item),
            } => self.entries.iter().position(|placed| {
                matches!(placed.entry.key, EntryKey::WorkGroup { turn: of, .. } if of == turn)
                    && matches!(&placed.entry.items, BlockItems::WorkGroup { cards, .. } if cards.contains(&item))
            }),
            EntryKey::WorkGroup { turn, first } => self.entries.iter().position(|placed| {
                placed.entry.key == EntryKey::Turn { turn, item: Some(first) }
            }),
            _ => None,
        }
    }
}

/// Whether another entry's place can be told by this one.
fn holds_place(placed: &Placed) -> bool {
    !placed.entry.movable && placed.height() > 0 && !matches!(placed.entry.key, EntryKey::Gap(_))
}
