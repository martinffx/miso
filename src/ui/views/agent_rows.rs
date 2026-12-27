//! The Agent Rows Component draws the Agent List under the Mode Line: `main`, one line per
//! running child, and the Viewed Agent, with a cursor on the Viewed Agent while the list has the keys.

use crate::ui::components::Memo;
use crate::ui::components::agent_header::OutcomeKind;
use crate::ui::components::thinking_indicator::TurnProgress;
use crate::ui::components::{AgentRow, AgentRowsProps, AgentRowsView};
use crate::ui::realm::agents::agent_rows;
use crate::ui::realm::types::UiMsg;
use crate::ui::store::agent::{AgentState, ChildrenSlice, child, children_slice};
use crate::ui::store::screen::{Keys, current};
use crate::ui::store::turn::{CurrentRun, SessionTurnMemo};
use crate::ui::store::ui::{inspected, terminal_size};
use crate::ui::store::{AgentStore, Shared, UiStore};
use crate::ui::views::theme;
use chrono::{DateTime, Utc};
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
) -> imbl::Vector<AgentRow> {
    agent_rows(state, viewed)
        .into_iter()
        .filter_map(|id| {
            let view = child(state, id)?;
            let session = view.session();
            Some(AgentRow {
                id,
                session: session.clone(),
                outcome: view.outcome().map(OutcomeKind::from),
                progress: CurrentRun::of(session.turns())
                    .map(|run| TurnProgress::of(now, session, run)),
            })
        })
        .collect()
}

/// What the rows depend on: the children, the Viewed Agent and the clock in Unix seconds.
type RowsKey = ((Arc<ChildrenSlice>, Option<Uuid>), u64);

/// The Agent Rows: selects its props from the stores in its draw and when measured. The row list
/// is a `Memo` keyed on the children slice, the Viewed Agent and the clock in whole seconds, so a
/// frame walks no children until one moves or a second passes. Each child's viewport cache lives
/// in the view and is rebuilt only when the props are not `Same`.
pub(crate) struct AgentRows {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    view: AgentRowsView,
    rows: Memo<RowsKey, imbl::Vector<AgentRow>>,
    /// Main's turn scan, shared with the Activity Row, so figures cost a scan only when turns move.
    main_turn: Shared<SessionTurnMemo>,
}

impl AgentRows {
    pub fn new(
        agent: Shared<AgentStore>,
        ui: Shared<UiStore>,
        main_turn: Shared<SessionTurnMemo>,
    ) -> Self {
        Self {
            agent,
            ui,
            view: AgentRowsView::default(),
            rows: Memo::new(),
            main_turn,
        }
    }

    #[cfg(test)]
    pub(crate) fn view_for_test(&self) -> &AgentRowsView {
        &self.view
    }

    /// The props at `width`: the rows from the memo, the theme from the UI Store.
    fn props(&mut self, width: u16) -> AgentRowsProps {
        let (viewed, theme, now) = {
            let ui = self.ui.borrow();
            (
                ui.select(inspected),
                ui.select(theme),
                ui.select(|state| state.now),
            )
        };
        // Figures read whole seconds, so rows rebuild once a second and not on each frame.
        let now_secs = u64::try_from(now.timestamp()).unwrap_or(0);
        let now = DateTime::from_timestamp(now.timestamp(), 0).unwrap_or(now);
        let agent = self.agent.borrow();
        let cursor = self.ui.borrow().select(|ui| current(&agent, ui).keys) == Keys::AgentList;
        let state = agent.state();
        let rows = self
            .rows
            .get(((children_slice(state), viewed), now_secs), |_| {
                build_rows(state, viewed, now)
            })
            .clone();
        // Main's figures, only where its row is drawn. Its turn scan is memoized by its turns.
        let main = if rows.is_empty() {
            None
        } else {
            agent.root().and_then(|root| {
                let run = self.main_turn.borrow_mut().of(root).current?;
                Some(TurnProgress::of(now, root, run))
            })
        };
        AgentRowsProps::new(rows, viewed, main, width, &theme).with_cursor(cursor)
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
    use crate::agent::types::{
        AssistantTurn, Item, ReasoningItem, ReasoningItemStatus, ResponseItem, Turn, TurnStatus,
    };
    use crate::ui::components::theme::UiTheme;
    use crate::ui::components::tool_progress_output;
    use crate::ui::store::test_support::running_tool_turn;
    use crate::ui::store::test_support::{LiveFixture, child_with_outcome, publish_child};
    use crate::ui::store::ui::UiAction;

    #[test]
    fn with_no_children_it_wants_no_rows() {
        let mut rows = AgentRows::new(
            Shared::new(crate::ui::store::test_support::detached()),
            Shared::<UiStore>::default(),
            Shared::default(),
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
        let mut rows = AgentRows::new(Shared::new(store), ui.clone(), Shared::default());
        let drawn = |rows: &mut AgentRows| {
            // `main` leads the child's row.
            assert_eq!(rows.height_within(80, 10), 2);
            rows.view_for_test().lines(10).remove(1)
        };

        let first = drawn(&mut rows);
        assert!(!first.to_string().contains("latest words"));
        assert!(
            first.to_string().starts_with("\u{25cb} explorer"),
            "{first}"
        );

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
        // The filled dot marks the Viewed Agent; no row is reversed.
        let viewed = drawn(&mut rows);
        assert!(
            viewed.to_string().starts_with("\u{25cf} explorer"),
            "{viewed}"
        );
        assert_ne!(viewed.style, UiTheme::default().accent_reversed);
    }

    /// Rows over a store whose root lists a child that has streamed 120 tokens since the epoch,
    /// with the UI clock `secs` seconds on. The child is still thinking, so a thinking tick would
    /// reproject its row.
    fn over_a_working_child(secs: i64) -> (AgentRows, Shared<UiStore>, Uuid) {
        let mut fixture = LiveFixture::new();
        let mut store = fixture.store();
        store.pin_root();
        let mut child = child_with_outcome(fixture.live.session(), "general", None);
        let turn = AssistantTurn::for_test(
            TurnStatus::Streaming,
            chrono::DateTime::UNIX_EPOCH,
            vec![Item::Reasoning(ReasoningItem::new(
                "checking",
                ReasoningItemStatus::Running,
            ))],
        );
        let turn_id = Turn::Assistant(turn.clone()).id();
        child.turns_mut_for_test().push(Turn::Assistant(turn));
        child.live_mut().start_turn_output(turn_id);
        child.live_mut().record_output(120);
        let id = child.id();
        assert!(publish_child(&mut fixture, &mut store, child));
        let ui = Shared::<UiStore>::default();
        let at = |ms| UiAction::Phase {
            phase: 0,
            now: chrono::DateTime::UNIX_EPOCH + chrono::Duration::milliseconds(ms),
        };
        ui.borrow_mut().dispatch(at(secs * 1000));
        (
            AgentRows::new(Shared::new(store), ui.clone(), Shared::default()),
            ui,
            id,
        )
    }

    #[test]
    fn a_row_shows_the_childs_elapsed_time_and_output_tokens_right_aligned() {
        let (mut rows, _, _) = over_a_working_child(65);
        assert_eq!(rows.height_within(40, 10), 2);
        let lines = rows.view_for_test().lines(10);
        let child = lines[1].to_string();
        assert!(child.ends_with("1m 05s \u{2193} 120"), "{child:?}");
        assert_eq!(child.chars().count(), 40, "{child:?}");
        // main has no run of its own.
        assert!(lines[0].to_string().trim_end().ends_with("main"));
    }

    #[test]
    fn ticks_within_a_second_rebuild_nothing_but_a_new_second_does() {
        use crate::ui::views::prompt::test_support::rows as drawn_rows;
        let (mut rows, ui, id) = over_a_working_child(65);
        ui.borrow_mut().dispatch(UiAction::Resized(40, 4));
        let mut draw = |phase: usize, ms: i64| {
            ui.borrow_mut().dispatch(UiAction::Phase {
                phase,
                now: chrono::DateTime::UNIX_EPOCH + chrono::Duration::milliseconds(ms),
            });
            let text = drawn_rows(40, 4, |frame| rows.view(frame, frame.area()));
            let projection = rows
                .view_for_test()
                .rendered_for_test(id)
                .expect("child rendered");
            (text, projection)
        };
        let (first, projection) = draw(0, 65_000);
        assert!(first[1].ends_with("1m 05s \u{2193} 120"), "{first:?}");

        for (phase, ms) in [(1, 65_100), (2, 65_500), (3, 65_900)] {
            let (text, again) = draw(phase, ms);
            assert_eq!(text, first, "phase {phase}");
            assert!(
                Arc::ptr_eq(&projection, &again),
                "phase {phase} reprojected"
            );
        }

        let (next, again) = draw(4, 66_000);
        assert!(next[1].ends_with("1m 06s \u{2193} 120"), "{next:?}");
        assert!(
            Arc::ptr_eq(&projection, &again),
            "the child is not reprojected"
        );
    }

    fn progress(text: &str) -> crate::tool::context::ToolProgress {
        crate::tool::context::ToolProgress {
            started_at: None,
            text: text.into(),
            data: None,
        }
    }

    #[test]
    fn tool_progress_for_a_running_tool_updates_the_child_without_settling() {
        let mut fixture = LiveFixture::new();
        let mut store = fixture.store();
        store.pin_root();
        let item_id = Uuid::new_v4();
        let mut child = child_with_outcome(fixture.live.session(), "general", None);
        child.turns_mut_for_test().push(running_tool_turn(item_id));
        let id = child.id();
        publish_child(&mut fixture, &mut store, child.clone());

        child
            .live_mut()
            .set_tool_progress(item_id, progress("output"));
        assert!(publish_child(&mut fixture, &mut store, child));

        let view = crate::ui::store::agent::child(store.state(), id).unwrap();
        assert!(view.outcome().is_none());
        assert!(tool_progress_output(view.session(), None).contains_key(&item_id));
    }

    #[test]
    fn tool_progress_for_a_tool_that_is_not_running_is_ignored() {
        let mut fixture = LiveFixture::new();
        let mut store = fixture.store();
        store.pin_root();
        let mut child = child_with_outcome(fixture.live.session(), "general", None);
        child
            .live_mut()
            .set_tool_progress(Uuid::new_v4(), progress("output"));
        let id = child.id();

        publish_child(&mut fixture, &mut store, child);

        let view = crate::ui::store::agent::child(store.state(), id).unwrap();
        assert!(tool_progress_output(view.session(), None).is_empty());
    }
}
