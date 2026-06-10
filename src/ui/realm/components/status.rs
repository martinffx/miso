use crate::agent::protocol::AgentEvent;
use crate::ui::realm::types::UiMsg;
use ratatui::widgets::Paragraph;
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::{Event, Key, KeyEvent};
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::state::State;

pub struct StatusPlaceholder {
    text: &'static str,
}

impl StatusPlaceholder {
    pub fn new(text: &'static str) -> Self {
        Self { text }
    }
}

impl Component for StatusPlaceholder {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        frame.render_widget(Paragraph::new(self.text), area);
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

impl AppComponent<UiMsg, AgentEvent> for StatusPlaceholder {
    fn on(&mut self, ev: &Event<AgentEvent>) -> Option<UiMsg> {
        match ev {
            Event::Keyboard(KeyEvent { code: Key::Esc, .. }) => Some(UiMsg::Quit),
            Event::Tick => Some(UiMsg::Redraw),
            Event::User(event) => Some(UiMsg::Agent(event.clone())),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::protocol::{AgentError, AgentEvent};
    use tuirealm::component::AppComponent;

    #[test]
    fn placeholder_maps_tick_to_redraw() {
        let mut component = StatusPlaceholder::new("composer");

        assert_eq!(component.on(&Event::Tick), Some(UiMsg::Redraw));
    }

    #[test]
    fn placeholder_maps_escape_to_quit() {
        let mut component = StatusPlaceholder::new("composer");

        assert_eq!(
            component.on(&Event::Keyboard(KeyEvent {
                code: Key::Esc,
                modifiers: tuirealm::event::KeyModifiers::NONE,
            })),
            Some(UiMsg::Quit)
        );
    }

    #[test]
    fn placeholder_maps_user_event_to_agent_message() {
        let mut component = StatusPlaceholder::new("composer");
        let event = AgentEvent::Error(AgentError::Other("boom".to_string()));

        assert_eq!(
            component.on(&Event::User(event.clone())),
            Some(UiMsg::Agent(event))
        );
    }
}
