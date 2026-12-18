use crate::ui::realm::agents::{InspectorMsg, InspectorState, agent_rows, inspector_props};
use crate::ui::realm::types::UiMsg;
use crate::ui::store::agent::{AgentState, SubmissionSource, awaiting, child};
use crate::ui::store::screen::{Keys, current};
use crate::ui::store::ui::{UiAction, inspected, phase, terminal_size, theme, verbosity};
use crate::ui::store::{AgentStore, Shared, UiStore};
use crate::ui::theme::UiTheme;
use crate::ui::views::InspectorView;
use crate::ui::views::agent_header::identity_color;
use crate::ui::views::projection::truncate_to_display_width;
use crate::ui::views::text::one_line;
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::Event;
use tuirealm::event::Key;
use tuirealm::event::NoUserEvent;
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::ratatui::style::Style;
use tuirealm::ratatui::text::{Line, Span};
use tuirealm::ratatui::widgets::Paragraph;
use tuirealm::state::State;
use uuid::Uuid;

/// The Agent Inspector Component: one child's transcript over the whole area it is given. It
/// selects its props (the viewed child, the width, the phase) in its draw and owns the scroll,
/// which it resolves there and sets to follow the latest output when the inspector opens (the
/// Agents picker asks the UI Store for it) or the viewed child changes. It never has the keys:
/// the Composer does, and the Application hands it the keys that scroll the transcript, PgUp and
/// PgDn, and Enter, which follows the output once a message to the viewed child is sent. Home and
/// End are the Composer's, so they never reach it.
pub(crate) struct AgentInspector {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    view: InspectorView,
    state: InspectorState,
    /// The child the scroll belongs to; any other, or none, starts the scroll afresh.
    scrolled: Option<Uuid>,
}

impl AgentInspector {
    pub fn new(agent: Shared<AgentStore>, ui: Shared<UiStore>) -> Self {
        Self {
            agent,
            ui,
            view: InspectorView::default(),
            state: InspectorState::default(),
            scrolled: None,
        }
    }

    /// Starts the scroll following when the viewed child is not the one it belongs to: the
    /// inspector was just opened, or another row is now viewed.
    fn follow_viewed(&mut self) {
        let viewed = self.ui.borrow().select(inspected);
        if viewed != self.scrolled {
            self.scrolled = viewed;
            self.state = InspectorState::default();
        }
    }

    /// Whether the Composer has the keys, so a key that reaches the inspector too is the
    /// transcript's: a prompt or a Modal that has them owns PgUp and PgDn itself.
    fn composer_has_keys(&self) -> bool {
        let agent = self.agent.borrow();
        self.ui.borrow().select(|ui| current(&agent, ui).keys) == Keys::Composer
    }

    /// Whether a message to the viewed child was just sent and awaits its answer.
    fn sent_to_viewed(&self) -> bool {
        let Some(viewed) = self.ui.borrow().select(inspected) else {
            return false;
        };
        awaiting(self.agent.borrow().state()).is_some_and(|awaiting| {
            matches!(
                awaiting.source,
                SubmissionSource::Composer { agent: Some(to), .. } if to == viewed
            )
        })
    }
}

/// Views the agent a step along the Agent List from the Viewed Agent: Down from main views the
/// first Subagent and Down from the last stays; Up from the first returns to main and Up in main
/// does nothing. A Subagent the list no longer shows returns to main.
pub(crate) fn step_view(agent: &Shared<AgentStore>, ui: &Shared<UiStore>, down: bool) {
    let viewed = ui.borrow().select(inspected);
    let rows = agent_rows(agent.borrow().state(), viewed);
    let next = match viewed {
        None if down => match rows.first() {
            Some(first) => Some(*first),
            None => return,
        },
        None => return,
        Some(viewed) => match rows.iter().position(|id| *id == viewed) {
            Some(at) if down => match rows.get(at + 1) {
                Some(next) => Some(*next),
                None => return,
            },
            Some(at) => at.checked_sub(1).map(|before| rows[before]),
            None => None,
        },
    };
    ui.borrow_mut().dispatch(UiAction::Inspect(next));
}

/// A key or paste while the Agent List has the keys, handled before the Composer sees it. Up and
/// Down switch the Viewed Agent along the list, Enter gives the keys to the Composer of the agent
/// in view and Esc also returns to main; each is consumed, and `true` is returned. Any other key
/// or paste gives the keys to the Composer and returns `false`, so the Composer takes it as its
/// own: a typed character is kept. An event that is no input, and every event while the list
/// does not have the keys, changes nothing.
pub(crate) fn agent_list_key(
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    ev: &Event<NoUserEvent>,
) -> bool {
    if ui.borrow().select(|ui| current(&agent.borrow(), ui).keys) != Keys::AgentList {
        return false;
    }
    let code = match ev {
        Event::Keyboard(key) if key.modifiers.is_empty() => Some(key.code),
        Event::Keyboard(_) | Event::Paste(_) => None,
        _ => return false,
    };
    match code {
        Some(Key::Up) => step_view(agent, ui, false),
        Some(Key::Down) => step_view(agent, ui, true),
        Some(Key::Esc) => {
            ui.borrow_mut().dispatch(UiAction::Inspect(None));
            ui.borrow_mut().dispatch(UiAction::BlurList);
        }
        Some(Key::Enter) => ui.borrow_mut().dispatch(UiAction::BlurList),
        _ => {
            ui.borrow_mut().dispatch(UiAction::BlurList);
            return false;
        }
    }
    true
}

/// What the Composer shows of the Viewed Subagent: who a message goes to.
pub(crate) struct ViewedAgent {
    name: String,
    label: String,
    style: Style,
}

impl ViewedAgent {
    /// The Subagent `id` as the root lists it, or `None` for main and a Subagent it does not list.
    pub(crate) fn of(agent: &AgentState, id: Option<Uuid>, theme: &UiTheme) -> Option<Self> {
        let delegation = child(agent, id?)?.session().delegation()?;
        Some(Self {
            name: one_line(&delegation.definition),
            label: one_line(&delegation.label),
            style: Style::default().fg(identity_color(
                &delegation.definition,
                delegation.color,
                theme,
            )),
        })
    }

    /// What the empty Composer says.
    fn placeholder(&self) -> String {
        format!("Message @{}…", self.name)
    }

    /// Draws the placeholder on the first row of the Composer's text `area`, after the cursor.
    pub(crate) fn draw_placeholder(&self, frame: &mut Frame, area: Rect, style: Style) {
        let after_cursor = Rect::new(area.x + 1, area.y, area.width.saturating_sub(1), 1);
        frame.render_widget(
            Paragraph::new(self.placeholder()).style(style),
            after_cursor,
        );
    }

    /// The Composer's top border, `width` wide, with the label in it in the agent's colour.
    pub(crate) fn border(&self, width: u16, border: Style) -> Line<'static> {
        let width = usize::from(width);
        let label = truncate_to_display_width(&self.label, width.saturating_sub(4));
        let used = 3 + Span::raw(label.as_str()).width();
        Line::from(vec![
            Span::styled("─ ", border),
            Span::styled(label, self.style),
            Span::styled(
                format!(" {}", "─".repeat(width.saturating_sub(used))),
                border,
            ),
        ])
    }
}

/// The scroll a key asks for, if it is one of the inspector's scroll keys.
fn scroll_msg(key: Key) -> Option<InspectorMsg> {
    match key {
        Key::PageUp => Some(InspectorMsg::PageUp),
        Key::PageDown => Some(InspectorMsg::PageDown),
        _ => None,
    }
}

impl Component for AgentInspector {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        // Drawn into no area while no child is viewed, so it forgets its scroll once the view
        // closes, and a reopened view follows afresh.
        self.follow_viewed();
        if area.height == 0 {
            return;
        }
        let (tick, (width, _), theme, verbosity) = {
            let ui = self.ui.borrow();
            (
                ui.select(phase),
                ui.select(terminal_size),
                ui.select(theme),
                ui.select(verbosity),
            )
        };
        let viewed = self.ui.borrow().select(inspected);
        let props = inspector_props(
            self.agent.borrow().state(),
            viewed,
            width,
            tick,
            &theme,
            verbosity,
        );
        let view = &mut self.view;
        if let Some(props) = props {
            view.apply_props(props);
        }
        let row = self.state.drawn(view.max_scroll(area.height));
        view.draw(row, area, frame);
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

impl AppComponent<UiMsg, NoUserEvent> for AgentInspector {
    /// The keys the Application hands it while the Composer has the keyboard: a scroll key
    /// changes the scroll here, and Enter follows the latest output when it sent a message to the
    /// viewed child. Switching the viewed child starts the scroll afresh, so a key after it in
    /// the same frame scrolls the new child rather than the old one.
    fn on(&mut self, ev: &Event<NoUserEvent>) -> Option<UiMsg> {
        let Event::Keyboard(key) = ev else {
            return None;
        };
        self.follow_viewed();
        if !self.composer_has_keys() {
            return None;
        }
        let msg = match key.code {
            Key::Enter if self.sent_to_viewed() => Some(InspectorMsg::End),
            code => scroll_msg(code),
        };
        if let Some(msg) = msg {
            self.state.update(msg);
        }
        None
    }
}

#[cfg(test)]
mod tests;
