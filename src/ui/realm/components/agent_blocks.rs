//! The Agent Blocks Component: a header and the last few lines of each child still running or
//! awaiting delivery, below the stream.

use crate::ui::realm::types::UiMsg;
use crate::ui::store::agent::delivered;
use crate::ui::store::ui::{hidden_children, phase, terminal_size, theme};
use crate::ui::store::{AgentStore, Shared, UiStore};
use crate::ui::theme::UiTheme;
use crate::ui::views::{AgentBlocksProps, AgentBlocksView};
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::Event;
use tuirealm::event::NoUserEvent;
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::state::State;

/// Selector: the blocks' props from the root's children, the Agent Store's delivered set, the UI
/// Store's hidden set, the animation `tick` and the terminal width.
pub(crate) fn agent_blocks_props(
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    tick: usize,
    width: u16,
    theme: &UiTheme,
) -> AgentBlocksProps {
    let agent = agent.borrow();
    let children = agent
        .select(|session| session.live().children().clone())
        .unwrap_or_default();
    AgentBlocksProps::new(
        children,
        ui.borrow().select(hidden_children),
        delivered(agent.state()),
        tick,
        width,
        theme,
    )
}

/// The Agent Blocks: selects its props from the stores in its draw. The view is shared with the
/// Model, whose layout asks it for its height; each child's viewport cache lives in the view and
/// is rebuilt only when the props are not `Same`.
pub(crate) struct AgentBlocks {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    view: Shared<AgentBlocksView>,
}

impl AgentBlocks {
    pub fn new(
        agent: Shared<AgentStore>,
        ui: Shared<UiStore>,
        view: Shared<AgentBlocksView>,
    ) -> Self {
        Self { agent, ui, view }
    }
}

impl Component for AgentBlocks {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        let (tick, (width, _), theme) = {
            let ui = self.ui.borrow();
            (ui.select(phase), ui.select(terminal_size), ui.select(theme))
        };
        let props = agent_blocks_props(&self.agent, &self.ui, tick, width, &theme);
        self.view.borrow_mut().draw(&props, area, frame);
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

impl AppComponent<UiMsg, NoUserEvent> for AgentBlocks {
    fn on(&mut self, _ev: &Event<NoUserEvent>) -> Option<UiMsg> {
        None
    }
}
