use crate::agent::protocol::Command;
use crate::ui::realm::agents::{InspectorMsg, InspectorState, inspector_props, sibling};
use crate::ui::realm::types::UiMsg;
use crate::ui::store::ui::{UiAction, inspected, phase, terminal_size, theme};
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

const HINT: &str = "↑↓ scroll · ←→ siblings · Esc root · Ctrl-C stop viewed agent";

/// The Agent Inspector Component: one child's transcript, scrolled by its own keys. It selects
/// its props (the viewed child, its outcome, the width, the phase) in its draw and owns the
/// scroll, which it clamps there and resets when the inspector opens or the viewed child
/// changes. Esc, Ctrl-C and the sibling keys act through the stores in `on`.
pub(crate) struct AgentInspector {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    view: InspectorView,
    state: InspectorState,
}

impl AgentInspector {
    pub fn new(agent: Shared<AgentStore>, ui: Shared<UiStore>) -> Self {
        Self {
            agent,
            ui,
            view: InspectorView::default(),
            state: InspectorState::default(),
        }
    }

    /// Opens the inspector on `session_id`, scrolled to the top.
    pub fn open(&mut self, session_id: uuid::Uuid) {
        self.ui
            .borrow_mut()
            .dispatch(UiAction::Inspect(Some(session_id)));
        self.state = InspectorState::default();
    }

    /// Esc closes, Ctrl-C stops the viewed child, a sibling key switches to the next child.
    pub fn handle_key(&mut self, key: tuirealm::event::KeyEvent) {
        let Some(viewed) = self.ui.borrow().select(inspected) else {
            return;
        };
        match key.code {
            Key::Esc => self.ui.borrow_mut().dispatch(UiAction::Inspect(None)),
            Key::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.agent.borrow_mut().dispatch(Command::SessionCommand {
                    session_id: viewed,
                    command: Box::new(Command::Cancel),
                });
            }
            Key::Left | Key::Right => {
                let next = sibling(self.agent.borrow().state(), viewed, key.code == Key::Right);
                if let Some(next) = next {
                    self.ui.borrow_mut().dispatch(UiAction::Inspect(Some(next)));
                }
            }
            _ => {}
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
        let (tick, (width, _), theme) = {
            let ui = self.ui.borrow();
            (ui.select(phase), ui.select(terminal_size), ui.select(theme))
        };
        let viewed = self.ui.borrow().select(inspected);
        let props = inspector_props(self.agent.borrow().state(), viewed, width, tick, &theme);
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
    /// Ctrl-C stops the viewed child, a sibling key switches the viewed child) and the Screen
    /// re-derives focus. A sibling key also starts the scroll afresh, so keys after it in the same
    /// frame scroll the new child rather than the old one.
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
                self.handle_key(*key);
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuirealm::event::{KeyEvent, KeyModifiers};

    fn inspector() -> AgentInspector {
        AgentInspector::new(Shared::new(AgentStore::detached()), Shared::default())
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
    fn esc_closes_the_inspector_through_the_ui_store() {
        let mut inspector = inspector();
        let viewed = uuid::Uuid::new_v4();
        inspector.open(viewed);
        assert_eq!(inspector.ui.borrow().select(inspected), Some(viewed));
        assert_eq!(inspector.on(&key(Key::Esc)), None);
        assert_eq!(inspector.ui.borrow().select(inspected), None);
    }

    #[test]
    fn a_sibling_key_and_opening_start_the_scroll_afresh() {
        let mut inspector = inspector();
        inspector.on(&key(Key::PageDown));
        assert_eq!(inspector.on(&key(Key::Right)), None);
        assert_eq!(inspector.state, InspectorState::default());

        inspector.on(&key(Key::PageDown));
        inspector.open(uuid::Uuid::new_v4());
        assert_eq!(inspector.state, InspectorState::default());
    }

    /// An inspector over a fake Agent whose root lists two children, `first` launched before
    /// `second`; the commands the Agent receives come back on the receiver.
    fn with_siblings() -> (
        AgentInspector,
        Shared<UiStore>,
        tokio::sync::mpsc::UnboundedReceiver<Command>,
        [uuid::Uuid; 2],
        crate::ui::store::test_support::LiveFixture,
    ) {
        use crate::ui::store::test_support::{LiveFixture, child_with_outcome, publish_child};
        let mut fixture = LiveFixture::new();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let mut agent = AgentStore::new(fixture.view.clone(), tx);
        let first = child_with_outcome(fixture.live.session(), "first-agent", None);
        let second = child_with_outcome(fixture.live.session(), "second-agent", None);
        publish_child(&mut fixture, &mut agent, first.clone());
        publish_child(&mut fixture, &mut agent, second.clone());
        let ui = Shared::<UiStore>::default();
        let inspector = AgentInspector::new(Shared::new(agent), ui.clone());
        (inspector, ui, rx, [first.id(), second.id()], fixture)
    }

    fn viewed(ui: &Shared<UiStore>) -> Option<uuid::Uuid> {
        ui.borrow().select(inspected)
    }

    fn ctrl_c() -> KeyEvent {
        KeyEvent::new(Key::Char('c'), KeyModifiers::CONTROL)
    }

    #[test]
    fn keys_without_an_open_inspector_do_nothing() {
        let (mut inspector, ui, mut rx, _, _fixture) = with_siblings();

        for key in [
            KeyEvent::new(Key::Esc, KeyModifiers::NONE),
            KeyEvent::new(Key::Right, KeyModifiers::NONE),
            ctrl_c(),
        ] {
            inspector.handle_key(key);
        }

        assert_eq!(viewed(&ui), None);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn esc_closes_the_inspector() {
        let (mut inspector, ui, _rx, [first, _], _fixture) = with_siblings();
        inspector.open(first);
        assert_eq!(viewed(&ui), Some(first));

        inspector.handle_key(KeyEvent::new(Key::Esc, KeyModifiers::NONE));

        assert_eq!(viewed(&ui), None);
    }

    #[test]
    fn ctrl_c_stops_the_viewed_child_without_closing() {
        let (mut inspector, ui, mut rx, [first, _], _fixture) = with_siblings();
        inspector.open(first);

        inspector.handle_key(ctrl_c());

        assert_eq!(viewed(&ui), Some(first));
        let Command::SessionCommand {
            session_id,
            command,
        } = rx.try_recv().unwrap()
        else {
            panic!("expected a scoped command");
        };
        assert_eq!(session_id, first);
        assert!(matches!(*command, Command::Cancel));
    }

    #[test]
    fn scroll_keys_leave_the_inspector_open_and_send_nothing() {
        let (mut inspector, ui, mut rx, [first, _], _fixture) = with_siblings();
        inspector.open(first);

        for code in [
            Key::Up,
            Key::Down,
            Key::PageUp,
            Key::PageDown,
            Key::Home,
            Key::End,
        ] {
            assert_eq!(inspector.on(&key(code)), None);
            assert_eq!(viewed(&ui), Some(first));
        }
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn sibling_keys_cycle_by_launch_order() {
        let (mut inspector, ui, _rx, [first, second], _fixture) = with_siblings();
        inspector.open(first);

        inspector.handle_key(KeyEvent::new(Key::Right, KeyModifiers::NONE));
        assert_eq!(viewed(&ui), Some(second));
        inspector.handle_key(KeyEvent::new(Key::Right, KeyModifiers::NONE));
        assert_eq!(viewed(&ui), Some(first));
        inspector.handle_key(KeyEvent::new(Key::Left, KeyModifiers::NONE));
        assert_eq!(viewed(&ui), Some(second));
    }
}
