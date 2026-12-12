//! The Agent Rows Component: one line per running child, and the Viewed Agent, under the Status Bar.

use crate::ui::component::Memo;
use crate::ui::realm::agents::agent_rows;
use crate::ui::realm::types::UiMsg;
use crate::ui::store::agent::{AgentState, ChildrenSlice, child, children_slice};
use crate::ui::store::ui::{inspected, phase, terminal_size, theme};
use crate::ui::store::{AgentStore, Shared, UiStore};
#[cfg(test)]
use crate::ui::theme::UiTheme;
use crate::ui::views::agent_header::OutcomeKind;
use crate::ui::views::{AgentRow, AgentRowsProps, AgentRowsView};
use std::sync::Arc;
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::Event;
use tuirealm::event::NoUserEvent;
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::state::State;
use uuid::Uuid;

/// The rows `agent_rows` lists, with each child's Session and outcome.
fn build_rows(state: &AgentState, viewed: Option<Uuid>) -> imbl::Vector<AgentRow> {
    agent_rows(state, viewed)
        .into_iter()
        .filter_map(|id| {
            let view = child(state, id)?;
            Some(AgentRow {
                id,
                session: view.session().clone(),
                outcome: view.outcome().map(OutcomeKind::from),
            })
        })
        .collect()
}

/// Selector: the rows' props from the children [`agent_rows`] lists, the Viewed Agent, the
/// animation `tick` and the terminal width. Walks the children; the component memoizes instead,
/// so this is the unmemoized reference the tests read.
#[cfg(test)]
pub(crate) fn agent_rows_props(
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    tick: usize,
    width: u16,
    theme: &UiTheme,
) -> AgentRowsProps {
    let viewed = ui.borrow().select(inspected);
    let rows = build_rows(agent.borrow().state(), viewed);
    AgentRowsProps::new(rows, viewed, tick, width, theme)
}

/// The Agent Rows: selects its props from the stores in its draw and when measured. The row list
/// is a `Memo` keyed on the children slice and the Viewed Agent, so a frame walks no children
/// until one moves. Each child's viewport cache lives in the view and is rebuilt only when the
/// props are not `Same`.
pub(crate) struct AgentRows {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    view: AgentRowsView,
    rows: Memo<(Arc<ChildrenSlice>, Option<Uuid>), imbl::Vector<AgentRow>>,
    #[cfg(test)]
    builds: usize,
}

impl AgentRows {
    pub fn new(agent: Shared<AgentStore>, ui: Shared<UiStore>) -> Self {
        Self {
            agent,
            ui,
            view: AgentRowsView::default(),
            rows: Memo::new(),
            #[cfg(test)]
            builds: 0,
        }
    }

    #[cfg(test)]
    pub(crate) fn view_for_test(&self) -> &AgentRowsView {
        &self.view
    }

    /// The props at `width`: the rows from the memo, the tick and theme from the UI Store.
    fn props(&mut self, width: u16) -> AgentRowsProps {
        let (viewed, tick, theme) = {
            let ui = self.ui.borrow();
            (ui.select(inspected), ui.select(phase), ui.select(theme))
        };
        let agent = self.agent.borrow();
        let state = agent.state();
        #[cfg(test)]
        let builds = &mut self.builds;
        let rows = self
            .rows
            .get((children_slice(state), viewed), |_| {
                #[cfg(test)]
                {
                    *builds += 1;
                }
                build_rows(state, viewed)
            })
            .clone();
        AgentRowsProps::new(rows, viewed, tick, width, &theme)
    }

    /// Rows taken at `width` within `cap`, the most the layout allows, 0 when there is nothing
    /// to show. The one component that fills what it is given, so it is not
    /// [`Measure`](crate::ui::realm::layout::Measure).
    pub(crate) fn height_within(&mut self, width: u16, cap: u16) -> u16 {
        let props = self.props(width);
        self.view.desired_height(&props, cap)
    }
}

impl Component for AgentRows {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        let (width, _) = self.ui.borrow().select(terminal_size);
        let props = self.props(width);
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
    use crate::ui::store::test_support::{LiveFixture, child_with_outcome, publish_child};
    use crate::ui::store::ui::UiAction;

    #[test]
    fn with_no_children_it_wants_no_rows() {
        let mut rows = AgentRows::new(
            Shared::new(crate::ui::store::test_support::detached()),
            Shared::<UiStore>::default(),
        );
        assert_eq!(rows.height_within(80, 10), 0);
    }

    #[test]
    fn rows_are_rebuilt_only_when_the_children_or_the_viewed_agent_move() {
        let mut fixture = LiveFixture::new();
        let _rx = fixture.receiver();
        let mut store = fixture.store();
        store.pin_root();
        let child = child_with_outcome(fixture.live.session(), "explorer", None);
        let id = child.id();
        assert!(publish_child(&mut fixture, &mut store, child));
        let ui = Shared::<UiStore>::default();
        let mut rows = AgentRows::new(Shared::new(store), ui.clone());

        assert_eq!(rows.height_within(80, 10), 1);
        rows.height_within(80, 10);
        rows.height_within(100, 10);
        assert_eq!(rows.builds, 1, "an unchanged slice reuses the rows");

        ui.borrow_mut().dispatch(UiAction::Inspect(Some(id)));
        rows.height_within(80, 10);
        assert_eq!(rows.builds, 2, "a new Viewed Agent rebuilds them");
    }
}
