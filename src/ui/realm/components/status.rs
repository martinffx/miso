use crate::agent::protocol::AgentEvent;
use crate::ui::realm::text::SafeText;
use crate::ui::realm::types::UiMsg;
use ratatui::widgets::Paragraph;
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::Event;
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::state::{State, StateValue};

pub struct StatusLine {
    text: SafeText,
}

impl StatusLine {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: SafeText::from_raw(&text.into()),
        }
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
            self.text = SafeText::from_raw(&text);
        }
    }

    fn state(&self) -> State {
        State::Single(StateValue::String(self.text.as_str().to_string()))
    }

    fn perform(&mut self, cmd: Cmd) -> CmdResult {
        CmdResult::Invalid(cmd)
    }
}

impl AppComponent<UiMsg, AgentEvent> for StatusLine {
    fn on(&mut self, _ev: &Event<AgentEvent>) -> Option<UiMsg> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn status_component_sanitizes_content_attribute() {
        let mut component = StatusLine::new("idle");

        component.attr(
            Attribute::Content,
            AttrValue::String("bad\u{1b}[31mred".to_string()),
        );

        assert_eq!(
            component.state().unwrap_single(),
            tuirealm::state::StateValue::String("badred".to_string())
        );
    }
}
