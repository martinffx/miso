//! The Trust Prompt: asks whether the Workspace Root is trusted with a writable Sandbox, drawn by
//! the shared [`PromptPanel`].
//!
//! It derives the folder's [`TrustStanding`] from the root and HOME it was given and the Saved
//! Defaults the Session publishes, so the key it saves is the one the Daemon reads. Enter sends
//! `Setting::ProjectTrust`; Esc closes without saving. An answer in a Session with no turns starts
//! a fresh Session, as `/clear` does, once the save is published, so it applies at once. The Agent
//! starts or stops the approved servers of the folder's `.mcp.json` when it follows the saved answer,
//! without a fresh Session.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::prompt::{
    BodyLine, Clock, HELD_KEY_DWELL, PanelOutcome, PromptOption, PromptPanel, PromptTab, TabState,
};
use crate::layout::Measure;
use crate::types::UiMsg;
use miso_client::SandboxStatus;
use miso_core::config::{DirectoryTrust, Projects, Setting, SettingKey, TrustStanding};
use miso_ui_components::banner::UNTRUSTABLE_NOTE;
use miso_ui_components::mcp_servers::quoted;
use miso_ui_store::agent::composer_free;
use miso_ui_store::ui::{UiAction, active_theme, trust_opens};
use miso_ui_store::{AgentStore, Shared, UiStore};
use ratatui::{Frame, layout::Rect};
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::{Event, KeyEvent, NoUserEvent};
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::state::State;

const FOOTER_CHOOSE: &str = "↑/↓ choose · Enter save · Esc close";
const FOOTER_CLOSE: &str = "Esc close";
const NO_SANDBOX: &str = "No sandbox is active, so it has no effect on shell commands yet.";
/// As [`UNTRUSTABLE_NOTE`], without what holds only in a Sandbox.
const NEVER_TRUSTED: &str = "Home directory (and its parents) is never trusted.";
const SAVED: &str = "Saved.";

/// Whether a Sandbox contains Shell Calls, so Directory Trust has an effect.
pub fn sandbox_active(sandbox: &SandboxStatus) -> bool {
    matches!(sandbox, SandboxStatus::On(_))
}

/// The standing of `root` under the Saved Defaults the Agent Store's Session publishes.
pub fn standing(agent: &AgentStore, root: &Path, home: Option<&Path>) -> TrustStanding {
    let config = agent
        .select(|session| session.live().config().cloned())
        .flatten();
    match config {
        Some(config) => TrustStanding::of(root, home, &config.saved.projects),
        None => TrustStanding::of(root, home, &Projects::new()),
    }
}

/// Whether Miso asks at startup: the folder has no decision and a Sandbox is active.
pub fn asks_at_startup(standing: &TrustStanding, sandbox: &SandboxStatus) -> bool {
    matches!(standing, TrustStanding::Undecided(_)) && sandbox_active(sandbox)
}

/// A failed save, as the Session publishes it.
type SaveError = Arc<(SettingKey, String)>;

/// Where the answer stands.
enum Answer {
    /// Not answered since the prompt opened.
    None,
    /// Sent, and a fresh Session follows once the save is published.
    Awaiting(Attempt),
    /// Sent while the Session has turns, so for shell commands it applies from the next Session.
    Saved(Attempt),
}

/// How the save of an answer went, until the next answer.
enum Attempt {
    /// Sent; `before` is the save error published when it was sent, so only a different one is
    /// this save's.
    Sent {
        trust: DirectoryTrust,
        before: Option<SaveError>,
    },
    /// The published config shows the answer, so a later failure is another save's.
    Saved,
    /// Failed with this message, kept whatever the config publishes later: another Session's save
    /// clears the config's error, and that does not save this answer.
    Failed(String),
}

pub struct TrustPrompt {
    panel: PromptPanel<()>,
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    /// The canonical Workspace Root and HOME, as the Daemon derives its own standing from them.
    root: PathBuf,
    home: Option<PathBuf>,
    sandbox_active: bool,
    /// How many openings from closed it has started afresh for.
    opens_seen: u64,
    answer: Answer,
    /// What the tab was last built from, so an unchanged view rebuilds nothing.
    shown: Option<(TrustStanding, bool, Option<String>)>,
}

impl TrustPrompt {
    /// The prompt, closed: it is mounted once and starts afresh each time the UI Store opens it.
    pub fn new(
        agent: Shared<AgentStore>,
        ui: Shared<UiStore>,
        root: PathBuf,
        home: Option<PathBuf>,
        sandbox: &SandboxStatus,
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
            sandbox_active: sandbox_active(sandbox),
            opens_seen: 0,
            answer: Answer::None,
            shown: None,
        }
    }

    /// Applies a reloaded Sandbox status to the prompt's standing.
    pub fn reload_sandbox(&mut self, sandbox: &SandboxStatus) {
        self.sandbox_active = sandbox_active(sandbox);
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
        let Some(outcome) = self.outcome() else {
            return;
        };
        match &mut self.answer {
            Answer::Awaiting(attempt) | Answer::Saved(attempt) => *attempt = outcome,
            Answer::None => {}
        }
    }

    /// How the save of the answer sent went, once the published config says.
    // ponytail: another Session's failure that lands before this save's outcome is taken for ours,
    // as both prompts' settings share a key; an id on the save's outcome would tell them apart.
    fn outcome(&self) -> Option<Attempt> {
        let (Answer::Awaiting(Attempt::Sent { trust, before })
        | Answer::Saved(Attempt::Sent { trust, before })) = &self.answer
        else {
            return None;
        };
        if matches!(self.standing(), TrustStanding::Decided(_, saved) if saved == *trust) {
            return Some(Attempt::Saved);
        }
        let error = self.save_error()?;
        let fresh = before.as_ref().is_none_or(|old| !Arc::ptr_eq(old, &error));
        (fresh && error.0 == SettingKey::ProjectTrust).then(|| Attempt::Failed(error.1.clone()))
    }

    /// The message of the failed save of this answer, if it failed.
    fn failure(&self) -> Option<String> {
        match &self.answer {
            Answer::Awaiting(Attempt::Failed(message))
            | Answer::Saved(Attempt::Failed(message)) => Some(message.clone()),
            _ => None,
        }
    }

    fn standing(&self) -> TrustStanding {
        standing(&self.agent.borrow(), &self.root, self.home.as_deref())
    }

    /// Follows the stores: the theme, a new opening, and the standing the tab shows.
    fn sync(&mut self) {
        let active = self.ui.borrow().select(active_theme);
        self.panel.follow_theme(active);
        let opens = self.ui.borrow().select(trust_opens);
        if opens != self.opens_seen {
            self.opens_seen = opens;
            self.answer = Answer::None;
            self.shown = None;
            self.panel.clear();
        }
        let standing = self.standing();
        self.follow_save();
        let view = (
            standing,
            matches!(self.answer, Answer::Saved(_)),
            self.failure(),
        );
        if self.shown.as_ref() != Some(&view) {
            self.rebuild(&view.0, view.2.as_deref());
            self.shown = Some(view);
        }
    }

    fn rebuild(&mut self, standing: &TrustStanding, failure: Option<&str>) {
        let path = quoted(&self.root.display().to_string());
        let (mut body, required_lines, options, footer) = match standing {
            TrustStanding::Untrustable => (
                vec![
                    BodyLine::strong(if self.sandbox_active {
                        UNTRUSTABLE_NOTE
                    } else {
                        NEVER_TRUSTED
                    }),
                    BodyLine::muted(path).hanging(),
                ],
                0,
                Vec::new(),
                FOOTER_CLOSE,
            ),
            TrustStanding::Undecided(_) | TrustStanding::Decided(..) => {
                let mut body = vec![
                    BodyLine::strong("Trust this folder?"),
                    BodyLine::strong(path).hanging(),
                    BodyLine::muted(
                        "This decides whether sandboxed shell commands may write here. \
                         That part applies from the next Session (/clear or restart).",
                    ),
                    BodyLine::muted(
                        "Any approved MCP servers in a .mcp.json here start or stop now, \
                         or when the running turn ends.",
                    ),
                ];
                let required_lines = body.len();
                if let TrustStanding::Decided(_, trust) = standing {
                    body.push(BodyLine::muted(match trust {
                        DirectoryTrust::Trusted => "Currently: trusted.",
                        DirectoryTrust::Untrusted => "Currently: not trusted.",
                    }));
                }
                let options = ["Trust", "Don't trust"]
                    .map(|label| PromptOption {
                        label: label.into(),
                        description: None,
                    })
                    .to_vec();
                (body, required_lines, options, FOOTER_CHOOSE)
            }
        };
        if !self.sandbox_active {
            body.push(BodyLine::muted(NO_SANDBOX));
        }
        let tab = PromptTab {
            key: (),
            label: "Folder".into(),
            banner: match failure {
                Some(message) => Some(format!("Not saved: {message}")),
                None => matches!(self.answer, Answer::Saved(_)).then(|| SAVED.to_owned()),
            },
            body,
            required_lines,
            options,
            state: TabState::Open,
        };
        self.panel.set_footer(footer);
        self.panel.set_tabs("Trust", vec![tab]);
        if let TrustStanding::Decided(_, trust) = standing {
            let highlight = usize::from(*trust == DirectoryTrust::Untrusted);
            self.panel.set_draft((), highlight, String::new());
            // The cursor may have moved under an Enter on its way to the other option.
            self.panel.restart(());
        }
    }

    pub(crate) fn on_key(&mut self, key: &KeyEvent) {
        self.sync();
        match self.panel.on_key(key) {
            Some(PanelOutcome::Commit { option, .. }) => self.answer(option),
            Some(PanelOutcome::Interrupt) => self.ui.borrow_mut().dispatch(UiAction::CloseTrust),
            None => {}
        }
    }

    /// Saves the choice. With no turns yet a fresh Session follows once the save is published
    /// (`steps::trust_answered`), so the answer applies at once; otherwise the prompt
    /// stays open and shows that the answer was saved.
    fn answer(&mut self, option: usize) {
        let Some(key) = self.standing().key().cloned() else {
            return;
        };
        let trust = if option == 0 {
            DirectoryTrust::Trusted
        } else {
            DirectoryTrust::Untrusted
        };
        let before = self.save_error();
        if !self
            .agent
            .borrow_mut()
            .set_setting(Setting::ProjectTrust(key.clone(), trust))
        {
            return;
        }
        let fresh = {
            let agent = self.agent.borrow();
            composer_free(agent.state())
                && agent
                    .select(|session| session.turns().is_empty())
                    .unwrap_or(false)
        };
        if fresh {
            // The save is asynchronous and a fresh root reads the config when it starts, so the
            // frame step starts the Session once the published config shows the answer.
            self.answer = Answer::Awaiting(Attempt::Sent { trust, before });
            self.ui
                .borrow_mut()
                .dispatch(UiAction::AwaitTrust(key, trust));
        } else {
            self.answer = Answer::Saved(Attempt::Sent { trust, before });
            self.sync();
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_dwell(&mut self, dwell: std::time::Duration) {
        self.panel.set_dwell(dwell);
    }
}

impl Measure for TrustPrompt {
    /// A prompt opened since the last call is rebuilt first, so the frame it opens in measures
    /// the fresh panel.
    fn desired_height(&mut self, width: u16) -> u16 {
        self.sync();
        self.panel.desired_height(width)
    }
}

impl Component for TrustPrompt {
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

impl AppComponent<UiMsg, NoUserEvent> for TrustPrompt {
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
