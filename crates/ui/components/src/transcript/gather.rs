//! The copy of a selection that spans turns not held. What is held is taken at once, and the
//! rest page by page as its owner reads it: each page is laid out, its lines kept and the page
//! dropped, so that no more than the text copied is held and no frame lays out a long history.

use super::cache::{TranscriptCache, TranscriptProps};
use super::selection::Copied;
use super::text::KeptLine;
use crate::markdown::copy::{markdown, plain_text};
use crate::projection::separator_rows;
use miso_core::types::{Excerpt, TurnId};
use std::collections::{HashSet, VecDeque};
use std::sync::Arc;

/// The lines one entry gives a copy.
pub(super) struct Chunk {
    pub(super) joined: bool,
    pub(super) lines: Vec<KeptLine>,
}

enum Part {
    Held(Chunk),
    /// The turns before turn `before` and after turn `after`, from the first when there is none.
    Missing {
        after: Option<TurnId>,
        before: TurnId,
    },
}

pub struct Gather {
    lines: Vec<KeptLine>,
    /// What is left, in order: the first, if any, is missing turns.
    parts: VecDeque<Part>,
    /// How the selection was drawn, which the pages are laid out by.
    drawn: TranscriptProps,
}

impl Gather {
    pub(super) fn new(mut drawn: TranscriptProps) -> Self {
        drawn.session = Excerpt::default();
        drawn.edges = Arc::default();
        Self {
            lines: Vec::new(),
            parts: VecDeque::new(),
            drawn,
        }
    }

    pub(super) fn held(&mut self, chunk: Chunk) {
        if self.parts.is_empty() {
            join(&mut self.lines, chunk);
        } else {
            self.parts.push_back(Part::Held(chunk));
        }
    }

    pub(super) fn missing(&mut self, after: Option<TurnId>, before: TurnId) {
        self.parts.push_back(Part::Missing { after, before });
    }

    /// The page to read next: the turns after this one, or the first turns. `None` once all is
    /// gathered.
    pub fn wants(&self) -> Option<Option<TurnId>> {
        match self.parts.front() {
            Some(Part::Missing { after, .. }) => Some(*after),
            _ => None,
        }
    }

    /// Takes the page [`Self::wants`] asked for, with whether the Session has turns after it.
    /// False when it brings nothing and there is more to come, which would never end.
    pub fn page(&mut self, page: &Excerpt, more_after: bool) -> bool {
        let Some(&Part::Missing { before, .. }) = self.parts.front() else {
            return true;
        };
        let turns = page.turns();
        let end = turns.iter().position(|turn| turn.id() == before);
        let past: HashSet<TurnId> = turns
            .iter()
            .skip(end.unwrap_or(turns.len()))
            .map(|turn| turn.id())
            .collect();
        let wanted = page.without(&past);
        let last = wanted.turns().last().map(|turn| turn.id());
        let props = TranscriptProps {
            session: wanted,
            ..self.drawn.clone()
        };
        let mut cache = TranscriptCache::default();
        for placed in cache.lay_out(props).entries() {
            let text = &placed.entry.layout;
            if placed.entry.key.turn().is_none() || text.rows().is_empty() {
                continue;
            }
            let chunk = Chunk {
                joined: placed.entry.joined,
                lines: text.kept_lines(0..text.offset_of(usize::MAX, 0)),
            };
            join(&mut self.lines, chunk);
        }
        // `before` came, or the Session no longer has it.
        if end.is_some() || !more_after {
            self.parts.pop_front();
            while let Some(Part::Held(_)) = self.parts.front() {
                if let Some(Part::Held(chunk)) = self.parts.pop_front() {
                    join(&mut self.lines, chunk);
                }
            }
        } else if let (Some(last), Some(Part::Missing { after, .. })) =
            (last, self.parts.front_mut())
        {
            *after = Some(last);
        } else {
            return false;
        }
        true
    }

    /// The copy, once [`Self::wants`] nothing more.
    pub fn copied(self) -> Option<Copied> {
        finish(&self.lines)
    }
}

/// What the entries `chunks` copy as. `None` when that leaves nothing but newlines.
pub(super) fn copied(chunks: impl Iterator<Item = Chunk>) -> Option<Copied> {
    let mut lines = Vec::new();
    chunks.for_each(|chunk| join(&mut lines, chunk));
    finish(&lines)
}

/// Adds an entry's lines under those gathered, a blank row apart unless it is drawn joined.
fn join(lines: &mut Vec<KeptLine>, chunk: Chunk) {
    let at = lines.len();
    lines.extend(chunk.lines);
    if at > 0
        && let Some(line) = lines.get_mut(at)
    {
        line.newlines = 1 + separator_rows(chunk.joined, true, 1);
    }
}

fn finish(lines: &[KeptLine]) -> Option<Copied> {
    let lines: Vec<_> = lines.iter().map(KeptLine::selected).collect();
    let trimmed = |text: String| {
        let text = text.trim_matches('\n');
        (!text.is_empty()).then(|| text.to_string())
    };
    Some(Copied {
        text: trimmed(plain_text(&lines))?,
        markdown: markdown(&lines).and_then(trimmed),
    })
}
