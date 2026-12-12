//! The Agent Rows Component: one line per running child, and the Viewed Agent, under the stream.

use crate::ui::realm::agents::agent_rows;
use crate::ui::realm::types::UiMsg;
use crate::ui::store::agent::child;
use crate::ui::store::ui::{inspected, phase, terminal_size, theme};
use crate::ui::store::{AgentStore, Shared, UiStore};
use crate::ui::theme::UiTheme;
use crate::ui::views::agent_header::OutcomeKind;
use crate::ui::views::{AgentRow, AgentRowsProps, AgentRowsView};
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::Event;
use tuirealm::event::NoUserEvent;
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::state::State;

/// Selector: the rows' props from the children [`agent_rows`] lists, the Viewed Agent, the
/// animation `tick` and the terminal width.
pub(crate) fn agent_rows_props(
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    tick: usize,
    width: u16,
    theme: &UiTheme,
) -> AgentRowsProps {
    let viewed = ui.borrow().select(inspected);
    let agent = agent.borrow();
    let state = agent.state();
    let rows = agent_rows(state, viewed)
        .into_iter()
        .filter_map(|id| {
            let view = child(state, id)?;
            Some(AgentRow {
                id,
                session: view.session().clone(),
                outcome: view.outcome().map(OutcomeKind::from),
            })
        })
        .collect();
    AgentRowsProps::new(rows, viewed, tick, width, theme)
}

/// The Agent Rows: selects its props from the stores in its draw and when measured. Each
/// child's viewport cache lives in the view and is rebuilt only when the props are not `Same`.
pub(crate) struct AgentRows {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    view: AgentRowsView,
}

impl AgentRows {
    pub fn new(agent: Shared<AgentStore>, ui: Shared<UiStore>) -> Self {
        Self {
            agent,
            ui,
            view: AgentRowsView::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn view_for_test(&self) -> &AgentRowsView {
        &self.view
    }
}

impl AgentRows {
    /// Rows taken at `width` within `budget`, the rows the layout can spare, 0 when
    /// there is nothing to show. The one component that fills what it is given, so it is not
    /// [`Measure`](crate::ui::realm::layout::Measure).
    pub(crate) fn budgeted_height(&mut self, width: u16, budget: u16) -> u16 {
        let (tick, theme) = {
            let ui = self.ui.borrow();
            (ui.select(phase), ui.select(theme))
        };
        let props = agent_rows_props(&self.agent, &self.ui, tick, width, &theme);
        self.view.desired_height(&props, budget)
    }
}

impl Component for AgentRows {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        let (tick, (width, _), theme) = {
            let ui = self.ui.borrow();
            (ui.select(phase), ui.select(terminal_size), ui.select(theme))
        };
        let props = agent_rows_props(&self.agent, &self.ui, tick, width, &theme);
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

impl AppComponent<UiMsg, NoUserEvent> for AgentRows {
    fn on(&mut self, _ev: &Event<NoUserEvent>) -> Option<UiMsg> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn with_no_children_it_wants_no_rows() {
        let mut rows = AgentRows::new(
            Shared::new(crate::ui::store::test_support::detached()),
            Shared::<UiStore>::default(),
        );
        assert_eq!(rows.budgeted_height(80, 10), 0);
    }
}
