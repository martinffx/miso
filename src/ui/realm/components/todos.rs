use crate::agent::todo::{TodoItem, TodoStatus};
use crate::agent::types::{Item, Session, ToolItemStatus, Turn};
use crate::identity::same_vec_by;
use crate::ui::realm::layout::Measure;
use crate::ui::realm::types::UiMsg;
use crate::ui::store::ui::{ChecklistScroll, checklist_expanded, checklist_scroll, theme};
use crate::ui::store::{AgentStore, Shared, UiStore};
use crate::ui::theme::UiTheme;
use crate::ui::views::{ChecklistProps, ChecklistView, lines_over};
use ratatui::widgets::Paragraph;
use std::sync::Arc;
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::Event;
use tuirealm::event::NoUserEvent;
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::state::State;

/// How many `todo` tool calls have settled.
fn settled_todo_calls(session: &Session) -> usize {
    session
        .turns()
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
        theme: theme.clone(),
    }
}

/// What the Checklist keeps for itself: its scroll and the size it was last drawn at. The
/// expansion is the UI Store's; a compact checklist has no scroll, so the draw zeroes it.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ChecklistState {
    scroll: usize,
    drawn: Option<Drawn>,
}

/// What the last draw showed, which a page is measured against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Drawn {
    /// Rows the checklist was given, header included.
    rows: u16,
    /// The furthest the list scrolls at that size.
    max_scroll: usize,
}

impl ChecklistState {
    pub fn scroll(&self) -> usize {
        self.scroll
    }

    /// The todos were replaced or a todo call settled: back to the top.
    pub fn reset_scroll(&mut self) {
        self.scroll = 0;
    }

    /// A draw showed `rows` rows of a list that scrolls at most `max_scroll`: clamp to it.
    /// `None` rows means nothing was shown, so there is no page to move and the scroll stays.
    fn drawn(&mut self, shown: Option<(u16, usize)>) {
        self.drawn = shown.map(|(rows, max_scroll)| Drawn { rows, max_scroll });
        if let Some(drawn) = self.drawn {
            self.scroll = self.scroll.min(drawn.max_scroll);
        }
    }

    /// Moves one page, the rows the last draw showed less the header. A checklist that showed no
    /// rows has no page, so it leaves the scroll alone.
    fn page(&mut self, down: bool) {
        let Some(drawn) = self.drawn else {
            return;
        };
        let page = usize::from(drawn.rows.saturating_sub(1));
        self.scroll = if down {
            self.scroll.saturating_add(page).min(drawn.max_scroll)
        } else {
            self.scroll.saturating_sub(page)
        };
    }
}

/// The Checklist Component: the Session's todos, compact or expanded and scrolled. It selects the
/// todos from the Agent Store and whether it is expanded from the UI Store, keeps its wrapped rows
/// in a `Memo` and its scroll as local state; its draw clamps that scroll. It sends its scroll
/// back to the top when the todos, the settled `todo` call count or its expansion change, and
/// answers the UI Store's paging requests in order.
pub(crate) struct Checklist {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    rows: ChecklistView,
    state: ChecklistState,
    /// The UI Store's scroll requests as last applied.
    applied: ChecklistScroll,
    /// What the todos were at the last draw: the list and how many `todo` calls had settled.
    todos_seen: Option<(imbl::Vector<TodoItem>, usize)>,
    /// The turns the settled count was taken from, so the transcript is walked only when they
    /// moved.
    settled: Option<(imbl::Vector<Arc<Turn>>, usize)>,
}

impl Checklist {
    pub fn new(agent: Shared<AgentStore>, ui: Shared<UiStore>) -> Self {
        Self {
            agent,
            ui,
            rows: ChecklistView::default(),
            state: ChecklistState::default(),
            applied: ChecklistScroll::default(),
            todos_seen: None,
            settled: None,
        }
    }

    /// How many `todo` calls have settled, counted again only when the turns moved.
    fn settled_calls(&mut self) -> usize {
        let turns = self
            .agent
            .borrow()
            .select(|session| session.turns().clone())
            .unwrap_or_default();
        match &self.settled {
            Some((seen, count)) if same_vec_by(seen, &turns, Arc::ptr_eq) => *count,
            _ => {
                let count = self.agent.borrow().select(settled_todo_calls).unwrap_or(0);
                self.settled = Some((turns, count));
                count
            }
        }
    }

    /// Scrolls for what changed since the last draw: back to the top when the todos or the settled
    /// count moved, then the pages the UI Store asked for since the last draw. A page moves only an expanded checklist.
    fn follow(&mut self, props: &ChecklistProps) {
        let seen = (props.todos.clone(), self.settled_calls());
        if self
            .todos_seen
            .as_ref()
            .is_some_and(|before| *before != seen)
        {
            self.state.reset_scroll();
        }
        self.todos_seen = Some(seen);
        let asked = self.ui.borrow().select(checklist_scroll);
        let mut pages = asked.pages;
        if asked.tops != self.applied.tops {
            self.state.reset_scroll();
        } else {
            pages -= self.applied.pages;
        }
        if props.expanded {
            for _ in 0..pages.unsigned_abs() {
                self.state.page(pages > 0);
            }
        }
        self.applied = asked;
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
        if !props.expanded {
            self.state.reset_scroll();
        }
        self.follow(&props);
        let content = self.rows.content(&props, area.width);
        let shown = (!content.is_empty() && area.height > 0).then(|| {
            let visible = usize::from(area.height - 1).min(content.len());
            (area.height, content.len() - visible)
        });
        self.state.drawn(shown);
        if shown.is_none() {
            return;
        }
        let done = props
            .todos
            .iter()
            .filter(|item| item.status == TodoStatus::Done)
            .count();
        let lines = lines_over(
            props.expanded,
            self.state.scroll(),
            (done, props.todos.len()),
            content,
            area.width,
            area.height,
            &props.theme,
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
    use crate::agent::types::{apply_decider, apply_response_text, apply_start_assistant_turn};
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

    /// A Checklist over real stores: todos published through a Live Session, expansion in the UI Store.
    struct Fixture {
        checklist: Checklist,
        ui: Shared<UiStore>,
        live: LiveFixture,
    }

    impl Fixture {
        fn new(todos: Vec<TodoItem>) -> Self {
            let live = LiveFixture::new();
            let (sink, _rx) = crate::ui::store::test_support::command_channel();
            let agent = Shared::new(AgentStore::new(live.view.clone(), sink));
            let ui = Shared::<UiStore>::default();
            let checklist = Checklist::new(agent, ui.clone());
            let mut fixture = Self {
                checklist,
                ui,
                live,
            };
            fixture.set_todos(todos);
            fixture
        }

        fn set_todos(&mut self, todos: Vec<TodoItem>) {
            let mut next = self.live.live.session().clone();
            *next.todos_mut_for_test() = todos.into_iter().collect();
            self.live.live.replace_session_for_test(&next);
        }

        fn toggle(&mut self) {
            self.ui.borrow_mut().dispatch(UiAction::ToggleChecklist);
        }

        fn page(&mut self, down: bool) {
            self.ui
                .borrow_mut()
                .dispatch(UiAction::PageChecklist { down });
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

        /// The first todo row at width 6, three rows tall.
        fn first_row(&mut self) -> String {
            self.rows(6, 3)[1].clone()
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
    fn full_view_wraps_saved_order_and_pages_every_rendered_row() {
        let todos = wrapped_todos();
        let content = content_lines(&todos, true, 6, &UiTheme::default());
        let all = lines_over(true, 0, (1, 2), &content, 6, 20, &UiTheme::default());
        assert!(all[1].to_string().contains("abcd"));
        assert!(all[4].to_string().contains("klmn"));
        assert_eq!(all.len(), 6);

        let mut fixture = Fixture::new(todos);
        fixture.toggle();
        assert_eq!(fixture.first_row(), "✓ abcd");
        // Three rows is the header and two todo rows, so a page moves two rows.
        fixture.page(true);
        assert_eq!(fixture.first_row(), "  ij");
        fixture.page(true);
        assert_eq!(fixture.first_row(), "› klmn");
        let last = fixture.rows(6, 3);
        assert!(last[2].contains("op"), "{last:?}");
        fixture.page(false);
        assert_eq!(fixture.first_row(), "  efgh");
    }

    #[test]
    fn paging_up_after_the_terminal_grows_moves_a_full_page_from_the_shown_row() {
        let mut fixture = Fixture::new(wrapped_todos());
        fixture.toggle();
        fixture.rows(6, 3);
        fixture.page(true);
        fixture.page(true);
        assert_eq!(fixture.first_row(), "› klmn");
        // A taller area lowers the furthest scroll; the draw clamps to it, and a page up moves
        // the four-row page from the row that draw showed.
        assert_eq!(fixture.rows(6, 4)[1], "  ij");
        fixture.page(false);
        assert_eq!(fixture.rows(6, 4)[1], "✓ abcd");
        // The clamp is kept: shrinking back does not drift to the old scroll.
        fixture.page(true);
        fixture.rows(6, 20);
        assert_eq!(fixture.rows(6, 3)[1], "✓ abcd");
    }

    #[test]
    fn paging_moves_one_page_at_the_height_drawn() {
        let todos: Vec<_> = (0..20)
            .map(|i| item(&format!("Task {i:02}"), TodoStatus::Todo))
            .collect();
        let mut fixture = Fixture::new(todos);
        fixture.toggle();
        fixture.rows(20, 3);
        fixture.page(true);
        assert_eq!(fixture.rows(20, 3)[1], "○ Task 02");
        fixture.rows(20, 6);
        fixture.page(true);
        assert_eq!(fixture.rows(20, 6)[1], "○ Task 07");
    }

    #[test]
    fn a_checklist_with_no_rows_ignores_paging() {
        let mut fixture = Fixture::new(wrapped_todos());
        fixture.toggle();
        fixture.rows(6, 3);
        fixture.page(true);
        assert_eq!(fixture.first_row(), "  ij");
        // Drawn into no rows: there is no page, so paging leaves the scroll alone.
        fixture.rows(6, 1);
        let mut terminal = Terminal::new(TestBackend::new(6, 3)).unwrap();
        terminal
            .draw(|frame| fixture.checklist.view(frame, Rect::new(0, 0, 6, 0)))
            .unwrap();
        fixture.page(true);
        fixture.page(false);
        assert_eq!(fixture.first_row(), "  ij");
    }

    #[test]
    fn toggling_resets_the_scroll_and_a_compact_checklist_ignores_paging() {
        let mut fixture = Fixture::new(wrapped_todos());
        fixture.page(true);
        fixture.toggle();
        assert_eq!(fixture.first_row(), "✓ abcd");
        fixture.page(true);
        assert_eq!(fixture.first_row(), "  ij");
        fixture.toggle();
        assert!(fixture.rows(30, 3)[0].contains("Ctrl+T"));
        fixture.page(true);
        fixture.toggle();
        assert_eq!(fixture.first_row(), "✓ abcd");
    }

    #[test]
    fn compact_rows_lead_with_the_active_todo() {
        let mut fixture = Fixture::new(vec![
            item("write", TodoStatus::Done),
            item("test", TodoStatus::InProgress),
        ]);
        assert_eq!(
            fixture.rows(30, 3),
            ["Todos 1/2 · Ctrl+T", "› test", "✓ write"]
        );
    }

    #[test]
    fn expanded_rows_scroll_by_page_and_a_scroll_past_the_end_shows_the_last_page() {
        let many = (0..6).map(|i| item(&format!("t{i}"), TodoStatus::Todo));
        let mut fixture = Fixture::new(many.collect());
        fixture.toggle();
        fixture.rows(30, 3);
        fixture.page(true);
        assert_eq!(
            fixture.rows(30, 3),
            ["Todos 0/6 · Full · PgUp/PgDn …", "○ t2", "○ t3"]
        );
        for _ in 0..3 {
            fixture.page(true);
        }
        assert_eq!(
            fixture.rows(30, 3),
            ["Todos 0/6 · Full · PgUp/PgDn …", "○ t4", "○ t5"]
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

    #[test]
    fn the_scroll_returns_to_the_top_when_the_todos_change_and_not_when_they_do_not() {
        let many: Vec<_> = (0..6)
            .map(|i| item(&format!("t{i}"), TodoStatus::Todo))
            .collect();
        let mut fixture = Fixture::new(many.clone());
        fixture.toggle();
        fixture.rows(30, 3);
        fixture.page(true);
        assert_eq!(fixture.rows(30, 3)[1], "○ t2");
        // The same list again, rebuilt: nothing changed, so the scroll stays.
        fixture.set_todos(many.clone());
        assert_eq!(fixture.rows(30, 3)[1], "○ t2");
        // A different list starts at the top, and stays expanded.
        let mut replaced = many;
        replaced[0] = item("changed", TodoStatus::Todo);
        fixture.set_todos(replaced);
        let rows = fixture.rows(30, 3);
        assert_eq!(rows[1], "○ changed", "{rows:?}");
        assert!(rows[0].contains("Full"), "{rows:?}");
    }

    /// Settles a `todo` call whose snapshot equals the current todos: an identical replacement.
    fn settle_identical_replacement(fixture: &mut Fixture, settle: bool) {
        fixture.live.live.edit_for_test(|session| {
            apply_start_assistant_turn(session).unwrap();
            let snapshot = serde_json::json!({"todos": session.todos()});
            let id = apply_decider(session, |s| {
                s.append_provider_tool_call("p", "c", "todo", snapshot.to_string())
            })
            .unwrap();
            apply_decider(session, |s| {
                s.prepare_provider_tool(
                    id,
                    crate::tool::GateRequest::new(serde_json::json!({"todos": []})),
                )
            })
            .unwrap();
            apply_decider(session, |s| s.start_provider_tool_item(id)).unwrap();
            if settle {
                apply_decider(session, |s| {
                    s.settle_provider_tool(
                        id,
                        crate::tool::ToolResult::from_execution(
                            Ok(crate::tool::ToolOutput {
                                text: "Checklist updated.".into(),
                                data: Some(Box::new(snapshot)),
                                ..Default::default()
                            }),
                            true,
                        ),
                    )
                })
                .unwrap();
            }
        });
    }

    fn paged_fixture() -> Fixture {
        let mut fixture = Fixture::new(
            (0..6)
                .map(|i| item(&format!("t{i}"), TodoStatus::Todo))
                .collect(),
        );
        fixture.toggle();
        fixture.rows(30, 3);
        fixture.page(true);
        assert_eq!(fixture.rows(30, 3)[1], "○ t2");
        fixture
    }

    #[test]
    fn a_todo_call_still_running_keeps_the_scroll() {
        let mut fixture = paged_fixture();
        settle_identical_replacement(&mut fixture, false);
        assert_eq!(fixture.rows(30, 3)[1], "○ t2");
    }

    #[test]
    fn a_settled_todo_call_returns_the_scroll_to_the_top_once_even_when_the_todos_are_equal() {
        let mut fixture = paged_fixture();
        settle_identical_replacement(&mut fixture, true);
        assert_eq!(fixture.rows(30, 3)[1], "○ t0");
        fixture.page(true);
        assert_eq!(fixture.rows(30, 3)[1], "○ t2");
        fixture.live.live.edit_for_test(|session| {
            apply_response_text(session, "continuation").unwrap();
        });
        assert_eq!(fixture.rows(30, 3)[1], "○ t2");
    }
}
