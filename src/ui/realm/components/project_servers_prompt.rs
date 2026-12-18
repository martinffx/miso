//! The Project Servers Prompt: asks whether to start the MCP servers a repo's `.mcp.json` defines,
//! drawn by the shared [`PromptPanel`].
//!
//! The Daemon sends what the file would start, with its hash. Enter sends `Setting::ProjectServers`
//! with that hash, never one computed here. Esc saves nothing, so Miso asks again in the next
//! Session. Approving in a Session with no turns starts a fresh Session, as `/clear` does, once
//! the save is published (`steps::project_servers_answered`); declining only closes.

use std::path::PathBuf;
use std::sync::Arc;

use super::prompt::{
    BodyLine, Clock, PanelOutcome, PromptOption, PromptPanel, PromptTab, TabState,
};
use super::trust_prompt;
use crate::agent::types::McpStatus;
use crate::config::{
    DirectoryTrust, ProjectServerDecision, ProjectServerSummary, ProjectServersSummary,
    ServerAnswer, ServerTarget, Setting, SettingKey, TrustStanding,
};
use crate::ui::realm::layout::Measure;
use crate::ui::realm::types::UiMsg;
use crate::ui::store::agent::composer_free;
use crate::ui::store::ui::{UiAction, active_theme, project_servers_opens};
use crate::ui::store::{AgentStore, Shared, UiStore};
use crate::ui::views::text::one_line;
use ratatui::{Frame, layout::Rect};
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::{Event, KeyEvent, NoUserEvent};
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::state::State;

const FOOTER: &str = "↑/↓ choose · Enter save · Esc ask again next Session";
const SAVED: &str = "Saved. The servers start from the next Session (/clear or restart).";
const CONNECTING: &str =
    "Answer saved once the servers finish connecting. A new Session will follow.";

/// A failed save, as the Session publishes it.
type SaveError = Arc<(SettingKey, String)>;

/// An approval sent, and the save error published when it was sent: only a different one is this
/// save's. `fresh` says a new Session follows the publish; otherwise it applies from the next one.
struct Sent {
    before: Option<SaveError>,
    fresh: bool,
}

/// What the tab was last built from, so an unchanged view rebuilds nothing.
#[derive(PartialEq)]
struct Shown {
    summary: Option<Arc<ProjectServersSummary>>,
    banner: Option<String>,
}

pub(crate) struct ProjectServersPrompt {
    panel: PromptPanel<()>,
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    /// The canonical Workspace Root and HOME, as the Daemon derives its own standing from them.
    root: PathBuf,
    home: Option<PathBuf>,
    /// How many openings from closed it has started afresh for.
    opens_seen: u64,
    sent: Option<Sent>,
    shown: Option<Shown>,
}

impl ProjectServersPrompt {
    /// The prompt, closed: it is mounted once and starts afresh each time the UI Store opens it.
    pub(crate) fn new(
        agent: Shared<AgentStore>,
        ui: Shared<UiStore>,
        root: PathBuf,
        home: Option<PathBuf>,
        clock: Clock,
    ) -> Self {
        let theme = ui.borrow().select(active_theme);
        Self {
            panel: PromptPanel::new(theme, clock).staying_on_commit(),
            agent,
            ui,
            root,
            home,
            opens_seen: 0,
            sent: None,
            shown: None,
        }
    }

    fn summary(&self) -> Option<Arc<ProjectServersSummary>> {
        self.agent
            .borrow()
            .select(|session| session.live().project_servers().cloned())
            .flatten()
    }

    fn connecting(&self) -> bool {
        self.agent
            .borrow()
            .select(|session| {
                session.live().mcp().is_some_and(|state| {
                    state
                        .servers
                        .iter()
                        .any(|server| server.status == McpStatus::Connecting)
                })
            })
            .unwrap_or(false)
    }

    fn save_error(&self) -> Option<SaveError> {
        self.agent
            .borrow()
            .select(|session| session.live().config().cloned())
            .flatten()
            .and_then(|config| config.save_error.clone())
    }

    /// What the banner says: a save of this answer that failed, else where the answer stands.
    fn banner(&self) -> Option<String> {
        let sent = self.sent.as_ref()?;
        let failed = self.save_error().filter(|error| {
            error.0 == SettingKey::ProjectTrust
                && sent
                    .before
                    .as_ref()
                    .is_none_or(|old| !Arc::ptr_eq(old, error))
        });
        match (failed, sent.fresh) {
            (Some(error), _) => Some(format!("Not saved: {}", error.1)),
            (None, false) => Some(SAVED.to_owned()),
            (None, true) => self.connecting().then(|| CONNECTING.to_owned()),
        }
    }

    fn standing(&self) -> TrustStanding {
        trust_prompt::standing(&self.agent.borrow(), &self.root, self.home.as_deref())
    }

    /// Follows the stores: the theme, a new opening, and what the tab shows.
    fn sync(&mut self) {
        let active = self.ui.borrow().select(active_theme);
        self.panel.follow_theme(active);
        let opens = self.ui.borrow().select(project_servers_opens);
        if opens != self.opens_seen {
            self.opens_seen = opens;
            self.sent = None;
            self.shown = None;
            self.panel.clear();
        }
        let view = Shown {
            summary: self.summary(),
            banner: self.banner(),
        };
        if self.shown.as_ref() != Some(&view) {
            self.rebuild(&view);
            self.shown = Some(view);
        }
    }

    fn rebuild(&mut self, view: &Shown) {
        let Some(summary) = &view.summary else {
            self.panel.set_tabs("Servers", Vec::new());
            return;
        };
        let mut body = vec![
            BodyLine::strong("Start this folder's MCP servers?"),
            BodyLine::strong(one_line(&self.root.display().to_string())),
            BodyLine::strong(
                "They run as you, outside the sandbox, with your full access. \
                 What follows is the text of .mcp.json.",
            ),
        ];
        for server in &summary.servers {
            body.extend(server_lines(server));
        }
        let required_lines = body.len();
        body.push(BodyLine::muted(
            "A change to .mcp.json asks again. Esc saves nothing, so Miso asks again in the next Session.",
        ));
        let options = ["Start servers", "Don't start"]
            .map(|label| PromptOption {
                label: label.into(),
                description: None,
            })
            .to_vec();
        let tab = PromptTab {
            key: (),
            label: "Servers".into(),
            banner: view.banner.clone(),
            body,
            required_lines,
            options,
            state: TabState::Open,
        };
        self.panel.set_footer(FOOTER);
        self.panel.set_tabs("Servers", vec![tab]);
    }

    pub(crate) fn on_key(&mut self, key: &KeyEvent) {
        // Said "don't trust" in this Session, which could not start fresh: nothing to ask.
        if matches!(
            self.standing(),
            TrustStanding::Decided(_, DirectoryTrust::Untrusted)
        ) {
            self.ui.borrow_mut().dispatch(UiAction::CloseProjectServers);
            return;
        }
        self.sync();
        match self.panel.on_key(key) {
            Some(PanelOutcome::Commit { option, .. }) => self.answer(option),
            Some(PanelOutcome::Interrupt) => {
                self.ui.borrow_mut().dispatch(UiAction::CloseProjectServers)
            }
            None => {}
        }
    }

    /// Saves the choice with the hash of the file the user was shown. Declining closes. Approving
    /// with no turns yet waits for the published save and then starts a fresh Session
    /// (`steps::project_servers_answered`); otherwise the prompt stays to say it applies from the
    /// next Session.
    fn answer(&mut self, option: usize) {
        let (Some(summary), Some(key)) = (self.summary(), self.standing().key().cloned()) else {
            return;
        };
        let answer = if option == 0 {
            ServerAnswer::Approved
        } else {
            ServerAnswer::Declined
        };
        let decision = ProjectServerDecision {
            answer,
            hash: summary.hash,
        };
        let before = self.save_error();
        if !self
            .agent
            .borrow_mut()
            .set_setting(Setting::ProjectServers(key.clone(), decision))
        {
            return;
        }
        if answer == ServerAnswer::Declined {
            self.ui.borrow_mut().dispatch(UiAction::CloseProjectServers);
            return;
        }
        let fresh = {
            let agent = self.agent.borrow();
            composer_free(agent.state())
                && agent
                    .select(|session| session.turns().is_empty())
                    .unwrap_or(false)
        };
        self.sent = Some(Sent { before, fresh });
        if fresh {
            self.ui
                .borrow_mut()
                .dispatch(UiAction::AwaitProjectServers(key, decision));
        } else {
            self.sync();
        }
    }

    #[cfg(test)]
    pub(crate) fn set_dwell(&mut self, dwell: std::time::Duration) {
        self.panel.set_dwell(dwell);
    }

    #[cfg(test)]
    pub(crate) fn without_dwell(mut self) -> Self {
        self.set_dwell(std::time::Duration::ZERO);
        self
    }
}

/// The lines that say what one server would run. All of it is repo text, so each part is cleaned
/// and kept on one line, and a word with a space or a quote is quoted so the words stay apart.
fn server_lines(server: &ProjectServerSummary) -> Vec<BodyLine> {
    let (what, sets) = match &server.target {
        ServerTarget::Command { command, args } => (
            std::iter::once(command)
                .chain(args)
                .map(|word| quoted(&one_line(word)))
                .collect::<Vec<_>>()
                .join(" "),
            "env",
        ),
        ServerTarget::Url(url) => (one_line(url), "headers"),
    };
    let names = |names: &[String]| {
        names
            .iter()
            .map(|name| one_line(name))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut lines = vec![BodyLine::strong(format!(
        "{}: {what}",
        one_line(server.name.as_str())
    ))];
    if !server.variables.is_empty() {
        lines.push(BodyLine::strong(format!(
            "  reads: {}",
            names(&server.variables)
        )));
    }
    if !server.entries.is_empty() {
        lines.push(BodyLine::strong(format!(
            "  sets {sets}: {}",
            names(&server.entries)
        )));
    }
    lines
}

fn quoted(word: &str) -> String {
    if word.is_empty() || word.contains(|c: char| c.is_whitespace() || c == '"' || c == '\\') {
        format!("{word:?}")
    } else {
        word.to_owned()
    }
}

impl Measure for ProjectServersPrompt {
    /// A prompt opened since the last call is rebuilt first, so the frame it opens in measures
    /// the fresh panel.
    fn desired_height(&mut self, width: u16) -> u16 {
        self.sync();
        self.panel.desired_height(width)
    }
}

impl Component for ProjectServersPrompt {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        self.sync();
        self.panel.view(frame, area);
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

impl AppComponent<UiMsg, NoUserEvent> for ProjectServersPrompt {
    fn on(&mut self, event: &Event<NoUserEvent>) -> Option<UiMsg> {
        let key = event.as_keyboard()?;
        self.on_key(key);
        None
    }
}

#[cfg(test)]
mod tests;
