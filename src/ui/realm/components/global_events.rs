use crate::ui::realm::types::{AppEvent, UiMsg};
use crate::ui::store::ui::UiAction;
use crate::ui::store::{Shared, UiStore};
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::Event;
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::state::State;

/// Dispatches the events no Component owns: a resize goes to the UI Store, and the rest become the
/// messages for effects the Model still owns. It holds no state of its own.
pub struct GlobalEvents {
    ui: Shared<UiStore>,
}

impl GlobalEvents {
    pub fn new(ui: Shared<UiStore>) -> Self {
        Self { ui }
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

impl AppComponent<UiMsg, AppEvent> for GlobalEvents {
    fn on(&mut self, ev: &Event<AppEvent>) -> Option<UiMsg> {
        match ev {
            Event::WindowResize(width, height) => {
                self.ui
                    .borrow_mut()
                    .dispatch(UiAction::Resized(*width, *height));
                None
            }
            Event::Keyboard(key) => Some(UiMsg::InspectKey(*key)),
            Event::Tick => Some(UiMsg::Tick),
            Event::User(AppEvent::SessionChanged) => Some(UiMsg::SessionChanged),
            Event::User(AppEvent::AgentClosed) => Some(UiMsg::AgentClosed),
            Event::User(AppEvent::Background) => Some(UiMsg::BackgroundReady),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::store::ui::terminal_size;
    use tuirealm::component::AppComponent;

    fn component() -> (GlobalEvents, Shared<UiStore>) {
        let ui = Shared::<UiStore>::default();
        (GlobalEvents::new(ui.clone()), ui)
    }

    #[test]
    fn maps_tick_to_model_tick() {
        let (mut component, _ui) = component();

        assert_eq!(component.on(&Event::Tick), Some(UiMsg::Tick));
    }

    #[test]
    fn a_window_resize_goes_to_the_ui_store_and_sends_no_message() {
        let (mut component, ui) = component();

        assert_eq!(component.on(&Event::WindowResize(100, 30)), None);

        assert_eq!(ui.borrow().select(terminal_size), (100, 30));
    }

    #[test]
    fn maps_user_events_to_their_messages() {
        let (mut component, _ui) = component();

        assert_eq!(
            component.on(&Event::User(AppEvent::SessionChanged)),
            Some(UiMsg::SessionChanged)
        );
        assert_eq!(
            component.on(&Event::User(AppEvent::AgentClosed)),
            Some(UiMsg::AgentClosed)
        );
        assert_eq!(
            component.on(&Event::User(AppEvent::Background)),
            Some(UiMsg::BackgroundReady)
        );
    }
}
