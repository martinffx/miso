//! What the Stream Component draws: the live tail of the stream. The application plans the
//! Stream Section, commits its stable lines to scrollback and hands these Props over.

use crate::identity::Same;
use crate::ui::components::projection::RenderedSession;
use crate::ui::components::theme::UiTheme;
use std::sync::Arc;

/// What the Stream Section view draws.
#[derive(Clone)]
pub(crate) struct StreamProps {
    pub rendered: Arc<RenderedSession>,
    pub committed_line_cursor: usize,
    pub theme: UiTheme,
}

impl Same for StreamProps {
    fn same(&self, other: &Self) -> bool {
        self.rendered.same(&other.rendered)
            && self.committed_line_cursor == other.committed_line_cursor
            && self.theme == other.theme
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::text::Line;

    fn rendered(count: usize, stable: usize) -> Arc<RenderedSession> {
        let lines = (0..count)
            .map(|n| Line::from(format!("line {n}")))
            .collect();
        let mut rendered = RenderedSession::from_lines(lines);
        rendered.stable_line_count = stable;
        Arc::new(rendered)
    }

    #[test]
    fn props_are_the_same_only_for_the_same_rendering_cursor_and_theme() {
        let base = StreamProps {
            rendered: rendered(2, 0),
            committed_line_cursor: 0,
            theme: crate::ui::components::theme::default_theme(),
        };
        assert!(base.same(&base.clone()));
        assert!(!base.same(&StreamProps {
            rendered: rendered(2, 0),
            ..base.clone()
        }));
        assert!(!base.same(&StreamProps {
            committed_line_cursor: 1,
            ..base.clone()
        }));
        assert!(!base.same(&StreamProps {
            theme: crate::ui::components::theme::resolve("dracula"),
            ..base.clone()
        }));
    }
}
