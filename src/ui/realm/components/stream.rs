use crate::agent::protocol::AgentEvent;
use crate::ui::realm::text::SafeText;
use crate::ui::realm::types::UiMsg;
use ratatui::text::Text;
use ratatui::widgets::Paragraph;
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::Event;
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::state::{State, StateValue};

#[derive(Default)]
pub struct StreamView {
    text: Text<'static>,
}

impl StreamView {
    pub fn new() -> Self {
        Self::default()
    }
}

impl Component for StreamView {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        frame.render_widget(Paragraph::new(self.text.clone()), area);
    }

    fn query<'a>(&'a self, _attr: Attribute) -> Option<QueryResult<'a>> {
        None
    }

    fn attr(&mut self, attr: Attribute, value: AttrValue) {
        if attr != Attribute::Content {
            return;
        }

        match value {
            AttrValue::String(text) => {
                self.text = Text::from(SafeText::from_raw(&text).into_string());
            }
            AttrValue::Text(text) => {
                self.text = text;
            }
            _ => {}
        }
    }

    fn state(&self) -> State {
        State::Single(StateValue::String(self.text.to_string()))
    }

    fn perform(&mut self, cmd: Cmd) -> CmdResult {
        CmdResult::Invalid(cmd)
    }
}

impl AppComponent<UiMsg, AgentEvent> for StreamView {
    fn on(&mut self, _ev: &Event<AgentEvent>) -> Option<UiMsg> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::{Color, Style};
    use ratatui::text::{Line, Span};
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

    #[test]
    fn stream_view_updates_content_from_text_lines() {
        let mut stream = StreamView::new();

        stream.attr(
            Attribute::Content,
            AttrValue::Text(Text::from(vec!["one".into(), "two".into()])),
        );

        assert_eq!(
            stream.state().unwrap_single(),
            StateValue::String("one\ntwo".to_string())
        );
    }

    #[test]
    fn stream_view_preserves_styled_text_content() {
        let mut stream = StreamView::new();
        let style = Style::default().fg(Color::Magenta).bold();

        stream.attr(
            Attribute::Content,
            AttrValue::Text(Text::from(vec![Line::from(vec![Span::styled(
                "styled".to_string(),
                style,
            )])])),
        );

        assert_eq!(stream.text.lines[0].spans[0].style, style);
        assert_eq!(
            stream.state().unwrap_single(),
            StateValue::String("styled".to_string())
        );
    }
}
