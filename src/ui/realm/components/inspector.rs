use crate::ui::realm::agents::{InspectorMsg, InspectorState, agent_rows, inspector_props};
use crate::ui::realm::types::UiMsg;
use crate::ui::store::ui::{UiAction, inspected, phase, terminal_size, theme, verbosity};
use crate::ui::store::{AgentStore, Shared, UiStore};
use crate::ui::views::InspectorView;
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::NoUserEvent;
use tuirealm::event::{Event, Key, KeyModifiers};
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::ratatui::widgets::Paragraph;
use tuirealm::state::State;

const HINT: &str = "↑↓ agents · PgUp/PgDn scroll · Esc back · Ctrl-C stop viewed agent";

/// The Agent Inspector Component: one child's transcript, scrolled by its own keys. It selects
/// its props (the viewed child, its outcome, the width, the phase) in its draw and owns the
/// scroll, which it resolves there and sets to follow the latest output when the inspector opens
/// (the Agents picker asks the UI Store for it) or the viewed child changes. Esc, Ctrl-C and the row keys act through the
/// stores in `on`.
pub(crate) struct AgentInspector {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    view: InspectorView,
    state: InspectorState,
    /// The child the scroll belongs to; any other, or none, starts the scroll afresh.
    scrolled: Option<uuid::Uuid>,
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

    /// Esc closes, Ctrl-C stops the viewed child, Up and Down step through the children in the
    /// Agent List: Up from the first returns to the root, Down on the last stays.
    pub fn handle_key(&mut self, key: tuirealm::event::KeyEvent) {
        let Some(viewed) = self.ui.borrow().select(inspected) else {
            return;
        };
        match key.code {
            Key::Esc => self.ui.borrow_mut().dispatch(UiAction::Inspect(None)),
            Key::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.agent.borrow_mut().cancel(Some(viewed));
            }
            Key::Up | Key::Down => {
                let rows = agent_rows(self.agent.borrow().state(), Some(viewed));
                let at = rows.iter().position(|id| *id == viewed);
                let next = match (at, key.code) {
                    (Some(at), Key::Down) => match rows.get(at + 1) {
                        Some(next) => Some(*next),
                        None => return,
                    },
                    (Some(at), _) => at.checked_sub(1).map(|before| rows[before]),
                    (None, _) => None,
                };
                self.ui.borrow_mut().dispatch(UiAction::Inspect(next));
            }
            _ => {}
        }
    }
}

/// The scroll a key asks for, if it is one of the inspector's scroll keys.
fn scroll_msg(key: Key) -> Option<InspectorMsg> {
    match key {
        Key::PageUp => Some(InspectorMsg::PageUp),
        Key::PageDown => Some(InspectorMsg::PageDown),
        Key::Home => Some(InspectorMsg::Home),
        Key::End => Some(InspectorMsg::End),
        _ => None,
    }
}

impl Component for AgentInspector {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        self.follow_viewed();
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
        if area.height > 1 {
            frame.render_widget(
                Paragraph::new(HINT),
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

impl AppComponent<UiMsg, NoUserEvent> for AgentInspector {
    /// Scroll keys change the scroll here. Every other key acts through the stores (Esc closes,
    /// Ctrl-C stops the viewed child, Up and Down switch the viewed child) and the Screen
    /// re-derives focus. Switching also starts the scroll afresh, so keys after it in the same
    /// frame scroll the new child rather than the old one.
    fn on(&mut self, ev: &Event<NoUserEvent>) -> Option<UiMsg> {
        let Event::Keyboard(key) = ev else {
            return None;
        };
        self.follow_viewed();
        match scroll_msg(key.code) {
            Some(msg) => {
                self.state.update(msg);
                None
            }
            None => {
                self.handle_key(*key);
                self.follow_viewed();
                None
            }
        }
    }
}

#[cfg(test)]
mod tests;
