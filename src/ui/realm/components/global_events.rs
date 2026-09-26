use crate::agent::protocol::AgentEvent;
use crate::ui::realm::types::UiMsg;
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::Event;
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::state::State;

#[derive(Default)]
pub struct GlobalEvents;

impl GlobalEvents {
    pub fn new() -> Self {
        Self
    }
}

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

impl AppComponent<UiMsg, AgentEvent> for GlobalEvents {
    fn on(&mut self, ev: &Event<AgentEvent>) -> Option<UiMsg> {
        match ev {
            Event::Keyboard(key) => Some(UiMsg::InspectKey(*key)),
            Event::Tick => Some(UiMsg::Tick),
            Event::WindowResize(_, _) => Some(UiMsg::Redraw),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuirealm::component::AppComponent;

    #[test]
    fn maps_tick_to_model_tick() {
        let mut component = GlobalEvents::new();

        assert_eq!(component.on(&Event::Tick), Some(UiMsg::Tick));
    }

    #[test]
    fn maps_window_resize_to_redraw() {
        let mut component = GlobalEvents::new();

        assert_eq!(
            component.on(&Event::WindowResize(80, 24)),
            Some(UiMsg::Redraw)
        );
    }
}
