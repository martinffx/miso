//! The Checklist's rows: the Session's todos, compact or expanded, wrapped to a width.
//!
//! [`ChecklistProps`] is what the Checklist selects from the stores; [`ChecklistView`] keeps the
//! wrapped rows in a `Memo`, so they are rebuilt only when the todos, the expansion, the theme or
//! the width change. The Checklist Component owns the scroll and the draw.

use crate::agent::todo::TodoItem;
use crate::identity::{Same, same_vec};
use crate::ui::component::Memo;
use crate::ui::realm::types::TodoView;
use crate::ui::theme::UiTheme;
use ratatui::text::Line;

#[derive(Debug, Clone)]
pub(crate) struct ChecklistProps {
    pub todos: imbl::Vector<TodoItem>,
    pub expanded: bool,
    pub theme: UiTheme,
}

impl Same for ChecklistProps {
    fn same(&self, other: &Self) -> bool {
        same_vec(&self.todos, &other.todos)
            && self.expanded == other.expanded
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

#[derive(Default)]
pub(crate) struct ChecklistView {
    rows: Memo<RowsKey, Vec<Line<'static>>>,
}

impl ChecklistView {
    /// The todo rows (header excluded) at `width`: none when there is nothing to show.
    pub(crate) fn content(&mut self, props: &ChecklistProps, width: u16) -> &[Line<'static>] {
        if props.todos.is_empty() || width == 0 {
            return &[];
        }
        let key = RowsKey {
            props: props.clone(),
            width,
        };
        self.rows.get(key, |key| {
            let todos: Vec<_> = key.props.todos.iter().cloned().collect();
            TodoView::new(key.props.expanded).content_lines(&todos, key.width, &key.props.theme)
        })
    }

    /// Rows the checklist wants at `width` (its header and every row), 0 when there is nothing
    /// to show. The root layout reads this to size the Checklist.
    pub(crate) fn desired_height(&mut self, props: &ChecklistProps, width: u16) -> u16 {
        match self.content(props, width).len() {
            0 => 0,
            rows => rows.saturating_add(1).min(u16::MAX as usize) as u16,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::todo::TodoStatus;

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
        other.theme = crate::ui::theme::resolve("dracula");
        assert!(!base.same(&other));
    }
}
