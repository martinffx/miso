use crate::agent::todo::{TodoItem, TodoStatus};
use crate::ui::realm::projection::split_and_wrap_lines;
use crate::ui::realm::text::SafeText;
use crate::ui::theme::UiTheme;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

/// Todo panel display state. Scroll only exists while expanded.
#[derive(Debug, Default)]
pub(crate) enum TodoView {
    #[default]
    Compact,
    Full {
        scroll: usize,
    },
}

impl TodoView {
    pub fn is_full(&self) -> bool {
        matches!(self, Self::Full { .. })
    }

    pub fn toggle(&mut self) {
        *self = match self {
            Self::Compact => Self::Full { scroll: 0 },
            Self::Full { .. } => Self::Compact,
        };
    }

    pub fn scroll(&self) -> usize {
        match self {
            Self::Full { scroll } => *scroll,
            Self::Compact => 0,
        }
    }

    pub fn reset_scroll(&mut self) {
        if let Self::Full { scroll } = self {
            *scroll = 0;
        }
    }

    pub fn desired_height(&self, todos: &[TodoItem], width: u16, theme: &UiTheme) -> u16 {
        if todos.is_empty() || width == 0 {
            return 0;
        }
        self.content_lines(todos, width, theme)
            .len()
            .saturating_add(1)
            .min(u16::MAX as usize) as u16
    }

    pub fn page(&mut self, down: bool, todos: &[TodoItem], width: u16, height: u16) {
        if !self.is_full() {
            return;
        }
        let page_size = usize::from(height.saturating_sub(1));
        let max = self
            .content_lines(todos, width, &UiTheme::default())
            .len()
            .saturating_sub(page_size);
        let Self::Full { scroll } = self else {
            return;
        };
        *scroll = (*scroll).min(max);
        *scroll = if down {
            scroll.saturating_add(page_size).min(max)
        } else {
            scroll.saturating_sub(page_size)
        };
    }

    pub fn lines(
        &mut self,
        todos: &[TodoItem],
        width: u16,
        height: u16,
        theme: &UiTheme,
    ) -> Vec<Line<'static>> {
        if todos.is_empty() || width == 0 || height == 0 {
            return Vec::new();
        }
        let content = self.content_lines(todos, width, theme);
        let visible = usize::from(height.saturating_sub(1)).min(content.len());
        let scroll = match self {
            Self::Full { scroll } => {
                *scroll = (*scroll).min(content.len().saturating_sub(visible));
                *scroll
            }
            Self::Compact => 0,
        };
        let done = todos
            .iter()
            .filter(|item| item.status == TodoStatus::Done)
            .count();
        let mut header = format!("Todos {done}/{}", todos.len());
        if done == todos.len() {
            header.push_str(" · Done");
        }
        if self.is_full() {
            header.push_str(" · Full · PgUp/PgDn");
        } else if todos.len() > visible {
            header.push_str(&format!(" · {} hidden", todos.len() - visible));
        }
        header.push_str(" · Ctrl+T");
        let mut lines = vec![Line::styled(
            ellipsize(&header, width.into()),
            theme.accent_bold,
        )];
        lines.extend(content.into_iter().skip(scroll).take(visible));
        lines
    }

    fn content_lines(&self, todos: &[TodoItem], width: u16, theme: &UiTheme) -> Vec<Line<'static>> {
        let items: Vec<_> = if self.is_full() {
            todos.iter().collect()
        } else {
            [TodoStatus::InProgress, TodoStatus::Todo, TodoStatus::Done]
                .into_iter()
                .flat_map(|status| todos.iter().filter(move |item| item.status == status))
                .take(5)
                .collect()
        };
        let prefix_width = if width >= 3 { 2 } else { 0 };
        let content_width = usize::from(width).saturating_sub(prefix_width);
        let mut lines = Vec::new();
        for item in items {
            let (marker, style) = match item.status {
                TodoStatus::InProgress => ("› ", theme.accent_bold),
                TodoStatus::Todo => ("○ ", theme.item_card_body),
                TodoStatus::Done => ("✓ ", theme.muted),
            };
            let text = SafeText::from_raw(&item.content);
            let wrapped = if self.is_full() {
                split_and_wrap_lines(text.as_str(), content_width)
            } else {
                vec![ellipsize(&text.as_str().replace('\n', " "), content_width)]
            };
            for (index, line) in wrapped.into_iter().enumerate() {
                let prefix = if prefix_width == 0 {
                    ""
                } else if index == 0 {
                    marker
                } else {
                    "  "
                };
                lines.push(Line::styled(format!("{prefix}{line}"), style));
            }
        }
        lines
    }
}

fn ellipsize(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.into();
    }
    if width == 0 {
        return String::new();
    }
    let mut result = String::new();
    let mut used = 0;
    let span = Span::raw(text);
    for grapheme in span.styled_graphemes(Style::default()) {
        let next = grapheme.symbol.width();
        if used + next > width - 1 {
            break;
        }
        result.push_str(grapheme.symbol);
        used += next;
    }
    result.push('…');
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::todo::{TodoItem, TodoStatus};
    use crate::ui::theme::UiTheme;

    fn item(content: &str, status: TodoStatus) -> TodoItem {
        TodoItem {
            content: content.into(),
            status,
        }
    }

    #[test]
    fn ellipsis_preserves_whole_graphemes_within_terminal_width() {
        for (text, width, expected) in [
            ("👍🏽abc", 3, "👍🏽…"),
            ("👍🏽abc", 4, "👍🏽a…"),
            ("🇳🇱x", 2, "…"),
            ("🇳🇱abc", 3, "🇳🇱…"),
            ("👩\u{200d}💻abc", 3, "👩\u{200d}💻…"),
            ("e\u{301}abc", 2, "e\u{301}…"),
            ("界abc", 3, "界…"),
            ("👍🏽abc", 0, ""),
            ("👍🏽abc", 1, "…"),
            ("👍🏽", 2, "👍🏽"),
            ("👍🏽abc", 5, "👍🏽abc"),
            ("", 0, ""),
        ] {
            let rendered = ellipsize(text, width);
            assert_eq!(rendered, expected, "text={text:?}, width={width}");
            assert!(rendered.width() <= width);
        }
    }

    #[test]
    fn focus_prioritizes_active_then_pending_then_done_and_reports_hidden_items() {
        use TodoStatus::*;
        let todos = vec![
            item("done1", Done),
            item("pending1", Todo),
            item("done2", Done),
            item("pending2", Todo),
            item("active", InProgress),
            item("pending3", Todo),
            item("done3", Done),
        ];
        let before = todos.clone();
        let mut view = TodoView::default();
        let lines = view.lines(&todos, 80, 20, &UiTheme::default());
        assert_eq!(lines.len(), 6);
        assert!(lines[0].to_string().contains("Todos 3/7"));
        assert!(lines[0].to_string().contains("2 hidden"));
        for (line, expected) in lines[1..]
            .iter()
            .zip(["active", "pending1", "pending2", "pending3", "done1"])
        {
            assert!(line.to_string().ends_with(expected));
        }
        assert_eq!(todos, before);
        let small = view.lines(&todos, 80, 3, &UiTheme::default());
        assert_eq!(small.len(), 3);
        assert!(small[0].to_string().contains("5 hidden"));
    }

    #[test]
    fn empty_checklists_take_no_space_and_all_done_remains_visible() {
        let mut view = TodoView::default();
        assert!(view.lines(&[], 80, 10, &UiTheme::default()).is_empty());
        let todos = vec![item("finished", TodoStatus::Done)];
        let lines = view.lines(&todos, 80, 10, &UiTheme::default());
        assert!(lines[0].to_string().contains("Todos 1/1"));
        assert!(lines[0].to_string().contains("Done"));
        assert!(lines[1].to_string().contains("finished"));
    }

    #[test]
    fn focus_sanitizes_flattens_and_ellipsizes_by_terminal_width() {
        let todos = vec![item("\x1b[31m界界\nmore\x1b[0m", TodoStatus::Todo)];
        let mut view = TodoView::default();
        for width in 0..16 {
            let lines = view.lines(&todos, width, 6, &UiTheme::default());
            for line in &lines {
                assert!(line.width() <= usize::from(width));
                assert!(!line.to_string().contains(['\x1b', '\n']));
            }
        }
        let lines = view.lines(&todos, 8, 6, &UiTheme::default());
        assert!(lines[1].to_string().ends_with('…'));
        assert_eq!(todos[0].content, "\x1b[31m界界\nmore\x1b[0m");
    }

    #[test]
    fn full_view_wraps_saved_order_and_pages_every_rendered_row() {
        let todos = vec![
            item("abcdefghij", TodoStatus::Done),
            item("klmnop", TodoStatus::InProgress),
        ];
        let mut view = TodoView::Full { scroll: 0 };
        let all = view.lines(&todos, 6, 20, &UiTheme::default());
        assert!(all[1].to_string().contains("abcd"));
        assert!(all[4].to_string().contains("klmn"));
        assert_eq!(all.len(), 6);
        let first = view.lines(&todos, 6, 3, &UiTheme::default());
        assert_eq!(first.len(), 3);
        view.page(true, &todos, 6, 3);
        assert!(matches!(view, TodoView::Full { scroll: 2 }));
        view.page(true, &todos, 6, 3);
        assert!(matches!(view, TodoView::Full { scroll: 3 }));
        let last = view.lines(&todos, 6, 3, &UiTheme::default());
        assert!(last.last().unwrap().to_string().contains("op"));
        view.page(false, &todos, 6, 3);
        assert!(matches!(view, TodoView::Full { scroll: 1 }));
        view.lines(&todos, 80, 20, &UiTheme::default());
        assert!(matches!(view, TodoView::Full { scroll: 0 }));
    }

    #[test]
    fn paging_up_after_the_terminal_grows_moves_a_full_page() {
        let todos = vec![
            item("abcdefghij", TodoStatus::Done),
            item("klmnop", TodoStatus::InProgress),
        ];
        let mut view = TodoView::Full { scroll: 0 };
        view.page(true, &todos, 6, 3);
        view.page(true, &todos, 6, 3);
        assert!(matches!(view, TodoView::Full { scroll: 3 }));
        // A taller terminal lowers the max scroll; up pages from the clamped position.
        view.page(false, &todos, 6, 4);
        assert!(matches!(view, TodoView::Full { scroll: 0 }));
        // Stale scroll 5 against a max of 3 (page 2) clamps to 3 first, then moves a full page to 1 (not 3).
        let mut view = TodoView::Full { scroll: 5 };
        view.page(false, &todos, 6, 3);
        assert!(matches!(view, TodoView::Full { scroll: 1 }));
    }
}
