//! A growing answer: which of its blocks are finished, and drawing on from them.
//!
//! Derived from OpenAI Codex, `codex-rs/tui/src/streaming/render.rs` and
//! `markdown_render/streaming.rs` at commit 52baeae2e1 (Apache-2.0, see `LICENSE-CODEX`). Modified
//! for Miso: it says where the finished blocks end and leaves the lines to the caller, the writer
//! carries its numbers and blank lines over instead of joining two renders, and text whose last
//! line is still open is drawn too, though only whole lines finish a block. Math, visualizations,
//! link sources and the fast path for an open code fence are left out.

use super::writer::Writer;
use super::{HighlightCache, OPTIONS, has_definitions};
use crate::projection::LogicalLine;
use crate::theme::UiTheme;
use pulldown_cmark::{Event, Parser};

/// Where a writer stands between two blocks of an answer.
#[derive(Clone, Copy, Default, PartialEq)]
pub(crate) struct Place {
    /// The number of the next line, or table row, of the source. Every width numbers alike.
    pub(super) next_number: usize,
    /// A block ended: the next one stands a blank line apart.
    pub(super) needs_blank: bool,
    /// Whether the answer has a line, so that the gutter is taken.
    pub(super) drawn: bool,
}

/// A block that is in no other.
pub(super) struct BlockStart {
    /// Its first byte in the source.
    pub(super) source: usize,
    /// How many lines are before it.
    pub(super) lines: usize,
    /// `None` after a blank line, which goes when nothing is drawn below it.
    pub(super) place: Option<Place>,
}

/// The lines of a source, or of what follows its finished blocks.
pub(crate) struct Drawn {
    pub(crate) lines: Vec<LogicalLine>,
    /// The blocks at its start that no later text can change.
    pub(crate) finished: Option<Finished>,
}

/// Where the finished blocks of a source end.
pub(crate) struct Finished {
    /// The bytes they take of the source.
    pub(crate) source: usize,
    /// How many of its lines they draw.
    pub(crate) lines: usize,
    /// What the writer carries on with after them.
    pub(crate) place: Place,
}

/// Draws an answer on from `place`, the end of its finished blocks or the default for its start, in
/// `width` columns, the answer gutter on its first line. `source` is sanitized, and has no link
/// definition unless it is the whole answer. `code` keeps the colours of its code blocks. Only
/// tables are laid out for the width, which is unlimited when 0; the other lines wrap as they are
/// drawn.
pub(crate) fn draw_on(
    source: &str,
    place: Place,
    theme: &UiTheme,
    width: u16,
    code: &mut HighlightCache,
) -> Drawn {
    let (lines, blocks) = Writer::new(theme, width, code, place).run(source);
    // A definition can change any text, above it too.
    let finished = (blocks.len() > 1 && !has_definitions(source))
        .then(|| finished(source, &blocks))
        .flatten();
    Drawn { lines, finished }
}

/// Everything before the last of `blocks` that starts in the whole lines of `source`. The open line
/// does not count: once whole, `2` can be `2. b`, which joins the list before it.
fn finished(source: &str, blocks: &[BlockStart]) -> Option<Finished> {
    let whole = &source[..source.rfind('\n')? + 1];
    let mut depth = 0;
    let mut last = 0;
    for (event, range) in Parser::new_ext(whole, OPTIONS).into_offset_iter() {
        match event {
            Event::End(_) => depth -= 1,
            _ if depth == 0 => last = range.start,
            _ => {}
        }
        depth += usize::from(matches!(event, Event::Start(_)));
    }
    let block = blocks.iter().find(|block| block.source == last)?;
    Some(Finished {
        // From the start of its line, as an indent says what the block is.
        source: source[..last].rfind('\n').map_or(0, |at| at + 1),
        lines: block.lines,
        place: block.place?,
    })
}
