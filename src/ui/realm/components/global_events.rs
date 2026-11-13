use crate::ui::realm::types::UiMsg;
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::Event;
use tuirealm::event::NoUserEvent;
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::state::State;

/// Turns the events no Component owns into the messages for effects the Model still owns. It
/// holds no state of its own.
pub struct GlobalEvents;

impl Component for GlobalEvents {
    fn view(&mut self, _frame: &mut Frame, _area: Rect) {}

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

impl AppComponent<UiMsg, NoUserEvent> for GlobalEvents {
    fn on(&mut self, ev: &Event<NoUserEvent>) -> Option<UiMsg> {
        match ev {
            Event::Keyboard(key) => Some(UiMsg::InspectKey(*key)),
            Event::Tick => Some(UiMsg::Tick),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_tick_to_model_tick() {
        assert_eq!(GlobalEvents.on(&Event::Tick), Some(UiMsg::Tick));
    }

    #[test]
    fn a_window_resize_sends_no_message() {
        assert_eq!(GlobalEvents.on(&Event::WindowResize(100, 30)), None);
    }
}
