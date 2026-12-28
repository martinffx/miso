//! An answer's layout, which an update builds on: only what follows its finished blocks is laid out
//! again.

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
    /// The bytes of the source that show they are finished, the start of a later block included.
    shown_by: usize,
    place: Place,
    layout: TextLayout,
}

impl Answer {
    /// Lays out `source`, which is untrusted, and says whether it built on `earlier`, laid out in
    /// the same theme and width.
    pub(super) fn new(
        source: &str,
        earlier: Option<Self>,
        theme: &UiTheme,
        width: u16,
        code: &mut HighlightCache,
    ) -> (Self, bool) {
        let source = sanitize_terminal_text(source);
        let earlier = match earlier {
            Some(earlier) if earlier.source == source => return (earlier, true),
            // Other text behind the finished blocks may join them, and a definition may change them.
            Some(Self {
                source: of,
                finished,
                ..
            }) => Some(finished).filter(|finished| {
                source.starts_with(&of[..finished.shown_by])
                    && !has_definitions(&source[finished.source..])
            }),
            None => None,
        };
        let mut finished = earlier.unwrap_or_else(|| Finished {
            source: 0,
            shown_by: 0,
            place: Place::default(),
            layout: TextLayout::new(Vec::new(), width),
        });
        let built_on = finished.source > 0;
        let rest = &source[finished.source..];
        let drawn = draw_on(rest, finished.place, theme, width, code);
        let mut lines = drawn.lines.into_iter();
        if let Some(more) = drawn.finished {
            finished.layout.append(lines.by_ref().take(more.lines));
            finished.source += more.source;
            finished.shown_by = source.rfind('\n').map_or(0, |at| at + 1);
            finished.place = more.place;
        }
        let mut layout = finished.layout.clone();
        layout.append(lines);
        let answer = Self {
            source,
            finished,
            layout: Arc::new(layout),
        };
        (answer, built_on)
    }

    pub(super) fn layout(&self) -> &Arc<TextLayout> {
        &self.layout
    }
}
