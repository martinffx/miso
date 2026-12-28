//! An answer's layout, which an update builds on: only what follows its finished blocks is laid out
//! again.
//!
//! Derived from OpenAI Codex, `codex-rs/tui/src/streaming/render.rs` at commit 52baeae2e1
//! (Apache-2.0, see `LICENSE-CODEX`). Modified for Miso: it follows the flow of
//! `StreamingRender::append`, keeping the finished blocks as a layout and building on them only when
//! the source was appended to. Math, visualizations, link sources and the fast path for an open code
//! fence are left out.

use super::text::TextLayout;
use crate::markdown::{HighlightCache, Place, draw_on, has_definitions};
use crate::text::sanitize_terminal_text;
use crate::theme::UiTheme;
use std::sync::Arc;

pub(super) struct Answer {
    /// Its Markdown, sanitized.
    source: String,
    finished: Finished,
    layout: Arc<TextLayout>,
}

/// The blocks at the start of an answer that more text cannot change.
struct Finished {
    /// The bytes of the source they take.
    source: usize,
    place: Place,
    layout: TextLayout,
}

impl Answer {
    /// Lays out `source`, which is untrusted, building on `earlier`, laid out in the same theme
    /// and width.
    pub(super) fn new(
        source: &str,
        earlier: Option<Self>,
        theme: &UiTheme,
        width: u16,
        code: &mut HighlightCache,
    ) -> Self {
        let source = sanitize_terminal_text(source);
        let earlier = match earlier {
            Some(earlier) if earlier.source == source => return earlier,
            // Other text behind the finished blocks may join them, and a definition may change them.
            Some(Self {
                source: of,
                finished,
                ..
            }) => Some(finished).filter(|finished| {
                source.starts_with(&of) && !has_definitions(&source[finished.source..])
            }),
            None => None,
        };
        let mut finished = earlier.unwrap_or_else(|| Finished {
            source: 0,
            place: Place::default(),
            layout: TextLayout::new(Vec::new(), width),
        });
        let rest = &source[finished.source..];
        let drawn = draw_on(rest, finished.place, theme, width, code);
        let mut lines = drawn.lines.into_iter();
        if let Some(more) = drawn.finished {
            finished.layout.append(lines.by_ref().take(more.lines));
            finished.source += more.source;
            finished.place = more.place;
        }
        let mut layout = finished.layout.clone();
        layout.append(lines);
        Self {
            source,
            finished,
            layout: Arc::new(layout),
        }
    }

    pub(super) fn layout(&self) -> &Arc<TextLayout> {
        &self.layout
    }
}
