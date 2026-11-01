//! The Activity Row Component: one line saying what the UI is busy with, or why it stopped.

use crate::ui::component::Memo;
use crate::ui::realm::text::SafeText;
use crate::ui::realm::types::{AppEvent, TurnSummary, UiMsg};
use crate::ui::store::agent::agent_error;
use crate::ui::store::ui::{ActivityFacts, activity_facts};
use crate::ui::store::{AgentStore, Shared, UiStore};
use crate::ui::views::ActivityProps;
use ratatui::widgets::Paragraph;
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::Event;
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::state::State;

/// Selector: the Activity Row's props from the Agent Store's error and the activity facts.
pub(crate) fn activity_props(agent: &Shared<AgentStore>, facts: &ActivityFacts) -> ActivityProps {
    // The Agent being gone is shown over the turn, as a failure.
    let turn = match agent_error(agent.borrow().state()) {
        Some(error) => TurnSummary::Error(error.to_string()),
        None => facts.turn.clone(),
    };
    // A failure is shown over an interruption.
    let interrupted = facts.hold && !matches!(turn, TurnSummary::Error(_));
    ActivityProps::new(
        turn,
        interrupted,
        facts.disconnected,
        facts.materializing,
        facts.awaiting,
        facts.tick,
    )
}

/// The Activity Row: selects its props from the stores in its draw and keeps its text in a
/// `Memo`, so it is rebuilt only when the props change.
pub(crate) struct ActivityRow {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    text: Memo<ActivityProps, String>,
    /// How many times the text was built.
    #[cfg(test)]
    builds: usize,
}

impl ActivityRow {
    pub fn new(agent: Shared<AgentStore>, ui: Shared<UiStore>) -> Self {
        Self {
            agent,
            ui,
            text: Memo::new(),
            #[cfg(test)]
            builds: 0,
        }
    }

    #[cfg(test)]
    pub fn builds(&self) -> usize {
        self.builds
    }
}

impl Component for ActivityRow {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        let facts = self.ui.borrow().select(activity_facts);
        let props = activity_props(&self.agent, &facts);
        #[cfg(test)]
        let builds = &mut self.builds;
        let text = self.text.get(props, |props| {
            #[cfg(test)]
            {
                *builds += 1;
            }
            SafeText::from_raw(&props.text()).into_string()
        });
        frame.render_widget(Paragraph::new(text.as_str()), area);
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

impl AppComponent<UiMsg, AppEvent> for ActivityRow {
    fn on(&mut self, _ev: &Event<AppEvent>) -> Option<UiMsg> {
        None
    }
}
