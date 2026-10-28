use crate::agent::todo::{TodoItem, TodoStatus};
use crate::ui::realm::projection::split_and_wrap_lines;
use crate::ui::realm::text::SafeText;
use crate::ui::theme::UiTheme;
use crate::ui::views::ChecklistProps;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

/// What the checklist draw shows: compact, or expanded at a scroll. The scroll here is a copy
/// of [`ChecklistState`]'s, clamped locally when drawn and never written back.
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

    pub fn desired_height(&self, todos: &[TodoItem], width: u16, theme: &UiTheme) -> u16 {
        if todos.is_empty() || width == 0 {
            return 0;
        }
        self.content_lines(todos, width, theme)
            .len()
            .saturating_add(1)
            .min(u16::MAX as usize) as u16
    }

    /// The furthest the expanded list can scroll when `rows` rows (header included) are shown.
    fn max_scroll(todos: &[TodoItem], width: u16, rows: u16, theme: &UiTheme) -> usize {
        Self::Full { scroll: 0 }
            .content_lines(todos, width, theme)
            .len()
            .saturating_sub(usize::from(rows.saturating_sub(1)))
    }

    pub fn lines(
        &self,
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
            Self::Full { scroll } => (*scroll).min(content.len().saturating_sub(visible)),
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

/// The checklist's own state, owned by the Model: the one place the expansion and scroll live.
/// Props and the draw carry copies. A scroll exists only while expanded.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChecklistState {
    #[default]
    Compact,
    Expanded {
        scroll: usize,
    },
}

/// What can happen to the checklist. Keys arrive as `UiMsg::ToggleTodos` and `PageTodos`, and
/// the Model maps them here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChecklistMsg {
    Toggle,
    /// Page by the rows the checklist was last given.
    Page {
        down: bool,
        width: u16,
        rows: u16,
    },
    /// The todos were replaced or a todo call settled.
    ResetScroll,
    /// A draw showed the checklist at this size, so the scroll is clamped to it.
    Drawn {
        width: u16,
        rows: u16,
    },
}

impl ChecklistState {
    pub fn expanded(&self) -> bool {
        matches!(self, Self::Expanded { .. })
    }

    /// The stored scroll; compact has none, so it reads as the top.
    pub fn scroll(&self) -> usize {
        match self {
            Self::Expanded { scroll } => *scroll,
            Self::Compact => 0,
        }
    }

    /// Applies `msg` and returns whether the state changed.
    pub fn update(&mut self, props: &ChecklistProps, msg: ChecklistMsg) -> bool {
        let before = *self;
        let todos = || props.todos.iter().cloned().collect::<Vec<_>>();
        match (msg, &mut *self) {
            (ChecklistMsg::Toggle, Self::Compact) => *self = Self::Expanded { scroll: 0 },
            (ChecklistMsg::Toggle, Self::Expanded { .. }) => *self = Self::Compact,
            (ChecklistMsg::ResetScroll, Self::Expanded { scroll }) => *scroll = 0,
            (ChecklistMsg::Drawn { width, rows }, Self::Expanded { scroll }) => {
                let max = TodoView::max_scroll(&todos(), width, rows, &props.theme);
                *scroll = (*scroll).min(max);
            }
            (ChecklistMsg::Page { down, width, rows }, Self::Expanded { scroll }) => {
                let page = usize::from(rows.saturating_sub(1));
                let max = TodoView::max_scroll(&todos(), width, rows, &props.theme);
                // Page from the row the draw showed, which is the clamped scroll.
                let shown = (*scroll).min(max);
                *scroll = if down {
                    shown.saturating_add(page).min(max)
                } else {
                    shown.saturating_sub(page)
                };
            }
            (
                ChecklistMsg::ResetScroll | ChecklistMsg::Drawn { .. } | ChecklistMsg::Page { .. },
                Self::Compact,
            ) => {}
        }
        *self != before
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
    use crate::ui::views::ChecklistProps;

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
        let view = TodoView::default();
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
        let view = TodoView::default();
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
        let view = TodoView::default();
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

    fn props(todos: Vec<TodoItem>, expanded: bool, scroll: usize) -> ChecklistProps {
        ChecklistProps {
            todos: todos.into_iter().collect(),
            expanded,
            scroll,
            theme: UiTheme::default(),
        }
    }

    fn wrapped_todos() -> Vec<TodoItem> {
        vec![
            item("abcdefghij", TodoStatus::Done),
            item("klmnop", TodoStatus::InProgress),
        ]
    }

    /// The first content row the expanded view shows, three rows tall at width 6.
    fn first_row(todos: &[TodoItem], scroll: usize, rows: u16) -> String {
        TodoView::Full { scroll }.lines(todos, 6, rows, &UiTheme::default())[1].to_string()
    }

    #[test]
    fn full_view_wraps_saved_order_and_pages_every_rendered_row() {
        let todos = wrapped_todos();
        let all = TodoView::Full { scroll: 0 }.lines(&todos, 6, 20, &UiTheme::default());
        assert!(all[1].to_string().contains("abcd"));
        assert!(all[4].to_string().contains("klmn"));
        assert_eq!(all.len(), 6);
        let mut state = ChecklistState::default();
        let props = props(todos.clone(), true, 0);
        state.update(&props, ChecklistMsg::Toggle);
        let page = |state: &mut ChecklistState, down| {
            state.update(
                &props,
                ChecklistMsg::Page {
                    down,
                    width: 6,
                    rows: 3,
                },
            );
            state.scroll()
        };
        assert_eq!(page(&mut state, true), 2);
        assert_eq!(page(&mut state, true), 3);
        let last = TodoView::Full { scroll: 3 }.lines(&todos, 6, 3, &UiTheme::default());
        assert!(last.last().unwrap().to_string().contains("op"));
        assert_eq!(page(&mut state, false), 1);
        // A scroll past the end is clamped locally when drawn and never written back.
        assert!(first_row(&todos, 99, 3).contains("mn"));
        assert!(first_row(&todos, 0, 20).contains("abcd"));
    }

    #[test]
    fn paging_up_after_the_terminal_grows_moves_a_full_page_from_the_shown_row() {
        let todos = wrapped_todos();
        let props = props(todos, true, 0);
        let mut state = ChecklistState::default();
        state.update(&props, ChecklistMsg::Toggle);
        for _ in 0..2 {
            state.update(
                &props,
                ChecklistMsg::Page {
                    down: true,
                    width: 6,
                    rows: 3,
                },
            );
        }
        assert_eq!(state.scroll(), 3);
        // A taller terminal lowers the max scroll; up pages from the clamped position.
        state.update(
            &props,
            ChecklistMsg::Page {
                down: false,
                width: 6,
                rows: 4,
            },
        );
        assert_eq!(state.scroll(), 0);
        // A draw at a taller size clamps the stored scroll, so shrinking back does not drift.
        let mut state = ChecklistState::default();
        state.update(&props, ChecklistMsg::Toggle);
        for _ in 0..2 {
            state.update(
                &props,
                ChecklistMsg::Page {
                    down: true,
                    width: 6,
                    rows: 3,
                },
            );
        }
        assert!(state.update(&props, ChecklistMsg::Drawn { width: 6, rows: 20 }));
        assert_eq!(state.scroll(), 0);
        assert!(!state.update(&props, ChecklistMsg::Drawn { width: 6, rows: 20 }));
    }

    #[test]
    fn toggling_resets_the_scroll_and_a_compact_checklist_ignores_paging() {
        let props = props(wrapped_todos(), false, 0);
        let mut state = ChecklistState::default();
        assert!(!state.update(
            &props,
            ChecklistMsg::Page {
                down: true,
                width: 6,
                rows: 3
            }
        ));
        state.update(&props, ChecklistMsg::Toggle);
        state.update(
            &props,
            ChecklistMsg::Page {
                down: true,
                width: 6,
                rows: 3,
            },
        );
        assert_eq!(state.scroll(), 2);
        state.update(&props, ChecklistMsg::Toggle);
        assert!(!state.expanded());
        assert_eq!(state.scroll(), 0);
        state.update(&props, ChecklistMsg::Toggle);
        state.update(
            &props,
            ChecklistMsg::Page {
                down: true,
                width: 6,
                rows: 3,
            },
        );
        assert!(state.update(&props, ChecklistMsg::ResetScroll));
        assert_eq!(state.scroll(), 0);
    }
}
