use crate::agent::protocol::AgentEvent;
use crate::ui::realm::text::SafeText;
use crate::ui::realm::types::UiMsg;
use ratatui::style::Style;
use ratatui::text::Text;
use ratatui::widgets::Paragraph;
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::Event;
use tuirealm::props::{AttrValue, AttrValueRef, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::state::{State, StateValue};

/// A one-row line of text.
///
/// `AttrValue::String` content is sanitized here. `AttrValue::Text` content is
/// rendered as given, so its builder must already have sanitized it (the footer
/// line builders in `footer.rs` do).
pub struct StatusLine {
    text: Text<'static>,
    style: Style,
}

impl StatusLine {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: plain(&text.into()),
            style: Style::default(),
        }
    }
}

fn plain(text: &str) -> Text<'static> {
    Text::from(SafeText::from_raw(text).into_string())
}

impl Component for StatusLine {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        frame.render_widget(Paragraph::new(self.text.clone()).style(self.style), area);
    }

    fn query<'a>(&'a self, attr: Attribute) -> Option<QueryResult<'a>> {
        match attr {
            Attribute::Style => Some(QueryResult::from(AttrValueRef::Style(self.style))),
            _ => None,
        }
    }

    fn attr(&mut self, attr: Attribute, value: AttrValue) {
        match (attr, value) {
            (Attribute::Content, AttrValue::String(text)) => {
                self.text = plain(&text);
            }
            (Attribute::Content, AttrValue::Text(text)) => {
                self.text = text;
            }
            (Attribute::Style, AttrValue::Style(style)) => {
                self.style = style;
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

    fn render(component: &mut StatusLine) -> ratatui::buffer::Buffer {
        let backend = ratatui::backend::TestBackend::new(20, 1);
        let mut terminal = ratatui::Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| component.view(frame, frame.area()))
            .unwrap();
        terminal.backend().buffer().clone()
    }

    #[test]
    fn status_component_renders_a_styled_line_payload() {
        let mut component = StatusLine::new("");
        let red = Style::default().fg(ratatui::style::Color::Red);
        let line = ratatui::text::Line::from(vec![
            ratatui::text::Span::raw("ab"),
            ratatui::text::Span::styled("cd", red),
        ]);

        component.attr(
            Attribute::Content,
            AttrValue::Text(ratatui::text::Text::from(line)),
        );

        let buffer = render(&mut component);
        assert_eq!(buffer[(0, 0)].symbol(), "a");
        assert_eq!(buffer[(2, 0)].symbol(), "c");
        assert_eq!(buffer[(2, 0)].fg, ratatui::style::Color::Red);
        assert_ne!(buffer[(0, 0)].fg, ratatui::style::Color::Red);
    }

    #[test]
    fn status_component_line_payload_replaces_earlier_content() {
        let mut component = StatusLine::new("old text");

        component.attr(
            Attribute::Content,
            AttrValue::Text(ratatui::text::Text::from("new")),
        );
        assert_eq!(
            component.state().unwrap_single(),
            tuirealm::state::StateValue::String("new".to_string())
        );

        component.attr(Attribute::Content, AttrValue::String("plain".to_string()));
        assert_eq!(
            component.state().unwrap_single(),
            tuirealm::state::StateValue::String("plain".to_string())
        );
    }
}
