use crate::agent::todo::TodoStatus;
use crate::keymap::Action;
use crate::ui::realm::layout::Measure;
use crate::ui::realm::types::UiMsg;
use crate::ui::store::ui::{checklist_expanded, keymap, theme};
use crate::ui::store::{AgentStore, Shared, UiStore};
use crate::ui::theme::UiTheme;
use crate::ui::views::{ChecklistProps, ChecklistView, lines_over};
use ratatui::widgets::Paragraph;
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::Event;
use tuirealm::event::NoUserEvent;
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::state::State;

/// Selector: the Checklist's props from the Agent Store's Session and the UI Store's expansion.
pub(crate) fn checklist_props(
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    theme: &UiTheme,
) -> ChecklistProps {
    ChecklistProps {
        todos: agent
            .borrow()
            .select(|session| session.todos().clone())
            .unwrap_or_default(),
        expanded: ui.borrow().select(checklist_expanded),
        toggle_key: ui
            .borrow()
            .select(keymap)
            .keys_for(Action::ChecklistToggle)
            .map(ToString::to_string),
        theme: theme.clone(),
    }
}

/// The Checklist Component: the Session's todos, compact or expanded. It selects the todos from
/// the Agent Store and whether it is expanded from the UI Store, and keeps its wrapped rows in a
/// `Memo`.
pub(crate) struct Checklist {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    rows: ChecklistView,
}

impl Checklist {
    pub fn new(agent: Shared<AgentStore>, ui: Shared<UiStore>) -> Self {
        Self {
            agent,
            ui,
            rows: ChecklistView::default(),
        }
    }
}

impl Measure for Checklist {
    fn desired_height(&mut self, width: u16) -> u16 {
        let props = checklist_props(&self.agent, &self.ui, &self.ui.borrow().select(theme));
        self.rows.desired_height(&props, width)
    }
}

impl Component for Checklist {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        let props = checklist_props(&self.agent, &self.ui, &self.ui.borrow().select(theme));
        let content = self.rows.content(&props, area.width);
        if content.is_empty() || area.height == 0 {
            return;
        }
        let done = props
            .todos
            .iter()
            .filter(|item| item.status == TodoStatus::Done)
            .count();
        let lines = lines_over(
            props.expanded,
            (done, props.todos.len()),
            content,
            (area.width, area.height),
            (props.toggle_key.as_deref(), &props.theme),
        );
        frame.render_widget(Paragraph::new(lines), area);
    }

    fn query<'a>(&'a self, _attr: Attribute) -> Option<QueryResult<'a>> {
        None
    }

    fn attr(&mut self, _attr: Attribute, _value: AttrValue) {}

    fn state(&self) -> State {
        State::None
    }

    fn perform(&mut self, cmd: Cmd) -> CmdResult {
        CmdResult::Invalid(cmd)
    }
}

impl AppComponent<UiMsg, NoUserEvent> for Checklist {
    /// Its keys are the Composer's: they reach it as requests in the UI Store.
    fn on(&mut self, _ev: &Event<NoUserEvent>) -> Option<UiMsg> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::todo::{TodoItem, TodoStatus};
    use crate::ui::theme::UiTheme;
    use crate::ui::views::content_lines;

    fn item(content: &str, status: TodoStatus) -> TodoItem {
        TodoItem {
            content: content.into(),
            status,
        }
    }

    use crate::ui::store::test_support::LiveFixture;
    use crate::ui::store::ui::UiAction;
    use ratatui::{Terminal, backend::TestBackend};
    use std::sync::Arc;

    /// A Checklist over real stores: todos published through a Live Session, expansion in the UI Store.
    struct Fixture {
        checklist: Checklist,
        ui: Shared<UiStore>,
        live: LiveFixture,
        agent: Shared<AgentStore>,
    }

    impl Fixture {
        fn new(todos: Vec<TodoItem>) -> Self {
            let live = LiveFixture::new();
            let agent = Shared::new(live.store());
            let ui = Shared::<UiStore>::default();
            let checklist = Checklist::new(agent.clone(), ui.clone());
            let mut fixture = Self {
                checklist,
                ui,
                live,
                agent,
            };
            fixture.set_todos(todos);
            fixture
        }

        /// The store folds what the Agent sent and the next frame pins it.
        fn sync(&self) {
            let mut agent = self.agent.borrow_mut();
            agent.drain_inbound();
            agent.pin_root();
        }

        fn set_todos(&mut self, todos: Vec<TodoItem>) {
            let mut next = self.live.live.session().clone();
            *next.todos_mut_for_test() = todos.into_iter().collect();
            self.live.replace(&next);
            self.sync();
        }

        fn toggle(&mut self) {
            self.ui.borrow_mut().dispatch(UiAction::ToggleChecklist);
        }

        /// Draws into a `width` by `height` area and returns its rows.
        fn rows(&mut self, width: u16, height: u16) -> Vec<String> {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            terminal
                .draw(|frame| self.checklist.view(frame, frame.area()))
                .unwrap();
            let buffer = terminal.backend().buffer().clone();
            (0..height)
                .map(|y| {
                    (0..width)
                        .map(|x| buffer[(x, y)].symbol())
                        .collect::<String>()
                        .trim_end()
                        .to_string()
                })
                .collect()
        }
    }

    fn wrapped_todos() -> Vec<TodoItem> {
        vec![
            item("abcdefghij", TodoStatus::Done),
            item("klmnop", TodoStatus::InProgress),
        ]
    }

    #[test]
    fn it_measures_its_header_and_wrapped_rows_at_the_width() {
        let mut fixture = Fixture::new(Vec::new());
        assert_eq!(fixture.checklist.desired_height(80), 0, "no todos");
        fixture.set_todos(vec![item("one", TodoStatus::Todo)]);
        assert_eq!(fixture.checklist.desired_height(80), 2, "header and row");
        fixture.set_todos(wrapped_todos());
        fixture.toggle();
        let narrow = fixture.checklist.desired_height(6);
        let wide = fixture.checklist.desired_height(80);
        assert!(narrow > wide, "wrapping adds rows: {narrow} vs {wide}");
    }

    #[test]
    fn full_view_wraps_saved_order() {
        let todos = wrapped_todos();
        let content = content_lines(&todos, true, 6, &UiTheme::default());
        let all = lines_over(
            true,
            (1, 2),
            &content,
            (6, 20),
            (None, &UiTheme::default()),
        );
        assert!(all[1].to_string().contains("abcd"));
        assert!(all[4].to_string().contains("klmn"));
        assert_eq!(all.len(), 6);

        let mut fixture = Fixture::new(todos);
        fixture.toggle();
        let rows = fixture.rows(6, 6);
        assert_eq!(rows[1], "✓ abcd");
        assert_eq!(rows[4], "› klmn");
    }

    fn rebind(fixture: &Fixture, keys: &str) {
        let table: toml::Table = [(
            "checklist.toggle".to_owned(),
            toml::Value::String(keys.to_owned()),
        )]
        .into_iter()
        .collect();
        let keymap = crate::keymap::Keymap::parse(Some(&table)).unwrap();
        fixture
            .ui
            .borrow_mut()
            .dispatch(UiAction::Keymap(Arc::new(keymap)));
    }

    #[test]
    fn a_rebound_toggle_shows_its_key_and_an_unbound_one_omits_the_hint() {
        let mut fixture = Fixture::new(vec![item("write", TodoStatus::Todo)]);
        rebind(&fixture, "ctrl+y");
        assert_eq!(fixture.rows(30, 2)[0], "Todos 0/1 · ctrl+y");
        rebind(&fixture, "none");
        assert_eq!(fixture.rows(30, 2)[0], "Todos 0/1");
    }

    #[test]
    fn compact_rows_lead_with_the_active_todo() {
        let mut fixture = Fixture::new(vec![
            item("write", TodoStatus::Done),
            item("test", TodoStatus::InProgress),
        ]);
        assert_eq!(
            fixture.rows(30, 3),
            ["Todos 1/2 · ctrl+t", "› test", "✓ write"]
        );
    }

    #[test]
    fn replaced_todos_and_theme_are_drawn_from_the_stores() {
        let mut fixture = Fixture::new(wrapped_todos());
        assert!(fixture.rows(30, 3)[1].contains("klmnop"));
        fixture.set_todos(vec![item("fresh", TodoStatus::Todo)]);
        let rows = fixture.rows(30, 3);
        assert!(rows[0].contains("Todos 0/1"), "{rows:?}");
        assert!(rows[1].contains("fresh"), "{rows:?}");
        fixture.set_todos(Vec::new());
        assert_eq!(fixture.rows(30, 3), ["", "", ""]);
    }
}
