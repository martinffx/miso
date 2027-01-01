//! The Update Prompt: asks whether to install a newer release, drawn by the shared
//! [`PromptPanel`]. Nothing is downloaded before the answer.
//!
//! Enter sends the answer and closes it; Esc closes it and sends nothing, so the next launch asks
//! again. The frame step that opens it (`steps::update_prompt`) also closes it once the
//! Self-Update has moved on.

use super::prompt::{
    BodyLine, Clock, HELD_KEY_DWELL, PanelOutcome, PromptOption, PromptPanel, PromptTab, TabState,
};
use crate::layout::Measure;
use crate::types::UiMsg;
use miso_core::config::{SelfUpdateSetting, Setting};
use miso_ui_store::agent::remote::SelfUpdateParams;
use miso_ui_store::ui::{UiAction, active_theme, update_offered, update_opens};
use miso_ui_store::{AgentStore, Shared, UiStore};
use ratatui::{Frame, layout::Rect};
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::{Event, KeyEvent, NoUserEvent};
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::state::State;

const OPTIONS: [&str; 3] = ["Update", "Always update automatically", "Skip this version"];
const FOOTER: &str = "Enter confirm · Esc later";

pub struct UpdatePrompt {
    panel: PromptPanel<()>,
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    /// How many openings it has started afresh for.
    opens_seen: u64,
}

impl UpdatePrompt {
    /// The prompt, closed: it is mounted once and starts afresh each time the UI Store opens it.
    pub fn new(agent: Shared<AgentStore>, ui: Shared<UiStore>, clock: Clock) -> Self {
        let theme = ui.borrow().select(active_theme);
        let mut panel = PromptPanel::new(theme, clock).staying_on_commit();
        // It can open while the user types, and Enter starts a download.
        panel.set_dwell(HELD_KEY_DWELL);
        panel.set_footer(FOOTER);
        Self {
            panel,
            agent,
            ui,
            opens_seen: 0,
        }
    }

    /// Follows the stores: the theme and a new opening.
    fn sync(&mut self) {
        self.panel.follow_style(&self.ui);
        let opens = self.ui.borrow().select(update_opens);
        if opens == self.opens_seen {
            return;
        }
        let Some(version) = self.ui.borrow().select(update_offered) else {
            return;
        };
        self.opens_seen = opens;
        self.panel.clear();
        let options = OPTIONS
            .map(|label| PromptOption {
                label: label.into(),
                description: None,
            })
            .to_vec();
        let tab = PromptTab {
            key: (),
            label: "Release".into(),
            banner: None,
            body: vec![BodyLine::strong(format!("miso {version} is available."))],
            required_lines: 1,
            options,
            state: TabState::Open,
        };
        self.panel.set_tabs("Update", vec![tab]);
    }

    pub(crate) fn on_key(&mut self, key: &KeyEvent) {
        self.sync();
        match self.panel.on_key(key) {
            Some(PanelOutcome::Commit { option, .. }) => self.answer(option),
            Some(PanelOutcome::Interrupt) => self.close(),
            None => {}
        }
    }

    /// Sends the choice, in the order of [`OPTIONS`]. The prompt stays when nothing could be
    /// sent.
    fn answer(&mut self, option: usize) {
        let Some(version) = self.ui.borrow().select(update_offered) else {
            return;
        };
        let sent = {
            let mut agent = self.agent.borrow_mut();
            match option {
                0 => agent.send_self_update(SelfUpdateParams::Install),
                1 => {
                    agent.set_setting(Setting::SelfUpdate(SelfUpdateSetting::Auto))
                        && agent.send_self_update(SelfUpdateParams::Install)
                }
                _ => agent.send_self_update(SelfUpdateParams::Skip { version }),
            }
        };
        if sent {
            self.close();
        }
    }

    fn close(&self) {
        self.ui.borrow_mut().dispatch(UiAction::CloseUpdate);
    }
}

impl Measure for UpdatePrompt {
    /// A prompt opened since the last call is built first, so the frame it opens in measures it.
    fn desired_height(&mut self, width: u16) -> u16 {
        self.sync();
        self.panel.desired_height(width)
    }
}

impl Component for UpdatePrompt {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        self.sync();
        self.panel.view(frame, area);
    }

    fn query<'a>(&'a self, _attr: Attribute) -> Option<QueryResult<'a>> {
        None
    }

    fn attr(&mut self, attr: Attribute, value: AttrValue) {
        self.panel.follow_focus((), attr, &value);
    }

    fn state(&self) -> State {
        State::None
    }

    fn perform(&mut self, cmd: Cmd) -> CmdResult {
        CmdResult::Invalid(cmd)
    }
}

impl AppComponent<UiMsg, NoUserEvent> for UpdatePrompt {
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
