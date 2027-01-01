//! One visit to /usage or /context. Inspecting a call here never changes the Viewed Agent.
//! Choosing a Subagent that is not loaded asks for its Session.
use crate::agents::pending_text;
use crate::types::UiMsg;
use miso_core::identity::Same;
use miso_core::keymap::{Chord, EditCommand, KeyAction, Resolution};
use miso_core::types::{ContextBreakdown, SessionUsage};
use miso_ui_components::context::{self, Group, RowId};
use miso_ui_components::text::{one_line, wrap_words};
use miso_ui_components::{Memo, theme::UiTheme, usage};
use miso_ui_store::agent::{ChildrenSlice, child, children_in_launch_order, children_slice};
use miso_ui_store::ui::{UiAction, UsageTab, usage_context};
use miso_ui_store::{AgentStore, Shared, UiStore};
use ratatui::text::{Line, Span};
use std::collections::BTreeSet;
use std::sync::Arc;
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::{Event, Key, MouseButton, MouseEventKind, NoUserEvent};
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::state::State;
use uuid::Uuid;

#[derive(Clone, PartialEq, Eq)]
enum Target {
    Selector,
    Session(Option<Uuid>),
    Detail(RowId),
}

struct Row {
    line: Line<'static>,
    target: Option<Target>,
}

impl Row {
    fn plain(line: Line<'static>) -> Self {
        Self { line, target: None }
    }
}

struct SelectorProps {
    children: Arc<ChildrenSlice>,
    selected: Option<Uuid>,
    open: bool,
    theme: UiTheme,
}

impl Same for SelectorProps {
    fn same(&self, other: &Self) -> bool {
        let Self {
            children,
            selected,
            open,
            theme,
        } = self;
        children.same(&other.children)
            && *selected == other.selected
            && *open == other.open
            && *theme == other.theme
    }
}

struct Props {
    tab: UsageTab,
    /// What the Context tab says in place of a chosen Subagent that is not loaded.
    pending: Option<String>,
    usage: SessionUsage,
    breakdown: Option<Arc<ContextBreakdown>>,
    expanded: BTreeSet<Group>,
    theme: UiTheme,
    width: u16,
}

impl Same for Props {
    fn same(&self, other: &Self) -> bool {
        self.tab == other.tab
            && self.pending == other.pending
            && self.width == other.width
            && self.theme == other.theme
            && self.breakdown.same(&other.breakdown)
            && self.expanded == other.expanded
            && self.usage == other.usage
    }
}

impl Props {
    fn rows(&self) -> Vec<Row> {
        match self.tab {
            UsageTab::Usage => usage::lines(&self.usage, &self.theme, self.width)
                .into_iter()
                .map(Row::plain)
                .collect(),
            UsageTab::Context if let Some(pending) = &self.pending => {
                wrap_words(pending, self.width.into())
                    .into_iter()
                    .map(|row| Row::plain(Line::styled(row.text, self.theme.muted)))
                    .collect()
            }
            UsageTab::Context => context::lines(
                &self.usage,
                self.breakdown.as_deref(),
                &self.expanded,
                &self.theme,
                self.width,
            )
            .into_iter()
            .map(|row| Row {
                line: row.line,
                target: row.id.map(Target::Detail),
            })
            .collect(),
        }
    }
}

struct Visit {
    opening: Arc<UsageTab>,
    tab: UsageTab,
    usage_offset: usize,
    context_offset: usize,
    session: Option<Uuid>,
    choosing: bool,
    expanded: BTreeSet<Group>,
    focus: Target,
}

impl Visit {
    fn new(opening: Arc<UsageTab>) -> Self {
        Self {
            tab: *opening,
            opening,
            usage_offset: 0,
            context_offset: 0,
            session: None,
            choosing: false,
            expanded: BTreeSet::new(),
            focus: Target::Selector,
        }
    }

    fn offset(&mut self) -> &mut usize {
        match self.tab {
            UsageTab::Usage => &mut self.usage_offset,
            UsageTab::Context => &mut self.context_offset,
        }
    }

    fn choose(&mut self, id: Option<Uuid>) {
        self.choosing = false;
        self.focus = Target::Selector;
        self.context_offset = 0;
        if self.session != id {
            self.session = id;
            self.expanded.clear();
        }
    }

    fn activate(&mut self, target: Target) {
        match target {
            Target::Selector => {
                self.choosing = !self.choosing;
                self.focus = if self.choosing {
                    Target::Session(self.session)
                } else {
                    Target::Selector
                };
            }
            Target::Session(id) => self.choose(id),
            Target::Detail(RowId::Group(ref group)) => {
                if !self.expanded.remove(group) {
                    self.expanded.insert(group.clone());
                }
                self.focus = target;
            }
            Target::Detail(_) => self.focus = target,
        }
    }
}

/// A tab's lines retain their identities when the grid changes height or a row wraps.
struct Page<'a> {
    selector: &'a [Row],
    body: &'a [Row],
}

impl Page<'_> {
    fn len(&self) -> usize {
        self.selector.len() + self.body.len()
    }

    fn row(&self, index: usize) -> Option<&Row> {
        if index < self.selector.len() {
            self.selector.get(index)
        } else {
            self.body.get(index - self.selector.len())
        }
    }

    fn target(&self, index: usize) -> Option<&Target> {
        self.row(index)?.target.as_ref()
    }

    fn find(&self, target: &Target) -> Option<usize> {
        (0..self.len()).find(|&at| self.target(at) == Some(target))
    }

    fn next(&self, start: usize, down: bool) -> Option<usize> {
        let start_id = self.target(start);
        let selectable = |&at: &usize| self.target(at).is_some_and(|id| Some(id) != start_id);
        if down {
            (start + 1..self.len()).find(selectable)
        } else {
            (0..start).rev().find(selectable)
        }
    }
}

pub struct UsageContext {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    visit: Visit,
    rows: Memo<Props, Vec<Row>>,
    selector: Memo<SelectorProps, Vec<Row>>,
    area: Rect,
    body: Rect,
}

impl UsageContext {
    pub fn new(agent: Shared<AgentStore>, ui: Shared<UiStore>) -> Self {
        Self {
            agent,
            ui,
            visit: Visit::new(Arc::new(UsageTab::Usage)),
            rows: Memo::new(),
            selector: Memo::new(),
            area: Rect::default(),
            body: Rect::default(),
        }
    }

    fn follow_opening(&mut self) {
        if let Some(request) = self.ui.borrow().select(usage_context)
            && !Arc::ptr_eq(&request, &self.visit.opening)
        {
            self.visit = Visit::new(request);
        }
    }

    /// Returns whether the selected Session has a breakdown for the reported usage.
    fn refresh(&mut self, width: u16, theme: &UiTheme) -> bool {
        let agent = self.agent.borrow();
        let state = agent.state();
        let mut usage = SessionUsage::default();
        let mut breakdown = None;
        let mut pending = None;
        match self.visit.tab {
            UsageTab::Usage => {
                self.selector = Memo::new();
                usage = agent.usage_with_running_subagents();
            }
            UsageTab::Context => {
                let selected = self.visit.session.and_then(|id| child(state, id));
                if self.visit.session.is_some() && selected.is_none() {
                    self.visit.choose(None);
                }
                pending = selected.and_then(|entry| pending_text(entry.history()));
                let session = match selected {
                    Some(entry) => entry.session(),
                    None => agent.root(),
                };
                if let Some(session) = session {
                    usage = session.usage().clone();
                    breakdown = session.live().context_breakdown().cloned();
                }
                let props = SelectorProps {
                    children: children_slice(state),
                    selected: self.visit.session,
                    open: self.visit.choosing,
                    theme: theme.clone(),
                };
                self.selector.get(props, |props| {
                    let label =
                        selected.map_or_else(|| "main".to_owned(), |entry| one_line(entry.label()));
                    let marker = if props.open { "▾" } else { "▸" };
                    let mut rows = vec![Row {
                        line: Line::styled(format!("{marker} {label}"), props.theme.primary_bold),
                        target: Some(Target::Selector),
                    }];
                    if props.open {
                        let mut option = |id, name: &str| {
                            let current = if id == props.selected { "✓" } else { " " };
                            rows.push(Row {
                                line: Line::styled(
                                    format!("  {current} {}", one_line(name)),
                                    props.theme.primary,
                                ),
                                target: Some(Target::Session(id)),
                            });
                        };
                        option(None, "main");
                        for entry in children_in_launch_order(state) {
                            option(Some(entry.id()), entry.label());
                        }
                    }
                    rows
                });
            }
        }
        let has_details = breakdown
            .as_ref()
            .is_some_and(|b| Some(b.fill) == usage.last_call);
        let props = Props {
            tab: self.visit.tab,
            pending,
            usage,
            breakdown,
            expanded: self.visit.expanded.clone(),
            theme: theme.clone(),
            width,
        };
        self.rows.get(props, Props::rows);
        has_details
    }

    fn page(&self) -> Page<'_> {
        Page {
            selector: self.selector.cached().map_or(&[], Vec::as_slice),
            body: self.rows.cached().map_or(&[], Vec::as_slice),
        }
    }

    fn max_offset(&self) -> usize {
        self.page().len().saturating_sub(self.body.height.into())
    }

    fn scroll(&mut self, delta: isize) {
        let end = self.max_offset();
        let offset = self.visit.offset();
        *offset = offset.saturating_add_signed(delta).min(end);
    }

    fn visible_offset(&mut self, follow: bool, has_details: bool) -> usize {
        if self.visit.tab == UsageTab::Context {
            match self.page().find(&self.visit.focus) {
                Some(index) if follow => {
                    let last = usize::from(self.body.height.saturating_sub(1));
                    self.visit.context_offset = self
                        .visit
                        .context_offset
                        .clamp(index.saturating_sub(last), index);
                }
                // Usage and its live detail can land in separate frames. Show only the
                // new summary while retaining the user's place in the expanded tree.
                None if !has_details && matches!(self.visit.focus, Target::Detail(_)) => return 0,
                None => {
                    self.visit.focus = Target::Selector;
                    self.visit.context_offset = 0;
                }
                _ => {}
            }
        }
        self.scroll(0);
        *self.visit.offset()
    }

    fn navigate(&mut self, down: bool) {
        if self.visit.tab == UsageTab::Usage {
            self.scroll(if down { 1 } else { -1 });
            return;
        }
        let page = self.page();
        let current = page.find(&self.visit.focus).unwrap_or(0);
        let top = self.visit.context_offset.min(self.max_offset());
        let height = usize::from(self.body.height);
        let bottom = top + height.saturating_sub(1);
        let next = if current < top || current > bottom {
            if down {
                (top..=bottom).find(|&i| page.target(i).is_some())
            } else {
                (top..=bottom).rev().find(|&i| page.target(i).is_some())
            }
        } else {
            page.next(current, down)
        };
        if let Some(index) = next {
            self.visit.focus = page.target(index).unwrap().clone();
            self.visit.context_offset =
                top.clamp(index.saturating_sub(height.saturating_sub(1)), index);
        } else {
            self.scroll(if down { 1 } else { -1 });
        }
    }

    fn switch(&mut self, tab: UsageTab) {
        self.visit.tab = tab;
    }

    fn activate(&mut self, target: Target) {
        if let Target::Session(id) = target {
            self.agent.borrow_mut().choose_subagent(id);
        }
        self.visit.activate(target);
    }

    /// Several keys can arrive before the next frame. Navigation and drawing use the same rows.
    fn prepare(&mut self, area: Rect, theme: &UiTheme) -> usize {
        let height = area.height.saturating_sub(2);
        let body_changed = self.body.width != area.width || self.body.height != height;
        // Follow a visible row as it moves. Keep a deliberate scroll across tab switches.
        let top = self.visit.context_offset;
        let follow = body_changed
            || (self.visit.tab == UsageTab::Context
                && self.selector.cached().is_some()
                && self
                    .page()
                    .find(&self.visit.focus)
                    .is_none_or(|index| (top..top + usize::from(height)).contains(&index)));
        self.body = Rect::new(area.x, area.y.saturating_add(1), area.width, height);
        let has_details = self.refresh(self.body.width, theme);
        self.visible_offset(follow, has_details)
    }

    fn key(&mut self, key: &tuirealm::event::KeyEvent) {
        let action = self
            .ui
            .borrow()
            .select(|s| s.keymap.resolve(&[], Chord::from(key)));
        if key.code != Key::Esc {
            let theme = self.ui.borrow().select(crate::theme);
            self.prepare(self.area, &theme);
        }
        match key.code {
            Key::Esc => {
                self.ui.borrow_mut().dispatch(UiAction::CloseUsageContext);
                // Drop references to the closed Session and its last report.
                self.rows = Memo::new();
                self.selector = Memo::new();
            }
            Key::Tab | Key::BackTab => self.switch(match self.visit.tab {
                UsageTab::Usage => UsageTab::Context,
                UsageTab::Context => UsageTab::Usage,
            }),
            Key::Enter if self.visit.tab == UsageTab::Context => {
                self.activate(self.visit.focus.clone())
            }
            Key::Up => self.navigate(false),
            Key::Down => self.navigate(true),
            Key::PageUp => self.scroll(-isize::try_from(self.body.height).unwrap_or_default()),
            Key::PageDown => self.scroll(isize::try_from(self.body.height).unwrap_or_default()),
            Key::Home => {
                *self.visit.offset() = 0;
                if self.visit.tab == UsageTab::Context {
                    self.visit.focus = Target::Selector;
                }
            }
            Key::End => {
                self.scroll(isize::MAX);
                if self.visit.tab == UsageTab::Context {
                    let page = self.page();
                    if let Some(id) = (0..page.len()).rev().find_map(|i| page.target(i)) {
                        self.visit.focus = id.clone();
                    }
                }
            }
            _ => match action {
                Resolution::Bound(KeyAction::Edit(EditCommand::CursorUp)) => self.navigate(false),
                Resolution::Bound(KeyAction::Edit(EditCommand::CursorDown)) => self.navigate(true),
                _ => {}
            },
        }
    }

    fn mouse(&mut self, mouse: &tuirealm::event::MouseEvent) {
        if !self.area.contains((mouse.column, mouse.row).into()) {
            return;
        }
        match mouse.kind {
            MouseEventKind::ScrollUp => self.scroll(-3),
            MouseEventKind::ScrollDown => self.scroll(3),
            MouseEventKind::Down(MouseButton::Left) if mouse.row == self.area.y => {
                match mouse.column - self.area.x {
                    0..=8 => self.switch(UsageTab::Usage),
                    9..=19 => self.switch(UsageTab::Context),
                    _ => {}
                }
            }
            MouseEventKind::Down(MouseButton::Left)
                if self.visit.tab == UsageTab::Context
                    && self.body.contains((mouse.column, mouse.row).into()) =>
            {
                let idx = self.visit.context_offset.min(self.max_offset())
                    + usize::from(mouse.row - self.body.y);
                if let Some(target) = self.page().target(idx).cloned() {
                    self.activate(target);
                }
            }
            _ => {}
        }
    }
}

impl Component for UsageContext {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        self.follow_opening();
        self.area = area;
        let theme = self.ui.borrow().select(crate::theme);
        let active = self.visit.tab;
        let tab = |label, tab| {
            Span::styled(
                label,
                if active == tab {
                    theme.accent_reversed
                } else {
                    theme.secondary
                },
            )
        };
        let tabs = Line::from(vec![
            tab("  Usage  ", UsageTab::Usage),
            tab("  Context  ", UsageTab::Context),
        ]);
        frame.render_widget(tabs, area);
        let offset = self.prepare(area, &theme);
        let height = self.body.height;
        let page = self.page();
        for (i, row) in page
            .selector
            .iter()
            .chain(page.body)
            .skip(offset)
            .take(usize::from(height))
            .enumerate()
        {
            let at = Rect::new(self.body.x, self.body.y + i as u16, self.body.width, 1);
            let line = if row.target.as_ref() == Some(&self.visit.focus) {
                row.line.clone().patch_style(theme.accent_reversed)
            } else {
                row.line.clone()
            };
            frame.render_widget(line, at);
        }
        if area.height >= 2 {
            let hint = if area.width < 58 {
                "Tab switch   Esc close"
            } else if active == UsageTab::Usage {
                "Tab switch   ↑↓ scroll   Esc close"
            } else {
                "Tab switch   ↑↓ navigate   Enter expand/fold   Esc close"
            };
            frame.render_widget(
                Line::styled(hint, theme.secondary),
                Rect::new(area.x, area.bottom() - 1, area.width, 1),
            );
        }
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

impl AppComponent<UiMsg, NoUserEvent> for UsageContext {
    fn on(&mut self, event: &Event<NoUserEvent>) -> Option<UiMsg> {
        if crate::footer_selection::dismiss(&self.ui, event) {
            return None;
        }
        self.follow_opening();
        match event {
            Event::Keyboard(key) => self.key(key),
            Event::Mouse(mouse) => self.mouse(mouse),
            _ => {}
        }
        None
    }
}
