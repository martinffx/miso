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

/// The Agent Blocks: selects its props from the stores in its draw and when measured. Each
/// child's viewport cache lives in the view and is rebuilt only when the props are not `Same`.
pub(crate) struct AgentBlocks {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    view: AgentBlocksView,
}

impl AgentBlocks {
    pub fn new(agent: Shared<AgentStore>, ui: Shared<UiStore>) -> Self {
        Self {
            agent,
            ui,
            view: AgentBlocksView::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn view_for_test(&self) -> &AgentBlocksView {
        &self.view
    }
}

impl AgentBlocks {
    /// Rows the blocks take at `width` within `budget`, the rows the layout can spare, 0 when
    /// there is nothing to show. The one component that fills what it is given, so it is not
    /// [`Measure`](crate::ui::realm::layout::Measure).
    pub(crate) fn budgeted_height(&mut self, width: u16, budget: u16) -> u16 {
        let (tick, theme) = {
            let ui = self.ui.borrow();
            (ui.select(phase), ui.select(theme))
        };
        let props = agent_blocks_props(&self.agent, &self.ui, tick, width, &theme);
        self.view.desired_height(&props, budget)
    }
}

impl Component for AgentBlocks {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        let (tick, (width, _), theme) = {
            let ui = self.ui.borrow();
            (ui.select(phase), ui.select(terminal_size), ui.select(theme))
        };
        let props = agent_blocks_props(&self.agent, &self.ui, tick, width, &theme);
        self.view.draw(&props, area, frame);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn with_no_children_it_wants_no_rows() {
        let mut blocks = AgentBlocks::new(
            Shared::new(crate::ui::store::test_support::detached()),
            Shared::<UiStore>::default(),
        );
        assert_eq!(blocks.budgeted_height(80, 10), 0);
    }
}
