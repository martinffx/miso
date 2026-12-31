//! The Checklist's rows: the Session's todos, compact or expanded, wrapped to a width.
//!
//! [`ChecklistProps`] is what the Checklist selects from the stores; [`ChecklistView`] keeps the
//! wrapped rows in a `Memo`, so they are rebuilt only when the todos, the expansion, the theme or
//! the width change. The Checklist Component owns the draw.

use crate::Memo;
use crate::projection::split_and_wrap_lines;
use crate::text::{SafeText, width as cells};
use crate::theme::UiTheme;
use miso_core::identity::{Same, same_vec};
use miso_core::todo::{TodoItem, TodoStatus};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct ChecklistProps {
    pub todos: imbl::Vector<TodoItem>,
    pub expanded: bool,
    /// The key that toggles the view, as the Keymap spells it; `None` when unbound.
    pub toggle_key: Option<Arc<str>>,
    pub theme: UiTheme,
}

impl Same for ChecklistProps {
    fn same(&self, other: &Self) -> bool {
        same_vec(&self.todos, &other.todos)
            && self.expanded == other.expanded
            && self.toggle_key == other.toggle_key
            && self.theme == other.theme
    }
}

/// What the wrapped rows depend on.
struct RowsKey {
    props: ChecklistProps,
    width: u16,
}

impl Same for RowsKey {
    fn same(&self, other: &Self) -> bool {
        self.width == other.width && self.props.same(&other.props)
    }
}

/// Every row below the header, wrapped to `width`: all todos when `expanded`, else the five most
/// pressing on one row each.
// Exported only for the application's tests.
#[cfg_attr(not(any(test, feature = "test-support")), allow(unreachable_pub))]
pub fn content_lines(
    todos: &[TodoItem],
    expanded: bool,
    width: u16,
    theme: &UiTheme,
) -> Vec<Line<'static>> {
    let items: Vec<_> = if expanded {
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
        let wrapped = if expanded {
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

/// The header and the visible slice of already wrapped `content`, for `(done, total)` todos.
/// The header names `toggle_key` unless it is unbound.
pub fn lines_over(
    expanded: bool,
    (done, total): (usize, usize),
    content: &[Line<'static>],
    (width, height): (u16, u16),
    (toggle_key, theme): (Option<&str>, &UiTheme),
) -> Vec<Line<'static>> {
    if total == 0 || width == 0 || height == 0 {
        return Vec::new();
    }
    let visible = usize::from(height.saturating_sub(1)).min(content.len());
    let mut header = format!("Todos {done}/{total}");
    if done == total {
        header.push_str(" · Done");
    }
    if expanded {
        header.push_str(" · Full");
    } else if total > visible {
        header.push_str(&format!(" · {} hidden", total - visible));
    }
    if let Some(key) = toggle_key {
        header.push_str(&format!(" · {key}"));
    }
    let mut lines = vec![Line::styled(
        ellipsize(&header, width.into()),
        theme.accent_bold,
    )];
    lines.extend(content.iter().take(visible).cloned());
    lines
}

/// Header plus visible rows for `todos` in one call.
#[cfg(test)]
fn header_and_rows(
    todos: &[TodoItem],
    expanded: bool,
    width: u16,
    height: u16,
    theme: &UiTheme,
) -> Vec<Line<'static>> {
    if todos.is_empty() || width == 0 || height == 0 {
        return Vec::new();
    }
    let content = content_lines(todos, expanded, width, theme);
    let done = todos
        .iter()
        .filter(|item| item.status == TodoStatus::Done)
        .count();
    lines_over(
        expanded,
        (done, todos.len()),
        &content,
        (width, height),
        (Some("ctrl+t"), theme),
    )
}

fn ellipsize(text: &str, width: usize) -> String {
    if cells(text) <= width {
        return text.into();
    }
    if width == 0 {
        return String::new();
    }
    let mut result = String::new();
    let mut used = 0;
    let span = Span::raw(text);
    for grapheme in span.styled_graphemes(Style::default()) {
        let next = cells(grapheme.symbol);
        if used + next > width - 1 {
            break;
        }
        result.push_str(grapheme.symbol);
        used += next;
    }
    result.push('…');
    result
}

#[derive(Default)]
pub struct ChecklistView {
    rows: Memo<RowsKey, Vec<Line<'static>>>,
}

impl ChecklistView {
    /// The todo rows (header excluded) at `width`: none when there is nothing to show.
    pub fn content(&mut self, props: &ChecklistProps, width: u16) -> &[Line<'static>] {
        if props.todos.is_empty() || width == 0 {
            return &[];
        }
        let key = RowsKey {
            props: props.clone(),
            width,
        };
        self.rows.get(key, |key| {
            let todos: Vec<_> = key.props.todos.iter().cloned().collect();
            content_lines(&todos, key.props.expanded, key.width, &key.props.theme)
        })
    }

    /// Rows the checklist wants at `width` (its header and every row), 0 when there is nothing
    /// to show. The root layout reads this to size the Checklist.
    pub fn desired_height(&mut self, props: &ChecklistProps, width: u16) -> u16 {
        match self.content(props, width).len() {
            0 => 0,
            rows => rows.saturating_add(1).min(u16::MAX as usize) as u16,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use miso_core::todo::TodoStatus;

    fn todo(content: &str, status: TodoStatus) -> TodoItem {
        TodoItem {
            content: content.into(),
            status,
        }
    }

    fn props(todos: Vec<TodoItem>, expanded: bool) -> ChecklistProps {
        ChecklistProps {
            todos: todos.into_iter().collect(),
            expanded,
            toggle_key: Some("ctrl+t".into()),
            theme: UiTheme::default(),
        }
    }

    #[test]
    fn compact_rows_lead_with_the_active_todo_and_no_todos_take_no_space() {
        let mut view = ChecklistView::default();
        let compact = props(
            vec![
                todo("write", TodoStatus::Done),
                todo("test", TodoStatus::InProgress),
            ],
            false,
        );
        assert_eq!(view.desired_height(&compact, 30), 3);
        let rows: Vec<_> = view
            .content(&compact, 30)
            .iter()
            .map(ToString::to_string)
            .collect();
        assert_eq!(rows, ["› test", "✓ write"]);
        assert_eq!(view.desired_height(&props(vec![], false), 30), 0);
        assert_eq!(view.desired_height(&compact, 0), 0);
    }

    #[test]
    fn expanded_rows_wrap_every_todo_at_the_width() {
        let mut view = ChecklistView::default();
        let many = props(
            (0..6)
                .map(|i| todo(&format!("t{i}"), TodoStatus::Todo))
                .collect(),
            true,
        );
        assert_eq!(view.desired_height(&many, 30), 7);
        let wrapped = props(vec![todo("abcdefghij", TodoStatus::Todo)], true);
        assert_eq!(view.desired_height(&wrapped, 6), 4);
    }

    #[test]
    fn same_props_and_width_reuse_the_rows() {
        let mut view = ChecklistView::default();
        let base = props(vec![todo("a", TodoStatus::Todo)], false);
        let first = view.content(&base, 30).as_ptr();
        assert_eq!(view.content(&base.clone(), 30).as_ptr(), first);
        assert_ne!(view.content(&base, 10).as_ptr(), first);
    }

    #[test]
    fn any_prop_change_is_a_change() {
        let base = props(vec![todo("a", TodoStatus::Todo)], false);
        assert!(base.same(&base.clone()));
        let mut other = base.clone();
        other.expanded = true;
        assert!(!base.same(&other));
        let mut other = base.clone();
        other.toggle_key = None;
        assert!(!base.same(&other));
        let mut other = base.clone();
        other.theme = crate::theme::resolve("dracula");
        assert!(!base.same(&other));
    }

    #[test]
    fn ellipsis_counts_the_cells_of_sound_marks() {
        let marks = "\u{ff76}\u{ff9e}".repeat(3);
        assert_eq!(ellipsize(&marks, 6), marks);
        assert_eq!(
            ellipsize(&marks, 5),
            "\u{ff76}\u{ff9e}\u{ff76}\u{ff9e}\u{2026}"
        );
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
            assert!(cells(&rendered) <= width);
        }
    }

    #[test]
    fn focus_prioritizes_active_then_pending_then_done_and_reports_hidden_items() {
        use TodoStatus::*;
        let todos = vec![
            todo("done1", Done),
            todo("pending1", Todo),
            todo("done2", Done),
            todo("pending2", Todo),
            todo("active", InProgress),
            todo("pending3", Todo),
            todo("done3", Done),
        ];
        let before = todos.clone();
        let lines = header_and_rows(&todos, false, 80, 20, &UiTheme::default());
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
        let small = header_and_rows(&todos, false, 80, 3, &UiTheme::default());
        assert_eq!(small.len(), 3);
        assert!(small[0].to_string().contains("5 hidden"));
    }

    #[test]
    fn the_header_names_the_toggle_key_unless_it_is_unbound() {
        let content = content_lines(
            &[todo("a", TodoStatus::Todo)],
            false,
            40,
            &UiTheme::default(),
        );
        let header = |key| {
            lines_over(false, (0, 1), &content, (40, 5), (key, &UiTheme::default()))[0].to_string()
        };
        assert_eq!(header(Some("ctrl+y")), "Todos 0/1 · ctrl+y");
        assert_eq!(header(None), "Todos 0/1");
    }

    #[test]
    fn empty_checklists_take_no_space_and_all_done_remains_visible() {
        assert!(header_and_rows(&[], false, 80, 10, &UiTheme::default()).is_empty());
        let todos = vec![todo("finished", TodoStatus::Done)];
        let lines = header_and_rows(&todos, false, 80, 10, &UiTheme::default());
        assert!(lines[0].to_string().contains("Todos 1/1"));
        assert!(lines[0].to_string().contains("Done"));
        assert!(lines[1].to_string().contains("finished"));
    }

    #[test]
    fn focus_sanitizes_flattens_and_ellipsizes_by_terminal_width() {
        let todos = vec![todo("\x1b[31m界界\nmore\x1b[0m", TodoStatus::Todo)];
        for width in 0..16 {
            let lines = header_and_rows(&todos, false, width, 6, &UiTheme::default());
            for line in &lines {
                assert!(line.width() <= usize::from(width));
                assert!(!line.to_string().contains(['\x1b', '\n']));
            }
        }
        let lines = header_and_rows(&todos, false, 8, 6, &UiTheme::default());
        assert!(lines[1].to_string().ends_with('…'));
        assert_eq!(todos[0].content, "\x1b[31m界界\nmore\x1b[0m");
    }
}
