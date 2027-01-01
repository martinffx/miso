//! The Agent Rows Component draws the Agent List under the Mode Line: `main`, one line per
//! running child, and the Viewed Agent, with a cursor on the highlighted row while the list has the keys.

use crate::activity::wait_text;
use crate::agents::agent_rows;
use crate::theme;
use crate::types::UiMsg;
use chrono::{DateTime, Utc};
use miso_core::view_state::ListCursor;
use miso_ui_components::Memo;
use miso_ui_components::agent_header::OutcomeKind;
use miso_ui_components::thinking_indicator::TurnProgress;
use miso_ui_components::{AgentRow, AgentRowsProps, AgentRowsView};
use miso_ui_store::agent::{AgentState, ChildrenSlice, child, children_slice};
use miso_ui_store::screen::{Keys, current, highlighted};
use miso_ui_store::turn::{CurrentRun, SessionTurnMemo};
use miso_ui_store::ui::{inspected, terminal_size};
use miso_ui_store::{AgentStore, Shared, UiStore};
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

/// The rows `agent_rows` lists, with each child's name, outcome and, once loaded, Session and
/// figures at `now`, which is a whole second.
fn build_rows(
    state: &AgentState,
    viewed: Option<Uuid>,
    cursor: Option<ListCursor>,
    now: DateTime<Utc>,
) -> imbl::Vector<AgentRow> {
    agent_rows(state, viewed, cursor)
        .into_iter()
        .filter_map(|id| {
            let view = child(state, id)?;
            let session = view.session();
            let outcome = view.outcome().map(OutcomeKind::from);
            // A message kept for the next Assignment is no run.
            let run = match &outcome {
                None => session.and_then(|session| CurrentRun::of(session.turns())),
                Some(_) => None,
            };
            let wait = match outcome {
                None => wait_text(session, now),
                Some(_) => None,
            };
            Some(AgentRow {
                id,
                definition: view.definition().to_owned(),
                label: view.label().to_owned(),
                color: view.color(),
                session: session.cloned(),
                outcome,
                progress: session
                    .zip(run)
                    .map(|(session, run)| TurnProgress::of(now, session, run)),
                wait,
            })
        })
        .collect()
}

/// What the rows depend on: the children, the Viewed Agent, the highlighted row and the clock in Unix
/// seconds.
type RowsKey = (
    (Arc<ChildrenSlice>, (Option<Uuid>, Option<ListCursor>)),
    u64,
);

/// The Agent Rows: selects its props from the stores in its draw and when measured. The row list
/// is a `Memo` keyed on the children slice, the Viewed Agent, the cursor and the clock in whole seconds, so a
/// frame walks no children until one moves or a second passes. Each child's viewport cache lives
/// in the view and is rebuilt only when the props are not `Same`.
pub struct AgentRows {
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

    #[cfg(any(test, feature = "test-support"))]
    pub fn view_for_test(&self) -> &AgentRowsView {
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
        let whole = DateTime::from_timestamp(now.timestamp(), 0).unwrap_or(now);
        let agent = self.agent.borrow();
        let state = agent.state();
        // A prompt over the list hides the cursor but not the highlighted row.
        let (cursor, has_keys) = self.ui.borrow().select(|ui| {
            (
                highlighted(state, ui),
                current(&agent, ui).keys == Keys::AgentList,
            )
        });
        let rows = self
            .rows
            .get(
                ((children_slice(state), (viewed, cursor)), now_secs),
                |_| build_rows(state, viewed, cursor, whole),
            )
            .clone();
        // Main's figures, only where its row is drawn. Its turn scan is memoized by its turns.
        let main = if rows.is_empty() {
            None
        } else {
            agent.root().and_then(|root| {
                let run = self.main_turn.borrow_mut().of(root).current?;
                Some(TurnProgress::of(whole, root, run))
            })
        };
        AgentRowsProps::new(rows, viewed, main, width, &theme)
            .with_cursor(cursor.filter(|_| has_keys))
    }

    /// Rows taken at `width` within `cap`, the most the layout allows, 0 when there is nothing
    /// to show. The one component that fills what it is given, so it is not
    /// [`Measure`](crate::layout::Measure).
    pub fn height_within(&mut self, width: u16, cap: u16) -> u16 {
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
    use miso_core::types::{
        AssistantTurn, Item, ReasoningItem, ReasoningItemStatus, ResponseItem, Turn, TurnStatus,
    };
    use miso_ui_components::theme::UiTheme;
    use miso_ui_components::tool_progress_output;
    use miso_ui_store::test_support::running_tool_turn;
    use miso_ui_store::test_support::{LiveFixture, child_with_outcome, publish_child};
    use miso_ui_store::ui::UiAction;

    #[test]
    fn with_no_children_it_wants_no_rows() {
        let mut rows = AgentRows::new(
            Shared::new(miso_ui_store::test_support::detached()),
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

    /// Such a Subagent can still hold a message for its next Assignment, which starts no clock.
    #[test]
    fn a_stopped_child_shows_no_elapsed_time() {
        use miso_core::types::{RunOutcome, UserTurn, UserTurnStatus, apply_decider};
        let mut fixture = LiveFixture::new();
        let mut store = fixture.store();
        store.pin_root();
        let mut child = child_with_outcome(fixture.live.session(), "general", None);
        let kept = UserTurn::for_test(
            Uuid::new_v4(),
            chrono::DateTime::UNIX_EPOCH,
            &["later"],
            UserTurnStatus::Ready,
        );
        child.turns_mut_for_test().push(Turn::User(kept));
        assert!(publish_child(&mut fixture, &mut store, child.clone()));
        let ui = Shared::<UiStore>::default();
        ui.borrow_mut()
            .dispatch(UiAction::Inspect(Some(child.id())));
        ui.borrow_mut().dispatch(UiAction::Phase {
            phase: 0,
            now: chrono::DateTime::UNIX_EPOCH + chrono::Duration::seconds(65),
        });
        let mut rows = AgentRows::new(Shared::new(store), ui, Shared::default());
        let drawn = |rows: &mut AgentRows| {
            assert_eq!(rows.height_within(80, 10), 2);
            rows.view_for_test().lines(10).remove(1).to_string()
        };
        assert!(drawn(&mut rows).contains("1m 05s"));

        apply_decider(&mut child, |s| {
            s.settle_delegation(RunOutcome::Cancelled {
                incomplete_response: String::new(),
            })
        })
        .unwrap();
        let mut store = rows.agent.borrow_mut();
        assert!(publish_child(&mut fixture, &mut store, child));
        drop(store);

        let stopped = drawn(&mut rows);
        assert!(stopped.contains("general"), "{stopped}");
        assert!(!stopped.contains("05s"), "{stopped}");
    }

    #[test]
    fn ticks_within_a_second_rebuild_nothing_but_a_new_second_does() {
        use crate::prompt::test_support::rows as drawn_rows;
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

    #[test]
    fn a_waiting_childs_row_shows_the_wait_and_then_its_latest_activity_again() {
        use miso_core::provider::types::{PauseReason, ProviderPause};
        use miso_core::types::LiveChange;
        let at = |ms| chrono::DateTime::UNIX_EPOCH + chrono::Duration::milliseconds(ms);
        let mut fixture = LiveFixture::new();
        let mut store = fixture.store();
        store.pin_root();
        let mut child = child_with_outcome(fixture.live.session(), "general", None);
        child
            .turns_mut_for_test()
            .push(Turn::Assistant(AssistantTurn::for_test(
                TurnStatus::Streaming,
                chrono::DateTime::UNIX_EPOCH,
                vec![Item::Response(ResponseItem::for_test("latest words"))],
            )));
        let id = child.id();
        publish_child(&mut fixture, &mut store, child);
        let ui = Shared::<UiStore>::default();
        let clock = |ms| {
            ui.borrow_mut().dispatch(UiAction::Phase {
                phase: 0,
                now: at(ms),
            });
        };
        let mut rows = AgentRows::new(Shared::new(store), ui.clone(), Shared::default());
        let drawn = |rows: &mut AgentRows| {
            assert_eq!(rows.height_within(80, 10), 2);
            rows.view_for_test().lines(10).remove(1).to_string()
        };
        // Within a second, where the whole-second clock must still give the exact count.
        clock(900);
        assert!(drawn(&mut rows).contains("latest words"));

        fixture.child_live_change(
            id,
            LiveChange::ProviderPause(Some(ProviderPause {
                reason: PauseReason::Overloaded,
                retry_at: at(4_000),
            })),
        );
        {
            let mut store = rows.agent.borrow_mut();
            store.drain_inbound();
            store.pin_root();
            store.observe_children();
        }

        let waiting = drawn(&mut rows);
        assert!(
            waiting.contains("provider overloaded · retrying in 4s"),
            "{waiting}"
        );
        assert!(!waiting.contains("latest words"), "{waiting}");
        assert_eq!(drawn(&mut rows), waiting);
        clock(1_500);
        assert!(drawn(&mut rows).contains("retrying in 3s"));
        clock(4_000);
        assert!(drawn(&mut rows).contains("latest words"));
    }

    fn progress(text: &str) -> miso_core::tool::context::ToolProgress {
        miso_core::tool::context::ToolProgress {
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

        let view = miso_ui_store::agent::child(store.state(), id).unwrap();
        assert!(view.outcome().is_none());
        assert!(tool_progress_output(view.session().expect("loaded"), None).contains_key(&item_id));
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

        let view = miso_ui_store::agent::child(store.state(), id).unwrap();
        assert!(tool_progress_output(view.session().expect("loaded"), None).is_empty());
    }
}
