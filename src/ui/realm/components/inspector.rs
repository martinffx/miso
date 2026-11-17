use crate::agent::protocol::Command;
use crate::ui::realm::agents::{AgentViews, InspectAction, InspectorMsg, InspectorState};
use crate::ui::realm::types::UiMsg;
use crate::ui::store::ui::{phase, terminal_size};
use crate::ui::store::{AgentStore, Shared, UiStore};
use crate::ui::theme::UiTheme;
use crate::ui::views::InspectorView;
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::NoUserEvent;
use tuirealm::event::{Event, Key};
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::ratatui::widgets::Paragraph;
use tuirealm::state::State;

const HINT: &str = "↑↓ scroll · ←→ siblings · Esc root · Ctrl-C stop viewed agent";

/// The Agent Inspector Component: one child's transcript, scrolled by its own keys. It selects
/// its props (the viewed child, its outcome, the width, the phase) in its draw and owns the
/// scroll, which it clamps there and resets when the inspector opens or the viewed child
/// changes. The Model routes Esc, Ctrl-C and the sibling keys here through `handle_key` after
/// `update` has seen the message, so it can re-derive focus.
pub(crate) struct AgentInspector {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    views: Shared<AgentViews>,
    view: Shared<InspectorView>,
    state: InspectorState,
    theme: UiTheme,
}

impl AgentInspector {
    pub fn new(
        agent: Shared<AgentStore>,
        ui: Shared<UiStore>,
        views: Shared<AgentViews>,
        theme: UiTheme,
    ) -> Self {
        Self {
            agent,
            ui,
            views,
            view: Shared::default(),
            state: InspectorState::default(),
            theme,
        }
    }

    pub fn set_theme(&mut self, theme: UiTheme) {
        self.theme = theme;
    }

    /// Opens the inspector on `session_id`, scrolled to the top.
    pub fn open(&mut self, session_id: uuid::Uuid) {
        self.views.borrow_mut().open_inspector(session_id);
        self.state = InspectorState::default();
    }

    /// Esc closes, Ctrl-C stops the viewed child, a sibling key switches to the next child.
    pub fn handle_key(&mut self, key: tuirealm::event::KeyEvent) {
        let action = self.views.borrow_mut().inspect_key(key);
        if let InspectAction::Cancel(session_id) = action {
            self.agent.borrow_mut().dispatch(Command::SessionCommand {
                session_id,
                command: Box::new(Command::Cancel),
            });
        }
    }
}

/// The scroll a key asks for, if it is one of the inspector's scroll keys.
fn scroll_msg(key: Key) -> Option<InspectorMsg> {
    match key {
        Key::Up => Some(InspectorMsg::Up),
        Key::Down => Some(InspectorMsg::Down),
        Key::PageUp => Some(InspectorMsg::PageUp),
        Key::PageDown => Some(InspectorMsg::PageDown),
        Key::Home => Some(InspectorMsg::Home),
        Key::End => Some(InspectorMsg::End),
        _ => None,
    }
}

impl Component for AgentInspector {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        let (tick, (width, _)) = {
            let ui = self.ui.borrow();
            (ui.select(phase), ui.select(terminal_size))
        };
        let props = self
            .views
            .borrow()
            .inspector_props(width, tick, &self.theme);
        let mut view = self.view.borrow_mut();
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
    /// Scroll keys change the scroll here. Every other key is the Model's (Esc, Ctrl-C, the
    /// sibling keys, the prompt focus key), because it moves focus, cancels a child or switches
    /// the viewed child. A sibling key also starts the scroll afresh here, so keys after it in
    /// the same frame scroll the new child rather than the old one.
    fn on(&mut self, ev: &Event<NoUserEvent>) -> Option<UiMsg> {
        let Event::Keyboard(key) = ev else {
            return None;
        };
        match scroll_msg(key.code) {
            Some(msg) => {
                self.state.update(msg);
                None
            }
            None => {
                if matches!(key.code, Key::Left | Key::Right) {
                    self.state = InspectorState::default();
                }
                Some(UiMsg::InspectKey(*key))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuirealm::event::{KeyEvent, KeyModifiers};

    fn inspector() -> AgentInspector {
        AgentInspector::new(
            Shared::new(AgentStore::detached()),
            Shared::default(),
            Shared::default(),
            UiTheme::default(),
        )
    }

    fn key(code: Key) -> Event<NoUserEvent> {
        Event::Keyboard(KeyEvent::new(code, KeyModifiers::NONE))
    }

    #[test]
    fn scroll_keys_scroll_without_a_message() {
        let mut inspector = inspector();
        assert_eq!(inspector.on(&key(Key::PageDown)), None);
        assert_ne!(inspector.state, InspectorState::default());
    }

    #[test]
    fn esc_is_the_models_so_focus_is_rederived() {
        let esc = KeyEvent::new(Key::Esc, KeyModifiers::NONE);
        assert_eq!(inspector().on(&key(Key::Esc)), Some(UiMsg::InspectKey(esc)));
    }

    #[test]
    fn a_sibling_key_and_opening_start_the_scroll_afresh() {
        let mut inspector = inspector();
        inspector.on(&key(Key::PageDown));
        assert!(inspector.on(&key(Key::Right)).is_some());
        assert_eq!(inspector.state, InspectorState::default());

        inspector.on(&key(Key::PageDown));
        inspector.open(uuid::Uuid::new_v4());
        assert_eq!(inspector.state, InspectorState::default());
    }
}
