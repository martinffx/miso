//! The Agent Rows Component: the agent list under the Mode Line: `main`, one line per running
//! child, and the Viewed Agent.

use crate::ui::component::Memo;
use crate::ui::realm::agents::agent_rows;
use crate::ui::realm::types::UiMsg;
use crate::ui::store::agent::{AgentState, ChildrenSlice, child, children_slice};
use crate::ui::store::turn::SessionTurnMemo;
use crate::ui::store::ui::{inspected, phase, terminal_size, theme};
use crate::ui::store::{AgentStore, Shared, UiStore};
use crate::ui::views::agent_header::OutcomeKind;
use crate::ui::views::thinking_indicator::TurnProgress;
use crate::ui::views::{AgentRow, AgentRowsProps, AgentRowsView};
use chrono::{DateTime, Utc};
use std::collections::HashMap;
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

/// The rows `agent_rows` lists, with each child's Session, outcome and figures at `now`, which
/// is a whole second.
fn build_rows(
    state: &AgentState,
    viewed: Option<Uuid>,
    now: DateTime<Utc>,
    turns: &mut HashMap<Uuid, SessionTurnMemo>,
) -> imbl::Vector<AgentRow> {
    let rows: imbl::Vector<AgentRow> = agent_rows(state, viewed)
        .into_iter()
        .filter_map(|id| {
            let view = child(state, id)?;
            let session = view.session();
            let current = turns.entry(id).or_default().of(session).current;
            Some(AgentRow {
                id,
                session: session.clone(),
                outcome: view.outcome().map(OutcomeKind::from),
                progress: current.map(|run| TurnProgress::of(now, session, run)),
            })
        })
        .collect();
    turns.retain(|id, _| rows.iter().any(|row| row.id == *id));
    rows
}

/// What the rows depend on: the children, the Viewed Agent and the clock in Unix seconds.
type RowsKey = ((Arc<ChildrenSlice>, Option<Uuid>), u64);

/// The Agent Rows: selects its props from the stores in its draw and when measured. The row list
/// is a `Memo` keyed on the children slice, the Viewed Agent and the clock in whole seconds, so a
/// frame walks no children until one moves or a second passes. Each child's viewport cache lives in the view and is rebuilt only when the
/// props are not `Same`.
pub(crate) struct AgentRows {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    view: AgentRowsView,
    rows: Memo<RowsKey, imbl::Vector<AgentRow>>,
    /// Each listed child's turn scan, and main's, so figures cost a scan only when turns move.
    child_turns: HashMap<Uuid, SessionTurnMemo>,
    main_turn: SessionTurnMemo,
}

impl AgentRows {
    pub fn new(agent: Shared<AgentStore>, ui: Shared<UiStore>) -> Self {
        Self {
            agent,
            ui,
            view: AgentRowsView::default(),
            rows: Memo::new(),
            child_turns: HashMap::new(),
            main_turn: SessionTurnMemo::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn view_for_test(&self) -> &AgentRowsView {
        &self.view
    }

    /// The props at `width`: the rows from the memo, the tick and theme from the UI Store.
    fn props(&mut self, width: u16) -> AgentRowsProps {
        let (viewed, tick, theme, now) = {
            let ui = self.ui.borrow();
            (
                ui.select(inspected),
                ui.select(phase),
                ui.select(theme),
                ui.select(|state| state.now),
            )
        };
        // Figures read whole seconds, so rows rebuild once a second and not on each frame.
        let now_secs = u64::try_from(now.timestamp()).unwrap_or(0);
        let now = DateTime::from_timestamp(now.timestamp(), 0).unwrap_or(now);
        let agent = self.agent.borrow();
        let state = agent.state();
        let child_turns = &mut self.child_turns;
        let rows = self
            .rows
            .get(((children_slice(state), viewed), now_secs), |_| {
                build_rows(state, viewed, now, child_turns)
            })
            .clone();
        // Main's figures: its turn scan is memoized by its turns, so an idle frame rescans nothing.
        let main = agent.root().and_then(|root| {
            let run = self.main_turn.of(root).current?;
            Some(TurnProgress::of(now, root, run))
        });
        AgentRowsProps::new(rows, viewed, main, tick, width, &theme)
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
    use crate::agent::types::{AssistantTurn, Item, ResponseItem, Turn, TurnStatus};
    use crate::identity::Same;
    use crate::ui::store::test_support::{LiveFixture, child_with_outcome, publish_child};
    use crate::ui::store::ui::UiAction;
    use crate::ui::theme::UiTheme;

    #[test]
    fn with_no_children_it_wants_no_rows() {
        let mut rows = AgentRows::new(
            Shared::new(crate::ui::store::test_support::detached()),
            Shared::<UiStore>::default(),
        );
        assert_eq!(rows.height_within(80, 10), 0);
    }

    #[test]
    fn the_drawn_rows_follow_a_published_child_and_the_viewed_agent() {
        let mut fixture = LiveFixture::new();
        let _rx = fixture.receiver();
        let mut store = fixture.store();
        store.pin_root();
        let child = child_with_outcome(fixture.live.session(), "explorer", None);
        let id = child.id();
        assert!(publish_child(&mut fixture, &mut store, child.clone()));
        let ui = Shared::<UiStore>::default();
        let mut rows = AgentRows::new(Shared::new(store), ui.clone());
        let drawn = |rows: &mut AgentRows| {
            // `main` leads the child's row.
            assert_eq!(rows.height_within(80, 10), 2);
            rows.view_for_test().lines(10).remove(1)
        };

        let first = drawn(&mut rows);
        assert!(!first.to_string().contains("latest words"));
        assert_ne!(first.style, UiTheme::default().accent_reversed);

        let mut saying = child;
        saying
            .turns_mut_for_test()
            .push(Turn::Assistant(AssistantTurn::for_test(
                TurnStatus::Streaming,
                chrono::Utc::now(),
                vec![Item::Response(ResponseItem::for_test("latest words"))],
            )));
        let mut store = rows.agent.borrow_mut();
        assert!(publish_child(&mut fixture, &mut store, saying));
        drop(store);
        assert!(drawn(&mut rows).to_string().contains("latest words"));

        ui.borrow_mut().dispatch(UiAction::Inspect(Some(id)));
        assert_eq!(drawn(&mut rows).style, UiTheme::default().accent_reversed);
    }

    /// Rows over a store whose root lists a child that has streamed 120 tokens since the epoch,
    /// with the UI clock `secs` seconds on.
    fn over_a_working_child(secs: i64) -> (AgentRows, Shared<UiStore>) {
        let mut fixture = LiveFixture::new();
        let mut store = fixture.store();
        store.pin_root();
        let mut child = child_with_outcome(fixture.live.session(), "general", None);
        let turn =
            AssistantTurn::for_test(TurnStatus::Streaming, chrono::DateTime::UNIX_EPOCH, vec![]);
        let turn_id = Turn::Assistant(turn.clone()).id();
        child.turns_mut_for_test().push(Turn::Assistant(turn));
        child.live_mut().start_turn_output(turn_id);
        child.live_mut().record_output(120);
        assert!(publish_child(&mut fixture, &mut store, child));
        let ui = Shared::<UiStore>::default();
        let at = |ms| UiAction::Phase {
            phase: 0,
            now: chrono::DateTime::UNIX_EPOCH + chrono::Duration::milliseconds(ms),
        };
        ui.borrow_mut().dispatch(at(secs * 1000));
        (AgentRows::new(Shared::new(store), ui.clone()), ui)
    }

    #[test]
    fn a_row_shows_the_childs_elapsed_time_and_output_tokens_right_aligned() {
        let (mut rows, _) = over_a_working_child(65);
        assert_eq!(rows.height_within(40, 10), 2);
        let lines = rows.view_for_test().lines(10);
        let child = lines[1].to_string();
        assert!(child.ends_with("1m 05s \u{2193} 120"), "{child:?}");
        assert_eq!(child.chars().count(), 40, "{child:?}");
        // main has no run of its own.
        assert!(lines[0].to_string().trim_end().ends_with("main"));
    }

    #[test]
    fn equal_props_and_ticks_within_a_second_rebuild_nothing_but_a_new_second_does() {
        let (mut rows, ui) = over_a_working_child(65);
        let first = rows.props(40);
        let at = |ms| UiAction::Phase {
            phase: 0,
            now: chrono::DateTime::UNIX_EPOCH + chrono::Duration::milliseconds(ms),
        };
        ui.borrow_mut().dispatch(at(65_000));
        assert!(rows.props(40).same(&first), "equal props");
        ui.borrow_mut().dispatch(at(65_900));
        let within = rows.props(40);
        assert!(within.same(&first), "a tick inside the second");
        assert!(
            within.rows[0].session.same(&first.rows[0].session),
            "the child is not rebuilt"
        );
        ui.borrow_mut().dispatch(at(66_000));
        let next = rows.props(40);
        assert!(!next.same(&first), "a new second changes the elapsed time");
        assert_eq!(next.rows[0].progress.map(|p| p.elapsed_secs), Some(66));
    }
}
