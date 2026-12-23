//! The Transcript Component: a Viewed Subagent's whole Session, the prompt as its first message,
//! over the area it is given.

use crate::ui::component::Memo;
use crate::ui::realm::types::UiMsg;
use crate::ui::store::agent::{SubmissionSource, awaiting, child};
use crate::ui::store::screen::{Keys, current};
use crate::ui::store::turn::SessionTurns;
use crate::ui::store::ui::{
    UiAction, inspected, phase, terminal_size, theme, transcript_position, verbosity,
};
use crate::ui::store::{AgentStore, Shared, UiStore};
use crate::ui::views::agent_header::{TickReprojectionMemo, session_needs_tick_reprojection};
use crate::ui::views::transcript::cache::{TranscriptCache, TranscriptProps};
use crate::ui::views::transcript::position::Position;
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::{Event, Key, NoUserEvent};
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::ratatui::widgets::Paragraph;
use tuirealm::state::State;
use uuid::Uuid;

/// Rows PgUp and PgDn move.
const PAGE: isize = 10;

/// It selects its props in its draw and reads its Position from the UI Store's transcript slice.
/// It never has the keys: the Composer does, and the Application hands it the keys that scroll the
/// transcript, PgUp and PgDn, and Enter, which follows the output once a message to the viewed
/// child is sent. Home and End are the Composer's, so they never reach it.
pub(crate) struct Transcript {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    cache: TranscriptCache,
    /// Whether the viewed child has a running reasoning item, scanned once per turns vector.
    needs_tick: TickReprojectionMemo,
    /// What the last draw showed, or `None` when it showed no transcript.
    drawn: Option<Drawn>,
}

#[derive(Clone, Copy)]
struct Drawn {
    child: Uuid,
    height: u16,
    /// The held Position the draw showed to the end, which the next Tick turns into `Latest`.
    reached_end: Option<Position>,
}

impl Transcript {
    pub fn new(agent: Shared<AgentStore>, ui: Shared<UiStore>) -> Self {
        Self {
            agent,
            ui,
            cache: TranscriptCache::default(),
            needs_tick: Memo::new(),
            drawn: None,
        }
    }

    fn position(&self) -> Position {
        self.ui.borrow().select(transcript_position)
    }

    fn read_from(&self, position: Position) {
        self.ui.borrow_mut().dispatch(UiAction::ReadFrom(position));
    }

    /// Moves `rows` rows through what the last draw showed. Before the first draw of a view, and
    /// after the viewed child changed, there is nothing to move through.
    fn scroll(&self, rows: isize) {
        let viewed = self.ui.borrow().select(inspected);
        let drawn = self.drawn.filter(|drawn| Some(drawn.child) == viewed);
        if let (Some(drawn), Some(layout)) = (drawn, self.cache.laid_out()) {
            self.read_from(layout.scroll(self.position(), drawn.height, rows));
        }
    }

    /// Whether the Composer has the keys, so a key that reaches the Transcript too is its own: a
    /// prompt or a Modal that has them owns PgUp and PgDn itself.
    fn composer_has_keys(&self) -> bool {
        let agent = self.agent.borrow();
        self.ui.borrow().select(|ui| current(&agent, ui).keys) == Keys::Composer
    }

    /// Whether a message to the viewed child was just sent and awaits its answer.
    fn sent_to_viewed(&self) -> bool {
        let Some(viewed) = self.ui.borrow().select(inspected) else {
            return false;
        };
        awaiting(self.agent.borrow().state()).is_some_and(|awaiting| {
            matches!(
                awaiting.source,
                SubmissionSource::Composer { agent: Some(to), .. } if to == viewed
            )
        })
    }
}

/// Selector: the props for the child `viewed`, or `None` when the root does not list it. The tick
/// is passed only while it animates something, so idle ticks change nothing.
fn transcript_props(
    agent: &Shared<AgentStore>,
    ui: &Shared<UiStore>,
    viewed: Uuid,
    needs_tick: &mut TickReprojectionMemo,
) -> Option<TranscriptProps> {
    let (phase, (width, _), theme, verbosity) = {
        let ui = ui.borrow();
        (
            ui.select(phase),
            ui.select(terminal_size),
            ui.select(theme),
            ui.select(verbosity),
        )
    };
    let agent = agent.borrow();
    let view = child(agent.state(), viewed)?;
    let session = view.session();
    let animates = view.outcome().is_none()
        && *needs_tick.get(SessionTurns::of(session), |_| {
            session_needs_tick_reprojection(session)
        });
    Some(TranscriptProps {
        session: session.clone(),
        theme,
        width,
        thinking_tick: if animates { phase } else { 0 },
        verbosity,
        // A Subagent's running shell shows no timer.
        clock_secs: None,
    })
}

impl Component for Transcript {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        self.drawn = None;
        // Given no area while no child is viewed.
        if area.height == 0 {
            return;
        }
        let Some(viewed) = self.ui.borrow().select(inspected) else {
            return;
        };
        let Some(props) = transcript_props(&self.agent, &self.ui, viewed, &mut self.needs_tick)
        else {
            return;
        };
        let position = self.position();
        let layout = self.cache.lay_out(props);
        frame.render_widget(Paragraph::new(layout.rows(position, area.height)), area);
        let held = position != Position::Latest;
        self.drawn = Some(Drawn {
            child: viewed,
            height: area.height,
            reached_end: (held && !layout.more_below(position, area.height)).then_some(position),
        });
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

impl AppComponent<UiMsg, NoUserEvent> for Transcript {
    fn on(&mut self, ev: &Event<NoUserEvent>) -> Option<UiMsg> {
        match ev {
            // A key since that draw moved the Position, which the Tick then leaves alone.
            Event::Tick => {
                let reached_end = self.drawn.and_then(|drawn| drawn.reached_end);
                if reached_end == Some(self.position()) {
                    self.read_from(Position::Latest);
                }
            }
            Event::Keyboard(key) if self.composer_has_keys() => match key.code {
                Key::Enter if self.sent_to_viewed() => self.read_from(Position::Latest),
                Key::PageUp => self.scroll(-PAGE),
                Key::PageDown => self.scroll(PAGE),
                _ => {}
            },
            _ => {}
        }
        None
    }
}

#[cfg(test)]
mod tests;
