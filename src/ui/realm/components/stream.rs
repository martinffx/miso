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

#[derive(Default)]
pub struct StreamView {
    text: String,
}

impl StreamView {
    pub fn new() -> Self {
        Self::default()
    }
}

impl Component for StreamView {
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

impl AppComponent<UiMsg, AgentEvent> for StreamView {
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
    use tuirealm::state::StateValue;

    #[test]
    fn stream_view_updates_content_from_attribute() {
        let mut stream = StreamView::new();

        stream.attr(Attribute::Content, AttrValue::String("partial".to_string()));

        assert_eq!(
            stream.state().unwrap_single(),
            StateValue::String("partial".to_string())
        );
    }

    #[test]
    fn stream_view_sanitizes_content_attribute() {
        let mut stream = StreamView::new();

        stream.attr(
            Attribute::Content,
            AttrValue::String("safe\u{1b}]52;c;AAAA\u{7}".to_string()),
        );

        assert_eq!(
            stream.state().unwrap_single(),
            StateValue::String("safe".to_string())
        );
    }
}
