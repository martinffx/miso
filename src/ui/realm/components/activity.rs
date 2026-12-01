//! The Activity Row Component: one line saying what the UI is busy with, or why it stopped.

use crate::ui::component::Memo;
use crate::ui::realm::layout::{ACTIVITY_HEIGHT, Measure};
use crate::ui::realm::types::UiMsg;
use crate::ui::store::agent::{agent_error, agent_gone, awaiting};
use crate::ui::store::turn::TurnSummary;
use crate::ui::store::turn::{SessionTurnMemo, shown_turn};
use crate::ui::store::{AgentStore, Shared, UiStore};
use crate::ui::views::ActivityProps;
use crate::ui::views::text::SafeText;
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
    let (shown, hold) = ui.borrow().select(|state| {
        (
            shown_turn(&agent.borrow(), &state.turn, &mut memo.borrow_mut()),
            state.turn.hold.is_some(),
        )
    });
    let tick = ui.borrow().select(|state| state.phase);
    let awaiting = awaiting(agent.borrow().state()).is_some();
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
    ActivityProps::new(turn, interrupted, gone, shown.materializing, awaiting, tick)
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

impl Component for ActivityRow {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        let text = self.current_text();
        frame.render_widget(Paragraph::new(&*text), area);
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
    use crate::ui::realm::types::SubmissionSource;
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
    fn an_unchanged_frame_reuses_the_text_and_a_spinner_tick_rebuilds_it() {
        let ui = Shared::new(UiStore::default());
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let agent = Shared::new(AgentStore::detached().with_sink(tx));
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
            ui.borrow_mut().dispatch(UiAction::Phase(tick));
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
}
