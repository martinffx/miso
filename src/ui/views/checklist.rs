//! The Checklist: the Session's todos, compact or expanded and scrolled.
//!
//! [`ChecklistProps`] carries the todos, the turns they were settled in and the UI state that
//! shapes the rows; [`ChecklistView`] wraps [`TodoView`] and builds the rows once per height.

use crate::agent::todo::TodoItem;
use crate::agent::types::{Item, ToolItemStatus, Turn};
use crate::identity::{Same, same_vec, same_vec_by};
use crate::ui::component::View;
use crate::ui::realm::types::TodoView;
use crate::ui::theme::UiTheme;
use ratatui::{Frame, layout::Rect, text::Line, widgets::Paragraph};
use std::cell::Cell;
use std::sync::Arc;

#[derive(Debug, Clone)]
pub(crate) struct ChecklistProps {
    pub todos: imbl::Vector<TodoItem>,
    /// Read for the number of completed `todo` tool calls: settling one resets the scroll even
    /// when it replaces the todos with identical ones.
    pub turns: imbl::Vector<Arc<Turn>>,
    pub expanded: bool,
    pub scroll: usize,
    pub theme: UiTheme,
}

impl Same for ChecklistProps {
    fn same(&self, other: &Self) -> bool {
        same_vec(&self.todos, &other.todos)
            && same_vec_by(&self.turns, &other.turns, Arc::ptr_eq)
            && self.expanded == other.expanded
            && self.scroll == other.scroll
            && self.theme == other.theme
    }
}

pub(crate) struct ChecklistView {
    todos: imbl::Vector<TodoItem>,
    theme: UiTheme,
    state: TodoView,
    completed_calls: Option<usize>,
    replacements: u64,
    /// The rows for the last area height, dropped when the props change.
    rows: Option<(u16, u16, Vec<Line<'static>>)>,
    /// The last `(width, height)` asked of [`Self::desired_height`], dropped when the props change.
    height_memo: Cell<Option<(u16, u16)>>,
    /// Counts the times the height was derived, for tests.
    #[cfg(test)]
    height_derivations: Cell<usize>,
}

impl Default for ChecklistView {
    fn default() -> Self {
        Self {
            todos: imbl::Vector::new(),
            theme: UiTheme::default(),
            state: TodoView::default(),
            completed_calls: None,
            replacements: 0,
            rows: None,
            height_memo: Cell::new(None),
            #[cfg(test)]
            height_derivations: Cell::new(0),
        }
    }
}

impl ChecklistView {
    /// Rows the checklist wants at `width`, 0 when there is nothing to show.
    pub(crate) fn desired_height(&self, width: u16) -> u16 {
        if let Some((memo_width, height)) = self.height_memo.get()
            && memo_width == width
        {
            return height;
        }
        #[cfg(test)]
        self.height_derivations
            .set(self.height_derivations.get() + 1);
        let todos: Vec<_> = self.todos.iter().cloned().collect();
        let height = self.state.desired_height(&todos, width, &self.theme);
        self.height_memo.set(Some((width, height)));
        height
    }

    /// Counts the todos being replaced or settled; the Model resets its scroll when it moves.
    pub(crate) fn replacements(&self) -> u64 {
        self.replacements
    }
}

fn completed_todo_calls(turns: &imbl::Vector<Arc<Turn>>) -> usize {
    turns
        .iter()
        .filter_map(|turn| match &**turn {
            Turn::Assistant(assistant) => Some(assistant.items()),
            _ => None,
        })
        .flatten()
        .filter(|item| {
            matches!(&***item,
                Item::Tool(tool) if tool.name() == "todo" && tool.status() == ToolItemStatus::Completed)
        })
        .count()
}

impl View for ChecklistView {
    type Props = ChecklistProps;

    fn update(&mut self, props: &ChecklistProps) {
        let completed = completed_todo_calls(&props.turns);
        if self.completed_calls.is_some_and(|last| last != completed)
            || (self.completed_calls.is_some() && self.todos != props.todos)
        {
            self.replacements += 1;
        }
        self.completed_calls = Some(completed);
        self.todos = props.todos.clone();
        self.theme = props.theme.clone();
        self.state = if props.expanded {
            TodoView::Full {
                scroll: props.scroll,
            }
        } else {
            TodoView::Compact
        };
        self.rows = None;
        self.height_memo.set(None);
    }

    fn render(&mut self, area: Rect, frame: &mut Frame) {
        let key = (area.width, area.height);
        if self.rows.as_ref().is_none_or(|(w, h, _)| (*w, *h) != key) {
            let todos: Vec<_> = self.todos.iter().cloned().collect();
            let lines = self.state.lines(&todos, key.0, key.1, &self.theme);
            self.rows = Some((key.0, key.1, lines));
        }
        if let Some((_, _, lines)) = &self.rows {
            frame.render_widget(Paragraph::new(lines.clone()), area);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::todo::TodoStatus;
    use crate::ui::component::Component;
    use ratatui::{Terminal, backend::TestBackend};

    fn todo(content: &str, status: TodoStatus) -> TodoItem {
        TodoItem {
            content: content.into(),
            status,
        }
    }

    fn props(todos: Vec<TodoItem>, expanded: bool, scroll: usize) -> ChecklistProps {
        ChecklistProps {
            todos: todos.into_iter().collect(),
            turns: imbl::Vector::new(),
            expanded,
            scroll,
            theme: UiTheme::default(),
        }
    }

    fn rows(component: &mut Component<ChecklistView>, height: u16) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(30, height)).unwrap();
        terminal
            .draw(|frame| component.draw(frame.area(), frame))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..height)
            .map(|y| {
                (0..30)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect()
    }

    #[test]
    fn compact_rows_lead_with_the_active_todo() {
        let mut component = Component::new(ChecklistView::default());
        component.set_props(props(
            vec![
                todo("write", TodoStatus::Done),
                todo("test", TodoStatus::InProgress),
            ],
            false,
            0,
        ));
        assert_eq!(component.view().desired_height(30), 3);
        assert_eq!(
            rows(&mut component, 3),
            ["Todos 1/2 · Ctrl+T", "› test", "✓ write"]
        );
    }

    #[test]
    fn expanded_rows_scroll_and_no_todos_take_no_space() {
        let mut component = Component::new(ChecklistView::default());
        let many = (0..6).map(|i| todo(&format!("t{i}"), TodoStatus::Todo));
        component.set_props(props(many.clone().collect(), true, 2));
        assert_eq!(
            rows(&mut component, 3),
            ["Todos 0/6 · Full · PgUp/PgDn …", "○ t2", "○ t3"]
        );
        component.set_props(props(vec![], false, 0));
        assert_eq!(component.view().desired_height(30), 0);
    }

    #[test]
    fn replacing_todos_with_equal_ones_is_not_a_replacement_but_new_ones_are() {
        let mut component = Component::new(ChecklistView::default());
        let base = props(vec![todo("a", TodoStatus::Todo)], true, 0);
        component.set_props(base.clone());
        let mut scrolled = base.clone();
        scrolled.scroll = 1;
        component.set_props(scrolled);
        assert_eq!(component.view().replacements(), 0);
        component.set_props(props(vec![todo("b", TodoStatus::Todo)], true, 1));
        assert_eq!(component.view().replacements(), 1);
    }

    #[test]
    fn an_idle_frame_with_unchanged_props_does_not_rederive_the_height() {
        let mut component = Component::new(ChecklistView::default());
        let base = props(vec![todo("a", TodoStatus::Todo)], false, 0);
        component.set_props(base.clone());
        assert_eq!(component.view().desired_height(30), 2);
        component.set_props(base);
        assert_eq!(component.view().desired_height(30), 2);
        assert_eq!(component.view().height_derivations.get(), 1);
        assert_eq!(component.view().desired_height(10), 2);
        assert_eq!(component.view().height_derivations.get(), 2);
    }

    #[test]
    fn any_prop_change_is_a_change() {
        let base = props(vec![todo("a", TodoStatus::Todo)], false, 0);
        assert!(base.same(&base.clone()));
        let mut other = base.clone();
        other.expanded = true;
        assert!(!base.same(&other));
        let mut other = base.clone();
        other.scroll = 1;
        assert!(!base.same(&other));
        let mut other = base.clone();
        other.theme = crate::ui::theme::resolve("dracula");
        assert!(!base.same(&other));
    }
}
