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

#[derive(Default)]
pub struct StreamPlaceholder;

impl Component for StreamPlaceholder {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        frame.render_widget(Paragraph::new("stream"), area);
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

impl AppComponent<UiMsg, AgentEvent> for StreamPlaceholder {
    fn on(&mut self, ev: &Event<AgentEvent>) -> Option<UiMsg> {
        match ev {
            Event::Keyboard(KeyEvent { code: Key::Esc, .. }) => Some(UiMsg::Quit),
            Event::Tick => Some(UiMsg::Redraw),
            Event::User(event) => Some(UiMsg::Agent(event.clone())),
            _ => None,
        }
    }
}
