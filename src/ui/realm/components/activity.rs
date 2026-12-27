//! The Activity Row Component: one line saying what the UI is busy with, or why it stopped.

use crate::agent::types::Session;
use crate::ui::components::ActivityProps;
use crate::ui::components::Memo;
use crate::ui::components::text::SafeText;
use crate::ui::components::thinking_indicator::{TurnProgress, Working};
use crate::ui::realm::layout::{ACTIVITY_HEIGHT, Measure};
use crate::ui::realm::types::UiMsg;
use crate::ui::store::agent::{agent_error, agent_gone, awaiting, child, waits_on_user};
use crate::ui::store::turn::{CurrentRun, TurnSummary};
use crate::ui::store::turn::{SessionTurnMemo, selected_turn};
use crate::ui::store::ui::inspected;
use crate::ui::store::ui::theme;
use crate::ui::store::{AgentStore, Shared, UiStore};
use ratatui::widgets::Paragraph;
use std::sync::Arc;
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::Event;
use tuirealm::event::NoUserEvent;
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::state::State;

/// Selector: the Activity Row's props from the Agent Store (its root and its error), the turn
/// summary derived from them and the UI Store's turn state, and its awaiting submission and phase.
pub(crate) fn activity_props(
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    memo: &Shared<SessionTurnMemo>,
) -> ActivityProps {
    let shown = selected_turn(agent, ui, memo);
    let hold = ui.borrow().select(|state| state.turn.hold.is_some());
    let tick = ui.borrow().select(|state| state.phase);
    let awaiting = awaiting(agent.borrow().state()).is_some();
    let prompting = waits_on_user(agent.borrow().state());
    // The Agent being gone is shown over the turn as a failure, unless the turn already failed.
    let gone = agent_gone(agent.borrow().state());
    let turn = match (agent_error(agent.borrow().state()), shown.summary) {
        (Some(error), summary) if !matches!(summary, TurnSummary::Error(_)) => {
            TurnSummary::Error(error.to_string())
        }
        (_, summary) => summary,
    };
    // A failure is shown over an interruption.
    let interrupted = hold && !matches!(turn, TurnSummary::Error(_) | TurnSummary::Notice(_));
    ActivityProps::new(
        turn,
        interrupted,
        gone,
        shown.materializing,
        awaiting,
        prompting,
        tick,
    )
    .with_working(working(ui, agent.borrow().root(), shown.current))
}

/// Selector: the Activity Row's props for the Viewed Agent `id`: the working line of its own
/// Session, with the clock and the spinner of the UI Store, and the failure on show (a refused
/// message says why, a lost Agent says so) over it, unless the turn already failed. It has no
/// override or hold, which belong to main, and shows nothing for a Subagent the root does not
/// list.
fn viewed_activity_props(
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    memo: &mut SessionTurnMemo,
    id: uuid::Uuid,
) -> ActivityProps {
    let tick = ui.borrow().select(|state| state.phase);
    let agent = agent.borrow();
    let state = agent.state();
    let Some(view) = child(state, id) else {
        return ActivityProps::new(TurnSummary::Idle, false, false, false, false, false, tick);
    };
    let session = view.session();
    let own = memo.of(session);
    let notice = ui.borrow().select(|state| state.turn.notice.clone());
    let turn = match (notice, agent_error(state), own.summary) {
        (Some(notice), _, _) => notice,
        (None, Some(error), summary) if !matches!(summary, TurnSummary::Error(_)) => {
            TurnSummary::Error(error.to_string())
        }
        (None, _, summary) => summary,
    };
    ActivityProps::new(
        turn,
        false,
        agent_gone(state),
        own.materializing,
        false,
        waits_on_user(state),
        tick,
    )
    .with_working(working(ui, Some(session), own.current))
}

/// The working row's figures for the Current Run of `session`: its Spinner Verb, and how long it
/// has run and how many output tokens it has produced. `None` before the Agent has a turn for a
/// submission.
fn working(
    ui: &Shared<UiStore>,
    session: Option<&Session>,
    current: Option<CurrentRun>,
) -> Working {
    let (now, verb) = ui.borrow().select(|state| {
        let verb = current.and_then(|run| state.spinner_verbs.verb_for(run.first));
        (state.now, verb.map(Arc::<str>::from))
    });
    // A Current Run is the Session's own, so there is one only with a Session.
    let progress = current
        .zip(session)
        .map(|(run, session)| TurnProgress::of(now, session, run));
    Working { verb, progress }
}

/// The Activity Row: selects its props from the stores in its draw and keeps its text in a
/// `Memo`, so it is rebuilt only when the props change.
pub(crate) struct ActivityRow {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    session_turn: Shared<SessionTurnMemo>,
    text: Memo<ActivityProps, Arc<str>>,
    /// The turn scan of the Viewed Agent, apart from main's so viewing does not thrash it.
    viewed_turn: SessionTurnMemo,
}

impl ActivityRow {
    pub fn new(
        agent: Shared<AgentStore>,
        ui: Shared<UiStore>,
        session_turn: Shared<SessionTurnMemo>,
    ) -> Self {
        Self {
            agent,
            ui,
            session_turn,
            text: Memo::new(),
            viewed_turn: SessionTurnMemo::default(),
        }
    }

    /// The props for what is on screen: the Viewed Agent's, or main's.
    fn props(&mut self) -> ActivityProps {
        let viewed = self.ui.borrow().select(inspected);
        match viewed {
            Some(id) => viewed_activity_props(&self.agent, &self.ui, &mut self.viewed_turn, id),
            None => activity_props(&self.agent, &self.ui, &self.session_turn),
        }
    }

    /// The text for the props the stores hold now, built only when they changed since the last
    /// call; an unchanged text is the same `Arc`.
    pub(crate) fn current_text(&mut self) -> Arc<str> {
        let props = self.props();
        Arc::clone(self.text.get(props, |props| {
            SafeText::from_raw(&props.text()).into_string().into()
        }))
    }
}

impl Measure for ActivityRow {
    /// One row while the row has something to say, else none.
    fn desired_height(&mut self, _width: u16) -> u16 {
        if self.props().visible() {
            ACTIVITY_HEIGHT
        } else {
            0
        }
    }
}

fn bottom_row(area: Rect) -> Rect {
    Rect::new(
        area.x,
        area.bottom().saturating_sub(1),
        area.width,
        u16::from(area.height > 0),
    )
}

impl Component for ActivityRow {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        let text = self.current_text();
        let theme = self.ui.borrow().select(theme);
        let style = activity_props(&self.agent, &self.ui, &self.session_turn).style(&theme);
        // The top row stays blank so the text stands off the Checklist.
        frame.render_widget(Paragraph::new(&*text).style(style), bottom_row(area));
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

impl AppComponent<UiMsg, NoUserEvent> for ActivityRow {
    fn on(&mut self, _ev: &Event<NoUserEvent>) -> Option<UiMsg> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::store::agent::SubmissionSource;
    use crate::ui::store::turn::TurnAction;
    use crate::ui::store::ui::UiAction;

    /// The row the Activity Row draws.
    fn drawn(row: &mut ActivityRow) -> String {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(40, 1)).unwrap();
        terminal
            .draw(|frame| row.view(frame, frame.area()))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..40)
            .map(|x| buffer[(x, 0)].symbol())
            .collect::<String>()
            .trim_end()
            .to_string()
    }

    #[test]
    fn an_error_row_is_drawn_in_the_error_colour() {
        let ui = Shared::new(UiStore::default());
        let wire = crate::ui::store::agent::remote::fake::FakeConnection::default();
        let agent = Shared::new(crate::ui::store::test_support::detached_over(&wire));
        ui.borrow_mut()
            .dispatch(UiAction::Turn(TurnAction::Notice(Some(
                TurnSummary::Error("boom".into()),
            ))));
        let mut row = ActivityRow::new(agent, ui, Shared::new(SessionTurnMemo::default()));

        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(20, 1)).unwrap();
        terminal
            .draw(|frame| row.view(frame, frame.area()))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        let text = (0..20).map(|x| buffer[(x, 0)].symbol()).collect::<String>();
        let theme = crate::ui::components::theme::default_theme();
        assert_eq!(text.trim_end(), "error: boom");
        assert_eq!(buffer[(0, 0)].fg, theme.error_accent.fg.unwrap());
    }

    #[test]
    fn an_unchanged_frame_reuses_the_text_and_a_spinner_tick_rebuilds_it() {
        let ui = Shared::new(UiStore::default());
        let wire = crate::ui::store::agent::remote::fake::FakeConnection::default();
        let agent = Shared::new(crate::ui::store::test_support::detached_over(&wire));
        let mut row = ActivityRow::new(
            agent.clone(),
            ui.clone(),
            Shared::new(SessionTurnMemo::default()),
        );
        let awaiting = |tick| {
            agent.borrow_mut().abandon_awaiting();
            agent
                .borrow_mut()
                .submit("hi".into(), SubmissionSource::Picker);
            ui.borrow_mut().dispatch(UiAction::Phase {
                phase: tick,
                now: chrono::DateTime::UNIX_EPOCH,
            });
        };
        awaiting(0);
        assert_eq!(drawn(&mut row), "⠋ working...");
        let first = row.current_text();
        assert_eq!(drawn(&mut row), "⠋ working...");
        assert!(
            Arc::ptr_eq(&row.current_text(), &first),
            "an unchanged frame reuses the text"
        );

        awaiting(1);
        assert_eq!(drawn(&mut row), "⠙ working...");
        assert!(
            !Arc::ptr_eq(&row.current_text(), &first),
            "a spinner tick rebuilds the text"
        );
    }

    #[test]
    fn a_waiting_approval_hides_the_row_and_sending_the_answer_shows_work_at_once() {
        use crate::agent::protocol::Decision;
        use crate::ui::store::test_support::{LiveFixture, approving};
        let mut live = LiveFixture::new();
        let _commands = live.receiver();
        let (mut session, ids) = approving(1);
        session.set_id_for_test(live.live.session().id());
        let mut store = live.store();
        live.edit(|root| *root = session);
        store.drain_inbound();
        store.pin_root();
        store.observe_prompts();
        let agent = Shared::new(store);
        let mut row = ActivityRow::new(
            agent.clone(),
            Shared::new(UiStore::default()),
            Shared::default(),
        );
        assert_eq!(drawn(&mut row), "", "the prompt owns the screen");
        assert_eq!(row.desired_height(40), 0);

        assert!(
            agent
                .borrow_mut()
                .decide(ids[0], Decision::Approve { note: None })
        );

        assert_eq!(
            drawn(&mut row),
            "⠋ working...",
            "work shows before the Agent publishes the decision"
        );
        assert_eq!(row.desired_height(40), ACTIVITY_HEIGHT);

        // The text sits on the bottom row, below a blank one.
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(40, 2)).unwrap();
        terminal
            .draw(|frame| row.view(frame, frame.area()))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        let line = |y| (0..40).map(|x| buffer[(x, y)].symbol()).collect::<String>();
        assert_eq!(line(0).trim(), "");
        assert!(line(1).starts_with("⠋ working..."));
    }

    /// A row over a store whose root lists a child that has streamed 120 tokens for 65 seconds
    /// of the `Phase` clock, plus the child's id.
    fn over_a_working_child() -> (ActivityRow, Shared<UiStore>, uuid::Uuid) {
        use crate::agent::types::{AssistantTurn, Turn, TurnStatus};
        use crate::ui::store::test_support::{LiveFixture, child_with_outcome, publish_child};
        let mut fixture = LiveFixture::new();
        let mut store = fixture.store();
        let mut child = child_with_outcome(fixture.live.session(), "general", None);
        let turn =
            AssistantTurn::for_test(TurnStatus::Streaming, chrono::DateTime::UNIX_EPOCH, vec![]);
        let turn_id = Turn::Assistant(turn.clone()).id();
        child.turns_mut_for_test().push(Turn::Assistant(turn));
        child.live_mut().start_turn_output(turn_id);
        child.live_mut().record_output(120);
        let id = child.id();
        publish_child(&mut fixture, &mut store, child);
        let ui = Shared::new(UiStore::default());
        ui.borrow_mut().dispatch(UiAction::Phase {
            phase: 0,
            now: chrono::DateTime::UNIX_EPOCH + chrono::Duration::seconds(65),
        });
        let row = ActivityRow::new(Shared::new(store), ui.clone(), Shared::default());
        (row, ui, id)
    }

    #[test]
    fn the_working_line_shows_the_viewed_subagents_elapsed_time_and_tokens() {
        let (mut row, ui, id) = over_a_working_child();
        assert_eq!(drawn(&mut row), "", "main is idle");

        ui.borrow_mut().dispatch(UiAction::Inspect(Some(id)));

        assert_eq!(drawn(&mut row), "⠋ working... (1m 05s · ↓ 120 tokens)");
        assert_eq!(row.desired_height(40), ACTIVITY_HEIGHT);
    }

    #[test]
    fn a_viewed_subagents_working_line_rebuilds_once_a_second_and_not_on_an_idle_frame() {
        let (mut row, ui, id) = over_a_working_child();
        ui.borrow_mut().dispatch(UiAction::Inspect(Some(id)));
        let first = row.current_text();

        assert!(
            Arc::ptr_eq(&row.current_text(), &first),
            "equal props reuse the text"
        );
        ui.borrow_mut().dispatch(UiAction::Phase {
            phase: 0,
            now: chrono::DateTime::UNIX_EPOCH + chrono::Duration::milliseconds(65_400),
        });
        assert!(
            Arc::ptr_eq(&row.current_text(), &first),
            "a clock move inside the same second changes nothing"
        );
        ui.borrow_mut().dispatch(UiAction::Phase {
            phase: 0,
            now: chrono::DateTime::UNIX_EPOCH + chrono::Duration::seconds(66),
        });
        assert!(!Arc::ptr_eq(&row.current_text(), &first));
    }

    #[test]
    fn a_settled_subagent_that_keeps_a_loading_message_stops_reading_files() {
        use crate::agent::types::{
            LiveChange, RunOutcome, UserMessage, UserTurnStatus, apply_decider,
        };
        use crate::ui::store::test_support::{LiveFixture, child_with_outcome, publish_child};
        let mut fixture = LiveFixture::new();
        let mut store = fixture.store();
        let mut child = child_with_outcome(fixture.live.session(), "general", None);
        apply_decider(&mut child, |s| {
            s.create_pending_user_turn(UserMessage::new("@file"))
        })
        .unwrap();
        let crate::agent::types::Turn::User(user) = &mut child.turns_mut_for_test()[0] else {
            panic!("user");
        };
        user.set_status_for_test(UserTurnStatus::Materializing);
        let id = child.id();
        publish_child(&mut fixture, &mut store, child);
        let ui = Shared::new(UiStore::default());
        ui.borrow_mut().dispatch(UiAction::Inspect(Some(id)));
        let agent = Shared::new(store);
        let mut row = ActivityRow::new(agent.clone(), ui, Shared::default());
        assert_eq!(drawn(&mut row), "Reading files...");

        // The root announces the end: the listed copy settles and keeps its turns.
        fixture.live_change(LiveChange::ChildEnded {
            session_id: id,
            outcome: RunOutcome::Completed {
                response: "done".into(),
            },
        });
        {
            let mut store = agent.borrow_mut();
            store.drain_inbound();
            store.pin_root();
            store.observe_children();
        }

        assert_eq!(drawn(&mut row), "", "a settled Subagent is not reading");
        assert_eq!(row.desired_height(40), 0);
    }
}
