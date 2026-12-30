use super::prompt::{BodyLine, PanelOutcome, PromptOption, PromptPanel, PromptTab, TabState};
use crate::layout::Measure;
use crate::types::UiMsg;
use miso_core::types::{ApprovalNote, BuildContext, NoteError, PlanDecision};
use miso_ui_store::agent::{ItemState, ReviewKey};
use miso_ui_store::ui::{active_theme, keymap};
use miso_ui_store::{AgentStore, Shared, UiStore};
use ratatui::{Frame, layout::Rect};
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::{Event, KeyEvent, NoUserEvent};
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::state::State;

// Display untrusted controls literally. An unterminated OSC would otherwise
// make the terminal sanitizer drop the rest of the approved instruction.
fn visible(text: &str, multiline: bool) -> String {
    let mut rendered = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\n' if multiline => rendered.push(c),
            '\\' => rendered.push_str("\\\\"),
            c if c.is_control() => rendered.extend(c.escape_unicode()),
            _ => rendered.push(c),
        }
    }
    rendered
}

// This layout takes no note.
fn approve(context: BuildContext) -> PlanDecision {
    PlanDecision::Approve {
        context,
        note: None,
    }
}

/// Review the published draft and decide where to implement it or return feedback.
pub struct PlanReviewView {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    panel: PromptPanel<ReviewKey>,
    shown: Option<(ReviewKey, ItemState)>,
}

impl PlanReviewView {
    pub fn new(
        agent: Shared<AgentStore>,
        ui: Shared<UiStore>,
        clock: crate::prompt::Clock,
    ) -> Self {
        let mut panel = PromptPanel::new(ui.borrow().select(active_theme), clock)
            .with_keymap(ui.borrow().select(keymap));
        panel.set_dwell(crate::prompt::HELD_KEY_DWELL);
        panel.set_footers(
            "Enter choose · Esc dismiss",
            "Ctrl-↑/↓ scroll · Enter choose · Esc dismiss",
        );
        Self {
            agent,
            ui,
            panel,
            shown: None,
        }
    }

    // Keep the large body and the panel's wrapped rows until the displayed version changes.
    fn sync(&mut self) {
        self.panel.follow_style(&self.ui);
        let agent = self.agent.borrow();
        let shown = agent.shown_plan_review();
        if self.shown == shown {
            return;
        }
        self.shown = shown;
        let Some((key, state)) = shown else {
            self.panel.clear();
            return;
        };
        let Some(plan) = agent
            .root()
            .and_then(|s| s.plan_review())
            .filter(|plan| plan.review_id == key.review_id)
        else {
            self.panel.clear();
            return;
        };
        let options = ["Build here", "Build with clean context", "Send feedback"]
            .into_iter()
            .map(|label| PromptOption {
                label: label.into(),
                description: None,
            })
            .collect();
        self.panel.set_tabs(
            "Review plan",
            vec![PromptTab {
                key,
                label: "Plan".into(),
                banner: None,
                body: vec![
                    BodyLine::strong(visible(&plan.path, false)),
                    BodyLine::muted(visible(&plan.markdown, true)),
                ],
                required_lines: 2,
                options,
                state: match state {
                    ItemState::Open => TabState::Open,
                    ItemState::Sent => TabState::Sent,
                },
            }],
        );
    }

    fn on_key(&mut self, key: &KeyEvent) {
        let previous = self.shown;
        self.sync();
        let Some((address, state)) = self.shown else {
            return;
        };
        // Sent tabs have no selectable option. Esc can still hide the last
        // displayed review locally when its Agent has gone away.
        if state == ItemState::Sent
            && previous == self.shown
            && key.code == tuirealm::event::Key::Esc
        {
            self.agent
                .borrow_mut()
                .decide_plan(address, PlanDecision::Dismiss);
            return;
        }
        if !self.panel.is_drawn() {
            return;
        }
        let decision = match self.panel.on_key(key) {
            Some(PanelOutcome::Interrupt) => PlanDecision::Dismiss,
            Some(PanelOutcome::Commit { key, option, note }) => match option {
                0 => approve(BuildContext::Keep),
                1 => approve(BuildContext::Clear),
                2 => match self.panel.is_editing().then(|| ApprovalNote::parse(&note)) {
                    Some(Ok(feedback)) => PlanDecision::Revise(feedback),
                    refused => {
                        let error = refused.and_then(Result::err).map(|error| match error {
                            NoteError::Empty => "Enter feedback before sending.".into(),
                            NoteError::TooLong => error.to_string(),
                        });
                        self.panel.set_editor(Some("Feedback".into()), error);
                        self.panel.open_editor(key, option, note);
                        return;
                    }
                },
                _ => return,
            },
            None => return,
        };
        self.agent.borrow_mut().decide_plan(address, decision);
    }
}

impl Measure for PlanReviewView {
    fn desired_height(&mut self, width: u16) -> u16 {
        self.sync();
        self.panel.desired_height(width)
    }
}

impl Component for PlanReviewView {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        self.sync();
        self.panel.view(frame, area);
    }

    fn query<'a>(&'a self, _attr: Attribute) -> Option<QueryResult<'a>> {
        None
    }

    fn attr(&mut self, attr: Attribute, value: AttrValue) {
        if let Some(key) = self.panel.selected() {
            self.panel.follow_focus(key, attr, &value);
        }
    }

    fn state(&self) -> State {
        State::None
    }

    fn perform(&mut self, cmd: Cmd) -> CmdResult {
        CmdResult::Invalid(cmd)
    }
}

impl AppComponent<UiMsg, NoUserEvent> for PlanReviewView {
    fn on(&mut self, event: &Event<NoUserEvent>) -> Option<UiMsg> {
        if crate::footer_selection::dismiss(&self.ui, event) {
            return None;
        }
        let key = event.as_keyboard()?;
        self.on_key(key);
        None
    }
}

#[cfg(test)]
mod tests;
