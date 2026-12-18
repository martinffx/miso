//! The Activity Row Component: one line saying what the UI is busy with, or why it stopped.

use crate::ui::component::Memo;
use crate::ui::realm::layout::{ACTIVITY_HEIGHT, Measure};
use crate::ui::realm::types::UiMsg;
use crate::ui::store::agent::{agent_error, agent_gone, awaiting, waits_on_user};
use crate::ui::store::turn::{CurrentRun, TurnSummary};
use crate::ui::store::turn::{SessionTurnMemo, selected_turn};
use crate::ui::store::ui::theme;
use crate::ui::store::{AgentStore, Shared, UiStore};
use crate::ui::views::ActivityProps;
use crate::ui::views::text::SafeText;
use crate::ui::views::thinking_indicator::{TurnProgress, Working};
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
    let interrupted = hold && !matches!(turn, TurnSummary::Error(_));
    ActivityProps::new(
        turn,
        interrupted,
        gone,
        shown.materializing,
        awaiting,
        prompting,
        tick,
    )
    .with_working(working(agent, ui, shown.current))
}

/// The working row's figures for the Current Run: its Spinner Verb, and how long it has run and
/// how many output tokens it has produced. `None` before the Agent has a turn for a submission.
fn working(
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    current: Option<CurrentRun>,
) -> Working {
    let (now, verb) = ui.borrow().select(|state| {
        let verb = current.and_then(|run| state.spinner_verbs.verb_for(run.first));
        (state.now, verb.map(Arc::<str>::from))
    });
    let progress = current.map(|run| {
        let output_tokens = run
            .assistant
            .and_then(|assistant| {
                agent
                    .borrow()
                    .root()
                    .and_then(|root| root.live().turn_output().tokens_for(assistant))
            })
            .unwrap_or(0);
        TurnProgress {
            // A clock that ran backwards reads as no time yet.
            elapsed_secs: u64::try_from((now - run.started_at).num_seconds()).unwrap_or(0),
            output_tokens,
        }
    });
    Working { verb, progress }
}

/// The Activity Row: selects its props from the stores in its draw and keeps its text in a
/// `Memo`, so it is rebuilt only when the props change.
pub(crate) struct ActivityRow {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    session_turn: Shared<SessionTurnMemo>,
    text: Memo<ActivityProps, Arc<str>>,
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
        }
    }

    /// The text for the props the stores hold now, built only when they changed since the last
    /// call; an unchanged text is the same `Arc`.
    pub(crate) fn current_text(&mut self) -> Arc<str> {
        let props = activity_props(&self.agent, &self.ui, &self.session_turn);
        Arc::clone(self.text.get(props, |props| {
            SafeText::from_raw(&props.text()).into_string().into()
        }))
    }
}

impl Measure for ActivityRow {
    /// One row while the row has something to say, else none.
    fn desired_height(&mut self, _width: u16) -> u16 {
        if activity_props(&self.agent, &self.ui, &self.session_turn).visible() {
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
        ui.borrow_mut().dispatch(UiAction::Turn(TurnAction::Notice(Some(
            "boom".into(),
        ))));
        let mut row = ActivityRow::new(
            agent,
            ui,
            Shared::new(SessionTurnMemo::default()),
        );

        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(20, 1)).unwrap();
        terminal
            .draw(|frame| row.view(frame, frame.area()))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        let text = (0..20)
            .map(|x| buffer[(x, 0)].symbol())
            .collect::<String>();
        let theme = crate::ui::theme::default_theme();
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
}
