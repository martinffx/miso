use crate::ui::realm::agents::{InspectorMsg, InspectorState};
use crate::ui::realm::types::UiMsg;
use crate::ui::store::Shared;
use crate::ui::views::InspectorView;
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::NoUserEvent;
use tuirealm::event::{Event, Key};
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::state::State;

/// The viewed child changed or the inspector opened: scroll back to the top.
pub const INSPECTOR_CMD_RESET_SCROLL: &str = "miso.inspector.reset_scroll";

/// The Agent Inspector Component: one child's transcript, scrolled by its own keys. It owns the
/// scroll and clamps it in its draw. The view's props (the child, its outcome, the width) are the
/// Model's to hand over, since which child is viewed is Model state that Esc, Ctrl-C and the
/// sibling keys act on.
pub(crate) struct AgentInspector {
    view: Shared<InspectorView>,
    state: InspectorState,
}

impl AgentInspector {
    /// `view` is shared with the Model, which gives it the props.
    pub fn new(view: Shared<InspectorView>) -> Self {
        Self {
            view,
            state: InspectorState::default(),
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
        let mut view = self.view.borrow_mut();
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
        match cmd {
            Cmd::Custom(INSPECTOR_CMD_RESET_SCROLL) => {
                self.state = InspectorState::default();
                CmdResult::NoChange
            }
            cmd => CmdResult::Invalid(cmd),
        }
    }
}

impl AppComponent<UiMsg, NoUserEvent> for AgentInspector {
    /// Scroll keys change the scroll here. Every other key is the Model's (Esc, Ctrl-C, the
    /// sibling keys, the prompt focus key), because it moves focus, cancels a child or switches
    /// the viewed child. A sibling key also starts the scroll afresh here, so keys after it in
    /// the same batch scroll the new child rather than the old one.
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
