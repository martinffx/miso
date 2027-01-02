//! The Activity Row Component: one line saying what the UI is busy with, or why it stopped.

use crate::layout::{ACTIVITY_HEIGHT, Measure};
use crate::theme;
use crate::types::UiMsg;
use chrono::{DateTime, Utc};
use miso_core::types::{Continuation, Excerpt};
use miso_ui_components::ActivityProps;
use miso_ui_components::Memo;
use miso_ui_components::projection::truncate_to_display_width;
use miso_ui_components::text::{SafeText, wrap_words};
use miso_ui_components::theme::UiTheme;
use miso_ui_components::thinking_indicator::{TurnProgress, Working};
use miso_ui_store::agent::{agent_error, agent_gone, awaiting, child, stopped, waits_on_user};
use miso_ui_store::turn::{CurrentRun, TurnSummary};
use miso_ui_store::turn::{SessionTurnMemo, selected_turn};
use miso_ui_store::ui::inspected;
use miso_ui_store::{AgentStore, Shared, UiStore};
use ratatui::text::{Line, Span};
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

/// Most rows of text a message about why the turn stopped takes.
const STOPPED_ROWS_MAX: u16 = 5;
/// The columns before that text: a margin, the icon's chip and a space.
const STOPPED_INDENT: u16 = 6;

/// Selector: the Activity Row's props from the Agent Store (its root and its error), the turn
/// summary derived from them and the UI Store's turn state, and its awaiting submission and phase.
pub fn activity_props(
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    memo: &Shared<SessionTurnMemo>,
) -> ActivityProps {
    let shown = selected_turn(agent, ui, memo);
    let hold = ui.borrow().select(|state| state.turn.hold.is_some());
    let tick = ui.borrow().select(|state| state.phase);
    let awaiting = awaiting(agent.borrow().state()).is_some();
    let prompting = waits_on_user(agent.borrow().state());
    // A stopped Daemon is not running anything: a Provider Pause left on the Session is stale.
    // Behaviour asks `is_stopped`; `stopped` is only the line the row shows.
    let stopped = stopped(&agent.borrow());
    let wait = if agent.borrow().is_stopped() {
        None
    } else {
        wait_text(agent.borrow().root(), ui.borrow().select(|state| state.now))
    };
    // An interruption the user just asked for is theirs, not a turn given up.
    let given_up = !hold && gave_up(agent.borrow().root(), &shown.own);
    // The Agent being gone is shown over the turn as a failure, unless the turn already failed.
    let gone = agent_gone(agent.borrow().state());
    let turn = match (stopped, agent_error(agent.borrow().state()), shown.summary) {
        // A stopped Daemon keeps its line on show until the user sends something, over any stale
        // turn it left behind.
        (Some(stopped), _, _) => stopped,
        // The Agent being gone is shown over the turn as a failure, unless the turn already failed.
        (None, Some(error), summary) if !matches!(summary, TurnSummary::Error(_)) => {
            TurnSummary::Error(error.to_string())
        }
        // While a call waits, the Session's own interruption is an earlier turn's.
        (None, _, TurnSummary::Interrupted)
            if wait.is_some() && shown.own == TurnSummary::Interrupted =>
        {
            TurnSummary::Idle
        }
        (None, _, summary) => summary,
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
    .with_wait(wait)
    .with_given_up(given_up)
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
    let notice = ui.borrow().select(|state| state.turn.notice());
    let Some(session) = view.session() else {
        // Nothing of an unloaded Session is at work here, but a stop, a refusal or a lost Agent
        // shows.
        let turn = stopped(&agent)
            .or(notice)
            .or_else(|| agent_error(state).map(|error| TurnSummary::Error(error.to_string())))
            .unwrap_or(TurnSummary::Idle);
        let gone = agent_gone(state);
        return ActivityProps::new(turn, false, gone, false, false, waits_on_user(state), tick);
    };
    let own = memo.of(session);
    let given_up = gave_up(Some(session), &own.summary);
    let turn = match (stopped(&agent), notice, agent_error(state), own.summary) {
        (Some(stopped), _, _, _) => stopped,
        (None, Some(notice), _, _) => notice,
        (None, None, Some(error), summary) if !matches!(summary, TurnSummary::Error(_)) => {
            TurnSummary::Error(error.to_string())
        }
        (None, None, _, summary) => summary,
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
    // A stopped Daemon runs nothing: a Provider Pause left on the child is stale. Behaviour asks
    // `is_stopped`; `stopped` is only the line the row shows.
    .with_wait(if agent.is_stopped() {
        None
    } else {
        wait_text(Some(session), ui.borrow().select(|state| state.now))
    })
    .with_given_up(given_up)
}

/// Whether restarts ended the last turn of `session`, which `own` sums up.
fn gave_up(session: Option<&Excerpt>, own: &TurnSummary) -> bool {
    *own == TurnSummary::Interrupted
        && session.map(Excerpt::continuation) == Some(Continuation::GivenUp)
}

/// What the Provider Pause holding the call of `session` reads at `now`, if one does.
pub(crate) fn wait_text(session: Option<&Excerpt>, now: DateTime<Utc>) -> Option<String> {
    session?.live().provider_pause()?.text(now)
}

/// The working row's figures for the Current Run of `session`: its Spinner Verb, and how long it
/// has run and how many output tokens it has produced, `None` before the Agent has a turn for a
/// submission; and whether a restart cut the work off with no progress since.
fn working(
    ui: &Shared<UiStore>,
    session: Option<&Excerpt>,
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
    Working {
        verb,
        progress,
        continued: matches!(
            session.map(Excerpt::continuation),
            Some(Continuation::Allowed { cut_offs: 1.. })
        ),
    }
}

/// The Activity Row: selects its props from the stores in its draw and keeps its text in a
/// `Memo`, so it is rebuilt only when the props change.
pub struct ActivityRow {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    session_turn: Shared<SessionTurnMemo>,
    text: Memo<ActivityProps, Arc<str>>,
    /// The text wrapped for a width, while it says why the turn stopped.
    stopped: Memo<(Arc<str>, u16), Vec<String>>,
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
            stopped: Memo::new(),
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
    pub fn current_text(&mut self) -> Arc<str> {
        let props = self.props();
        Arc::clone(self.text.get(props, |props| {
            SafeText::from_raw(&props.text()).into_string().into()
        }))
    }

    /// The text beside the icon, wrapped for a row `width` wide: at most one row more than
    /// [`STOPPED_ROWS_MAX`], which tells the draw that it cut something.
    fn stopped_rows(&mut self, width: u16) -> &[String] {
        let text = self.current_text();
        self.stopped.get((text, width), |(text, width)| {
            let room = usize::from(width.saturating_sub(STOPPED_INDENT));
            text.lines()
                .filter(|line| !line.trim().is_empty())
                .flat_map(|line| wrap_words(line, room))
                .map(|row| row.text)
                .take(usize::from(STOPPED_ROWS_MAX) + 1)
                .collect()
        })
    }

    /// Why the turn stopped, behind its icon, in at most `height` rows; an ellipsis ends a text
    /// that does not fit.
    fn stopped_lines(
        &mut self,
        icon: &str,
        theme: &UiTheme,
        width: u16,
        height: u16,
    ) -> Vec<Line<'static>> {
        let wrapped = self.stopped_rows(width);
        let shown = usize::from(height.min(STOPPED_ROWS_MAX)).min(wrapped.len());
        let mut rows = wrapped[..shown].to_vec();
        if shown < wrapped.len()
            && let Some(last) = rows.last_mut()
        {
            let room = usize::from(width.saturating_sub(STOPPED_INDENT + 1));
            *last = format!("{}…", truncate_to_display_width(last.trim_end(), room));
        }
        rows.into_iter()
            .enumerate()
            .map(|(index, text)| {
                let text = Span::styled(text, theme.error_accent);
                if index == 0 {
                    let chip = Span::styled(format!(" {icon} "), theme.error_chip);
                    Line::from(vec![Span::raw("  "), chip, Span::raw(" "), text])
                } else {
                    Line::from(vec![
                        Span::raw(" ".repeat(usize::from(STOPPED_INDENT))),
                        text,
                    ])
                }
            })
            .collect()
    }
}

impl Measure for ActivityRow {
    /// A blank row and the text, which wraps when it says why the turn stopped; none while there is
    /// nothing to say.
    fn desired_height(&mut self, width: u16) -> u16 {
        let props = self.props();
        if !props.visible() {
            0
        } else if props.stop_icon().is_some() {
            let rows = self.stopped_rows(width).len() as u16;
            ACTIVITY_HEIGHT - 1 + rows.clamp(1, STOPPED_ROWS_MAX)
        } else {
            ACTIVITY_HEIGHT
        }
    }
}

fn bottom_rows(area: Rect, rows: u16) -> Rect {
    let rows = rows.min(area.height);
    Rect::new(area.x, area.bottom() - rows, area.width, rows)
}

impl Component for ActivityRow {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        let theme = self.ui.borrow().select(theme);
        // The top row stays blank so the text stands off the Checklist.
        if let Some(icon) = self.props().stop_icon() {
            let height = area.height.saturating_sub(1).max(1);
            let lines = self.stopped_lines(icon, &theme, area.width, height);
            let rows = bottom_rows(area, lines.len() as u16);
            frame.render_widget(Paragraph::new(lines), rows);
        } else {
            let text = self.current_text();
            frame.render_widget(Paragraph::new(&*text), bottom_rows(area, 1));
        }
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
    mod restart;
    mod stop;

    use super::*;
    use miso_core::provider::types::{PauseReason, ProviderPause};
    use miso_core::types::Session;
    use miso_core::types::{
        InterruptCause, LiveChange, RunOutcome, apply_certain_decider, apply_start_assistant_turn,
    };
    use miso_ui_store::agent::SubmissionSource;
    use miso_ui_store::test_support::{LiveFixture, child_with_outcome, publish_child};
    use miso_ui_store::turn::{HeldTurn, TurnAction};
    use miso_ui_store::ui::UiAction;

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

    /// Draws `row` and checks it reads `text` in the error colour, with its icon in a filled chip.
    fn assert_drawn_as_stopped(row: &mut ActivityRow, expected: &str) {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(20, 1)).unwrap();
        terminal
            .draw(|frame| row.view(frame, frame.area()))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        let text = (0..20).map(|x| buffer[(x, 0)].symbol()).collect::<String>();
        let theme = miso_ui_components::theme::default_theme();
        assert_eq!(text.trim_end(), expected);
        for x in 2..5 {
            assert_eq!(buffer[(x, 0)].bg, theme.error_chip.bg.unwrap(), "{x}");
        }
        for x in 6..text.trim_end().chars().count() as u16 {
            assert_eq!(buffer[(x, 0)].fg, theme.error_accent.fg.unwrap(), "{x}");
        }
    }

    #[test]
    fn a_stopped_row_is_set_off_with_an_icon_in_the_error_colour() {
        for (turn, expected) in [
            (TurnSummary::Error("boom".into()), "   ✗  error: boom"),
            (TurnSummary::Interrupted, "   ■  interrupted"),
        ] {
            let ui = Shared::new(UiStore::default());
            let wire = miso_ui_store::agent::remote::fake::FakeConnection::default();
            let agent = Shared::new(miso_ui_store::test_support::detached_over(&wire));
            ui.borrow_mut()
                .dispatch(UiAction::Turn(TurnAction::Notice(Some(turn))));
            let mut row = ActivityRow::new(agent, ui, Shared::default());

            assert_drawn_as_stopped(&mut row, expected);
            assert_drawn_as_stopped(&mut row, expected);
        }
    }

    /// An Activity Row over a store that shows `turn`, drawn in `width` by `height`, or in the
    /// rows it asks for.
    fn stopped_frame(turn: TurnSummary, width: u16, height: Option<u16>) -> Vec<String> {
        let ui = Shared::new(UiStore::default());
        let wire = miso_ui_store::agent::remote::fake::FakeConnection::default();
        let agent = Shared::new(miso_ui_store::test_support::detached_over(&wire));
        ui.borrow_mut()
            .dispatch(UiAction::Turn(TurnAction::Notice(Some(turn))));
        let mut row = ActivityRow::new(agent, ui, Shared::default());
        let height = height.unwrap_or_else(|| row.desired_height(width));
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| row.view(frame, frame.area()))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..height)
            .map(|y| {
                let line: String = (0..width).map(|x| buffer[(x, y)].symbol()).collect();
                line.trim_end().to_string()
            })
            .collect()
    }

    #[test]
    fn a_long_error_wraps_under_its_text_and_keeps_its_line_breaks() {
        let error = TurnSummary::Error("the provider is overloaded\n\ntry again".into());
        assert_eq!(
            stopped_frame(error, 24, None),
            [
                "",
                "   ✗  error: the",
                "      provider is",
                "      overloaded",
                "      try again",
            ]
        );
    }

    #[test]
    fn an_error_past_its_rows_ends_in_an_ellipsis() {
        let error = || TurnSummary::Error("abcdefgh ".repeat(200));
        let whole = stopped_frame(error(), 20, None);
        assert_eq!(whole.len(), usize::from(1 + STOPPED_ROWS_MAX));
        assert_eq!(whole.last().unwrap(), "      abcdefgh…");
        // A short terminal gives fewer rows than asked for.
        assert_eq!(
            stopped_frame(error(), 20, Some(3)),
            ["", "   ✗  error:", "      abcdefgh…"]
        );
        assert_eq!(stopped_frame(error(), 20, Some(1)), ["   ✗  error:…"]);
        // A word that fills the row gives up its last cell.
        let word = TurnSummary::Error("x".repeat(500));
        assert_eq!(
            stopped_frame(word, 20, None).last().unwrap(),
            &format!("      {}…", "x".repeat(13))
        );
    }

    #[test]
    fn a_very_narrow_row_does_not_panic() {
        for width in 1..10 {
            stopped_frame(TurnSummary::Error("日本語 boom".into()), width, None);
        }
    }

    #[test]
    fn a_viewed_subagents_failure_is_drawn_in_the_error_colour() {
        use miso_core::types::{AssistantTurn, Turn, TurnStatus};
        use miso_ui_store::test_support::{LiveFixture, child_with_outcome, publish_child};
        let mut fixture = LiveFixture::new();
        let mut store = fixture.store();
        let mut child = child_with_outcome(fixture.live.session(), "general", None);
        child
            .turns_mut_for_test()
            .push(Turn::Assistant(AssistantTurn::for_test(
                TurnStatus::Interrupted,
                chrono::DateTime::UNIX_EPOCH,
                vec![],
            )));
        let id = child.id();
        publish_child(&mut fixture, &mut store, child);
        let ui = Shared::new(UiStore::default());
        ui.borrow_mut().dispatch(UiAction::Inspect(Some(id)));
        let mut row = ActivityRow::new(Shared::new(store), ui, Shared::default());

        assert_drawn_as_stopped(&mut row, "   ■  interrupted");
    }

    #[test]
    fn an_unchanged_frame_reuses_the_text_and_a_spinner_tick_rebuilds_it() {
        let ui = Shared::new(UiStore::default());
        let wire = miso_ui_store::agent::remote::fake::FakeConnection::default();
        let agent = Shared::new(miso_ui_store::test_support::detached_over(&wire));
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
        use miso_core::protocol::Decision;
        use miso_ui_store::test_support::{LiveFixture, approving};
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
        use miso_core::types::{AssistantTurn, Turn, TurnStatus};
        use miso_ui_store::test_support::{LiveFixture, child_with_outcome, publish_child};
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
        use miso_core::types::{
            LiveChange, RunOutcome, UserMessage, UserTurnStatus, apply_decider,
        };
        use miso_ui_store::test_support::{LiveFixture, child_with_outcome, publish_child};
        let mut fixture = LiveFixture::new();
        let mut store = fixture.store();
        let mut child = child_with_outcome(fixture.live.session(), "general", None);
        apply_decider(&mut child, |s| {
            s.create_pending_user_turn(UserMessage::new("@file"))
        })
        .unwrap();
        let miso_core::types::Turn::User(user) = &mut child.turns_mut_for_test()[0] else {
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
            context_breakdown: None,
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

    fn wait_until(ms: i64) -> LiveChange {
        LiveChange::ProviderPause(Some(ProviderPause {
            reason: PauseReason::RateLimited,
            retry_at: at(ms),
        }))
    }

    fn at(ms: i64) -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::UNIX_EPOCH + chrono::Duration::milliseconds(ms)
    }

    fn clock_at(ui: &Shared<UiStore>, ms: i64) {
        ui.borrow_mut().dispatch(UiAction::Phase {
            phase: 0,
            now: at(ms),
        });
    }

    /// A row over the Agent's Session after `change`, with the UI clock at the epoch.
    fn over_root(change: impl FnOnce(&mut Session)) -> (ActivityRow, Shared<UiStore>, LiveFixture) {
        let mut fixture = LiveFixture::new();
        let mut store = fixture.store();
        fixture.edit(change);
        store.drain_inbound();
        store.pin_root();
        let ui = Shared::new(UiStore::default());
        let row = ActivityRow::new(Shared::new(store), ui.clone(), Shared::default());
        (row, ui, fixture)
    }

    fn publish(row: &ActivityRow, fixture: &mut LiveFixture, change: LiveChange) {
        fixture.live_change(change);
        let mut store = row.agent.borrow_mut();
        store.drain_inbound();
        store.pin_root();
    }

    #[test]
    fn a_wait_counts_down_and_then_gives_the_row_back() {
        let (mut row, ui, mut fixture) = over_root(|root| {
            apply_start_assistant_turn(root).unwrap();
        });
        let working = drawn(&mut row);
        publish(&row, &mut fixture, wait_until(12_000));

        assert_eq!(drawn(&mut row), "rate limited · retrying in 12s");
        assert_eq!(drawn(&mut row), "rate limited · retrying in 12s");
        assert_eq!(row.desired_height(40), ACTIVITY_HEIGHT);
        clock_at(&ui, 1_000);
        assert_eq!(drawn(&mut row), "rate limited · retrying in 11s");
        clock_at(&ui, 12_000);
        let after = drawn(&mut row);
        assert!(after.starts_with(&working), "{after}");
    }

    /// A root whose finished child's result is on its way to the model, which woke it from idle.
    fn delivering(root: &mut Session) {
        let outcome = RunOutcome::Completed {
            response: "done".into(),
        };
        let child = child_with_outcome(root, "general", Some(outcome));
        assert!(apply_certain_decider(root, |s| s.import_child_result(&child)));
        apply_certain_decider(root, |s| s.select_child_results());
    }

    #[test]
    fn a_delivery_that_woke_an_idle_main_shows_its_wait_and_no_row_after_it() {
        let (mut row, ui, mut fixture) = over_root(delivering);
        assert_eq!(drawn(&mut row), "");
        assert_eq!(row.desired_height(40), 0);

        publish(&row, &mut fixture, wait_until(3_000));

        assert_eq!(drawn(&mut row), "rate limited · retrying in 3s");
        assert_eq!(row.desired_height(40), ACTIVITY_HEIGHT);
        clock_at(&ui, 3_000);
        assert_eq!(drawn(&mut row), "");
        assert_eq!(row.desired_height(40), 0);
    }

    #[test]
    fn a_delivery_that_steered_a_turn_shows_its_wait() {
        let (mut row, _ui, mut fixture) = over_root(|root| {
            apply_start_assistant_turn(root).unwrap();
            apply_certain_decider(root, |s| {
                s.interrupt_assistant_turn(InterruptCause::Steering)
            });
            delivering(root);
        });
        publish(&row, &mut fixture, wait_until(3_000));

        assert_eq!(drawn(&mut row), "rate limited · retrying in 3s");
    }

    #[test]
    fn a_viewed_subagents_first_call_shows_its_wait() {
        let mut fixture = LiveFixture::new();
        let mut store = fixture.store();
        let child = child_with_outcome(fixture.live.session(), "general", None);
        let id = child.id();
        publish_child(&mut fixture, &mut store, child);
        let ui = Shared::new(UiStore::default());
        let agent = Shared::new(store);
        let mut row = ActivityRow::new(agent.clone(), ui.clone(), Shared::default());
        ui.borrow_mut().dispatch(UiAction::Inspect(Some(id)));
        assert_eq!(drawn(&mut row), "");

        fixture.child_live_change(id, wait_until(4_000));
        {
            let mut store = agent.borrow_mut();
            store.drain_inbound();
            store.pin_root();
            store.observe_children();
        }

        assert_eq!(drawn(&mut row), "rate limited · retrying in 4s");
        assert_eq!(row.desired_height(40), ACTIVITY_HEIGHT);
        ui.borrow_mut().dispatch(UiAction::Inspect(None));
        assert_eq!(drawn(&mut row), "", "main holds no wait");
    }

    #[test]
    fn a_deliverys_wait_is_shown_over_an_earlier_interruption_until_the_user_stops_it() {
        let (mut row, ui, mut fixture) = over_root(|root| {
            apply_start_assistant_turn(root).unwrap();
            apply_certain_decider(root, |s| {
                s.interrupt_assistant_turn(InterruptCause::UserStop)
            });
            delivering(root);
        });
        assert_eq!(drawn(&mut row), "   ■  interrupted");

        publish(&row, &mut fixture, wait_until(3_000));
        assert_eq!(drawn(&mut row), "rate limited · retrying in 3s");

        ui.borrow_mut()
            .dispatch(UiAction::Turn(TurnAction::Hold(Some(HeldTurn::NextAfter(
                None,
            )))));
        assert_eq!(drawn(&mut row), "   ■  interrupted");
    }

    #[test]
    fn an_interruption_or_an_error_is_shown_over_a_wait() {
        for (turn, expected) in [
            (TurnSummary::Interrupted, "   ■  interrupted"),
            (TurnSummary::Error("boom".into()), "   ✗  error: boom"),
        ] {
            let (mut row, ui, mut fixture) = over_root(delivering);
            publish(&row, &mut fixture, wait_until(3_000));
            ui.borrow_mut()
                .dispatch(UiAction::Turn(TurnAction::Notice(Some(turn))));

            assert_eq!(drawn(&mut row), expected);
        }
    }
}
