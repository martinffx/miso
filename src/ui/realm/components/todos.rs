use crate::agent::todo::{TodoItem, TodoStatus};
use crate::ui::realm::projection::split_and_wrap_lines;
use crate::ui::realm::text::SafeText;
use crate::ui::realm::types::UiMsg;
use crate::ui::store::ui::checklist_expanded;
use crate::ui::store::{AgentStore, Shared, UiStore};
use crate::ui::theme::UiTheme;
use crate::ui::views::{ChecklistProps, ChecklistView};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::Event;
use tuirealm::event::NoUserEvent;
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::state::State;
use unicode_width::UnicodeWidthStr;

/// What the checklist draw shows: compact, or expanded at a scroll. The scroll here is a copy
/// of [`ChecklistState`]'s, clamped when drawn.
#[derive(Debug, Default)]
pub(crate) enum TodoView {
    #[default]
    Compact,
    Full {
        scroll: usize,
    },
}

impl TodoView {
    /// The view for the store's expansion, at the top.
    pub fn new(expanded: bool) -> Self {
        if expanded {
            Self::Full { scroll: 0 }
        } else {
            Self::Compact
        }
    }

    pub fn is_full(&self) -> bool {
        matches!(self, Self::Full { .. })
    }

    #[cfg(test)]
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
        let done = todos
            .iter()
            .filter(|item| item.status == TodoStatus::Done)
            .count();
        self.lines_over((done, todos.len()), &content, width, height, theme)
    }

    /// The header and the visible slice of already wrapped `content`, for `(done, total)` todos.
    pub fn lines_over(
        &self,
        (done, total): (usize, usize),
        content: &[Line<'static>],
        width: u16,
        height: u16,
        theme: &UiTheme,
    ) -> Vec<Line<'static>> {
        if total == 0 || width == 0 || height == 0 {
            return Vec::new();
        }
        let visible = usize::from(height.saturating_sub(1)).min(content.len());
        let scroll = match self {
            Self::Full { scroll } => (*scroll).min(content.len().saturating_sub(visible)),
            Self::Compact => 0,
        };
        let mut header = format!("Todos {done}/{total}");
        if done == total {
            header.push_str(" · Done");
        }
        if self.is_full() {
            header.push_str(" · Full · PgUp/PgDn");
        } else if total > visible {
            header.push_str(&format!(" · {} hidden", total - visible));
        }
        header.push_str(" · Ctrl+T");
        let mut lines = vec![Line::styled(
            ellipsize(&header, width.into()),
            theme.accent_bold,
        )];
        lines.extend(content.iter().skip(scroll).take(visible).cloned());
        lines
    }

    /// Every row below the header, wrapped to `width`.
    pub fn content_lines(
        &self,
        todos: &[TodoItem],
        width: u16,
        theme: &UiTheme,
    ) -> Vec<Line<'static>> {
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

/// Moves the Checklist up one page. The Model sends it for PgUp while the Composer has the keyboard.
pub const CHECKLIST_CMD_PAGE_UP: &str = "miso.checklist.page_up";
/// Moves the Checklist down one page.
pub const CHECKLIST_CMD_PAGE_DOWN: &str = "miso.checklist.page_down";
/// The todos were replaced or a todo call settled: scroll back to the top.
pub const CHECKLIST_CMD_RESET_SCROLL: &str = "miso.checklist.reset_scroll";

/// The Checklist Component: the Session's todos, compact or expanded and scrolled. It selects the
/// todos from the Agent Store and whether it is expanded from the UI Store, keeps its wrapped rows
/// in a `Memo` and its scroll as local state; its draw clamps that scroll.
pub(crate) struct Checklist {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    rows: Shared<ChecklistView>,
    theme: UiTheme,
    state: ChecklistState,
}

impl Checklist {
    /// `rows` is shared with the root layout, which asks it for the height to give the Checklist.
    pub fn new(
        agent: Shared<AgentStore>,
        ui: Shared<UiStore>,
        rows: Shared<ChecklistView>,
        theme: UiTheme,
    ) -> Self {
        Self {
            agent,
            ui,
            rows,
            theme,
            state: ChecklistState::default(),
        }
    }

    pub fn set_theme(&mut self, theme: UiTheme) {
        self.theme = theme;
    }
}

impl Component for Checklist {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        let props = checklist_props(&self.agent, &self.ui, &self.theme);
        if !props.expanded {
            self.state.reset_scroll();
        }
        let mut rows = self.rows.borrow_mut();
        let content = rows.content(&props, area.width);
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
        let view = match props.expanded {
            true => TodoView::Full {
                scroll: self.state.scroll(),
            },
            false => TodoView::Compact,
        };
        let lines = view.lines_over(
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
        match cmd {
            Cmd::Custom(CHECKLIST_CMD_RESET_SCROLL) => {
                self.state.reset_scroll();
                CmdResult::NoChange
            }
            Cmd::Custom(CHECKLIST_CMD_PAGE_UP | CHECKLIST_CMD_PAGE_DOWN) => {
                if self.ui.borrow().select(checklist_expanded) {
                    self.state.page(cmd == Cmd::Custom(CHECKLIST_CMD_PAGE_DOWN));
                }
                CmdResult::NoChange
            }
            cmd => CmdResult::Invalid(cmd),
        }
    }
}

impl AppComponent<UiMsg, NoUserEvent> for Checklist {
    /// Its keys reach it as commands from the Model, which knows when a prompt or picker owns them.
    fn on(&mut self, _ev: &Event<NoUserEvent>) -> Option<UiMsg> {
        None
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

    use crate::ui::store::ui::UiAction;
    use ratatui::{Terminal, backend::TestBackend};

    /// A Checklist over real stores: todos published through a Live Session, expansion in the UI Store.
    struct Fixture {
        checklist: Checklist,
        ui: Shared<UiStore>,
        live: crate::agent::live_session::LiveSession,
        _dir: tempfile::TempDir,
    }

    impl Fixture {
        fn new(todos: Vec<TodoItem>) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let project =
                crate::project::Project::from_cwd(std::path::Path::new("/tmp/projects/miso"))
                    .unwrap();
            let session_store = crate::session_store::SessionStore::new(dir.path().into(), project);
            let (live, view) = crate::agent::live_session::LiveSession::start(
                session_store,
                crate::agent::live_session::StartupSessionMode::New,
            )
            .unwrap();
            let (sink, _rx) = tokio::sync::mpsc::unbounded_channel();
            let agent = Shared::new(AgentStore::new(view, sink));
            let ui = Shared::<UiStore>::default();
            let checklist = Checklist::new(
                agent,
                ui.clone(),
                Shared::new(ChecklistView::default()),
                UiTheme::default(),
            );
            let mut fixture = Self {
                checklist,
                ui,
                live,
                _dir: dir,
            };
            fixture.set_todos(todos);
            fixture
        }

        fn set_todos(&mut self, todos: Vec<TodoItem>) {
            self.live
                .update(|session| *session.todos_mut_for_test() = todos.into_iter().collect());
        }

        fn toggle(&mut self) {
            self.ui.borrow_mut().dispatch(UiAction::ToggleChecklist);
        }

        fn page(&mut self, down: bool) {
            let cmd = if down {
                CHECKLIST_CMD_PAGE_DOWN
            } else {
                CHECKLIST_CMD_PAGE_UP
            };
            self.checklist.perform(Cmd::Custom(cmd));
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
    fn full_view_wraps_saved_order_and_pages_every_rendered_row() {
        let todos = wrapped_todos();
        let all = TodoView::Full { scroll: 0 }.lines(&todos, 6, 20, &UiTheme::default());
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
}
