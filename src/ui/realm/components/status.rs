use crate::agent::protocol::AgentEvent;
use crate::ui::realm::text::sanitize_terminal_text;
use crate::ui::realm::types::UiMsg;
use ratatui::widgets::Paragraph;
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::{Event, Key, KeyEvent};
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::state::{State, StateValue};

pub struct StatusLine {
    text: String,
}

impl StatusLine {
    pub fn new(text: impl Into<String>) -> Self {
        Self { text: text.into() }
    }
}

impl Component for StatusLine {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        frame.render_widget(Paragraph::new(self.text.as_str()), area);
    }

    fn query<'a>(&'a self, _attr: Attribute) -> Option<QueryResult<'a>> {
        None
    }

    fn attr(&mut self, attr: Attribute, value: AttrValue) {
        if let (Attribute::Content, AttrValue::String(text)) = (attr, value) {
            self.text = sanitize_terminal_text(&text);
        }
    }

    fn state(&self) -> State {
        State::Single(StateValue::String(self.text.clone()))
    }

    fn perform(&mut self, cmd: Cmd) -> CmdResult {
        CmdResult::Invalid(cmd)
    }
}

impl AppComponent<UiMsg, AgentEvent> for StatusLine {
    fn on(&mut self, ev: &Event<AgentEvent>) -> Option<UiMsg> {
        match ev {
            Event::Keyboard(KeyEvent { code: Key::Esc, .. }) => Some(UiMsg::Quit),
            Event::Tick => Some(UiMsg::Tick),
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
        let mut component = StatusLine::new("composer");

        assert_eq!(component.on(&Event::Tick), Some(UiMsg::Tick));
    }

    #[test]
    fn status_component_updates_text_from_content_attribute() {
        let mut component = StatusLine::new("idle");

        component.attr(
            Attribute::Content,
            AttrValue::String("streaming".to_string()),
        );

        assert_eq!(
            component.state().unwrap_single(),
            tuirealm::state::StateValue::String("streaming".to_string())
        );
    }

    #[test]
    fn placeholder_maps_escape_to_quit() {
        let mut component = StatusLine::new("composer");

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
        let mut component = StatusLine::new("composer");
        let event = AgentEvent::Error(AgentError::Other("boom".to_string()));

        assert_eq!(
            component.on(&Event::User(event.clone())),
            Some(UiMsg::Agent(event))
        );
    }
}
