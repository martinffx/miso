//! The Project Servers Prompt: asks whether to start the MCP servers a repo's `.mcp.json` defines,
//! drawn by the shared [`PromptPanel`].
//!
//! The Daemon sends what the file would start, with its hash. Enter sends `Setting::ProjectServers`
//! with that hash, never one computed here. Esc saves nothing, so Miso asks again in the next
//! Session. An answer leaves the prompt open until the published summary shows an answer
//! (`steps::apply` closes it, whoever answered), so a failed save is still on screen and can be
//! sent again. The Agent starts or stops the servers when it follows the saved answer.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::prompt::{
    BodyLine, Clock, HELD_KEY_DWELL, PanelOutcome, PromptOption, PromptPanel, PromptTab, TabState,
};
use super::trust_prompt;
use crate::layout::Measure;
use crate::types::UiMsg;
use miso_core::config::{
    FileHash, ProjectServerDecision, ProjectServersSummary, ServerAnswer, Setting, SettingKey,
};
use miso_ui_components::mcp_servers::{quoted, server_lines};
use miso_ui_store::agent::project_servers;
use miso_ui_store::ui::{UiAction, active_theme, project_servers_opens};
use miso_ui_store::{AgentStore, Shared, UiStore};
use ratatui::{Frame, layout::Rect};
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::{Event, KeyEvent, NoUserEvent};
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::state::State;

const FOOTER: &str = "↑/↓ choose · Enter save · Esc ask again next Session";
/// Once the answer is sent, Esc only closes: the answer is saved all the same.
const FOOTER_SAVING: &str = "↑/↓ choose · Enter save · Esc close";
pub(super) const START: &str = "Start servers";
pub(super) const DONT_START: &str = "Don't start";
pub(super) const WHEN_STARTED: &str =
    "Start servers starts them now, or when the running turn ends.";
const SAVING: &str = "Saving…";

/// A failed save, as the Session publishes it.
type SaveError = Arc<(SettingKey, String)>;

/// How the save of the answer sent went, until the next answer.
enum Attempt {
    /// Sent; `before` is the save error published when it was sent, so only a different one is
    /// this save's.
    Sent {
        decision: ProjectServerDecision,
        before: Option<SaveError>,
    },
    /// The published config shows the answer, so a later failure is another save's. The prompt
    /// closes once the published summary shows it too.
    Saved,
    /// Failed with this message, kept whatever the config publishes later: another Session's save
    /// clears the config's error, and that does not save this answer.
    Failed(String),
}

/// What the tab was last built from, so an unchanged view rebuilds nothing.
#[derive(PartialEq)]
struct Shown {
    summary: Option<Arc<ProjectServersSummary>>,
    banner: Option<String>,
}

/// What the user must have read before the servers of `root`'s `.mcp.json` may start: the question,
/// the warning, and every line of every server. All of them are required lines.
pub(super) fn question(root: &Path, summary: &ProjectServersSummary) -> Vec<BodyLine> {
    let mut lines = vec![
        BodyLine::strong("Start this folder's MCP servers?"),
        BodyLine::strong(quoted(&root.display().to_string())).hanging(),
        BodyLine::strong(
            "They run as you, outside the sandbox, with your full access. \
             What follows is from .mcp.json; \
             the values of env and headers are not shown and can change what runs.",
        ),
    ];
    for server in &summary.servers {
        let shown = server_lines(server).into_iter();
        lines.extend(shown.map(|line| BodyLine::strong(line).hanging()));
    }
    lines
}

/// Saves `answer` for the version of the file the user was shown, `hash`, and says whether it
/// reached the Agent. A root that cannot have an answer sends nothing.
pub(super) fn send_answer(
    agent: &Shared<AgentStore>,
    root: &Path,
    home: Option<&Path>,
    hash: FileHash,
    answer: ServerAnswer,
) -> bool {
    let standing = trust_prompt::standing(&agent.borrow(), root, home);
    let Some(key) = standing.key().cloned() else {
        return false;
    };
    let decision = ProjectServerDecision { answer, hash };
    agent
        .borrow_mut()
        .set_setting(Setting::ProjectServers(key, decision))
}

pub struct ProjectServersPrompt {
    panel: PromptPanel<()>,
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    /// The canonical Workspace Root and HOME, as the Daemon derives its own standing from them.
    root: PathBuf,
    home: Option<PathBuf>,
    /// How many openings from closed it has started afresh for.
    opens_seen: u64,
    sent: Option<Attempt>,
    shown: Option<Shown>,
}

impl ProjectServersPrompt {
    /// The prompt, closed: it is mounted once and starts afresh each time the UI Store opens it.
    pub fn new(
        agent: Shared<AgentStore>,
        ui: Shared<UiStore>,
        root: PathBuf,
        home: Option<PathBuf>,
        clock: Clock,
    ) -> Self {
        let theme = ui.borrow().select(active_theme);
        let mut panel = PromptPanel::new(theme, clock).staying_on_commit();
        panel.set_dwell(HELD_KEY_DWELL);
        Self {
            panel,
            agent,
            ui,
            root,
            home,
            opens_seen: 0,
            sent: None,
            shown: None,
        }
    }

    fn save_error(&self) -> Option<SaveError> {
        self.agent
            .borrow()
            .select(|session| session.live().config().cloned())
            .flatten()
            .and_then(|config| config.save_error.clone())
    }

    /// Keeps how the answer's save went once published, so what other Sessions save later changes
    /// nothing: a success clears the config's error, and a failure sets it for every Session.
    fn follow_save(&mut self) {
        if let Some(outcome) = self.outcome() {
            self.sent = Some(outcome);
        }
    }

    /// The decision for this root in the Saved Defaults the Session publishes.
    fn saved_decision(&self) -> Option<ProjectServerDecision> {
        let agent = self.agent.borrow();
        let standing = trust_prompt::standing(&agent, &self.root, self.home.as_deref());
        let config = agent
            .select(|session| session.live().config().cloned())
            .flatten()?;
        config.saved.project_servers.get(standing.key()?).copied()
    }

    /// How the save of the answer sent went, once the published config says.
    // ponytail: another Session's failure that lands before this save's outcome is taken for ours,
    // as both prompts' settings share a key; an id on the save's outcome would tell them apart.
    fn outcome(&self) -> Option<Attempt> {
        let Some(Attempt::Sent { decision, before }) = &self.sent else {
            return None;
        };
        if self.saved_decision() == Some(*decision) {
            return Some(Attempt::Saved);
        }
        let error = self.save_error()?;
        let fresh = before.as_ref().is_none_or(|old| !Arc::ptr_eq(old, &error));
        (fresh && error.0 == SettingKey::ProjectTrust).then(|| Attempt::Failed(error.1.clone()))
    }

    /// What the banner says: a save of this answer that failed, else where the answer stands.
    fn banner(&self) -> Option<String> {
        Some(match self.sent.as_ref()? {
            Attempt::Sent { .. } | Attempt::Saved => SAVING.to_owned(),
            Attempt::Failed(message) => format!("Not saved: {message}"),
        })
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
        let view = {
            let summary = project_servers(&self.agent.borrow());
            self.follow_save();
            Shown {
                summary,
                banner: self.banner(),
            }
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
        let mut body = question(&self.root, summary);
        let required_lines = body.len();
        body.push(BodyLine::muted(WHEN_STARTED));
        let (footer, asks_again) = if view.banner.as_deref() == Some(SAVING) {
            (FOOTER_SAVING, "A change to .mcp.json asks again.")
        } else {
            (
                FOOTER,
                "A change to .mcp.json asks again. Esc saves nothing, so Miso asks again in the next Session.",
            )
        };
        body.push(BodyLine::muted(asks_again));
        let options = [START, DONT_START]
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
        self.panel.set_footer(footer);
        self.panel.set_tabs("Servers", vec![tab]);
    }

    pub(crate) fn on_key(&mut self, key: &KeyEvent) {
        self.sync();
        match self.panel.on_key(key) {
            Some(PanelOutcome::Commit { option, .. }) => self.answer(option),
            Some(PanelOutcome::Interrupt) => {
                self.ui.borrow_mut().dispatch(UiAction::CloseProjectServers)
            }
            None => {}
        }
    }

    /// Saves the choice with the hash of the file the user was shown. The prompt stays until the
    /// published summary shows the answer, or the save fails.
    fn answer(&mut self, option: usize) {
        let Some(summary) = project_servers(&self.agent.borrow()) else {
            return;
        };
        let answer = if option == 0 {
            ServerAnswer::Approved
        } else {
            ServerAnswer::Declined
        };
        let before = self.save_error();
        let home = self.home.as_deref();
        if send_answer(&self.agent, &self.root, home, summary.hash, answer) {
            let decision = ProjectServerDecision {
                answer,
                hash: summary.hash,
            };
            self.sent = Some(Attempt::Sent { decision, before });
            self.sync();
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_dwell(&mut self, dwell: std::time::Duration) {
        self.panel.set_dwell(dwell);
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

impl AppComponent<UiMsg, NoUserEvent> for ProjectServersPrompt {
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
