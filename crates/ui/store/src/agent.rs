//! The Agent Store: the UI's one seam to the Agent. It reads the latest Session the Agent
//! published, sends the Agent Commands, and records that the Agent is gone.

use miso_client::SandboxStatus;
use miso_core::config::{ModelId, ProjectServersSummary, Setting, SettingKey};
use miso_core::file_search::FileReference;
use miso_core::git_snapshot::GitSnapshot;
use miso_core::mcp_permissions::{McpRule, ServerName};
use miso_core::protocol::{Action, McpServerChange};
use miso_core::shell_permissions::PermissionRule;
use miso_core::types::{McpState, Session};
use std::sync::Arc;
use uuid::Uuid;

mod children;
mod prompt_queue;
mod prompts;
pub mod remote;
mod replies;
mod restorations;
mod submission;
pub use children::{
    ChildView, ChildrenSlice, any_child, child, children_in_launch_order, children_slice,
    session_label,
};
pub use prompt_queue::{ApprovalCall, ItemState, Owner, PromptHead, WaitingKind, WaitingQuestion};
pub use prompts::{
    ReplyOutcome, ReviewKey, prompt_head, question_failure, sessions_waiting, waiting_kind,
    waits_on_user,
};
pub use replies::{PromptFailure, Settled, replies_settled};
pub use submission::{AwaitingSubmission, SubmissionSource};
pub use submission::{awaiting, is_awaiting, pending_model};

/// The error shown when a Command cannot reach the Agent.
pub const AGENT_COMMAND_CHANNEL_CLOSED_ERROR: &str = "agent command channel closed";

/// Whether the UI can still reach the Agent. It only moves away from `Connected`, as a lost
/// connection stays lost.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum AgentLink {
    #[default]
    Connected,
    /// A Command could not be sent; the frame has not yet seen the connection lost.
    SendFailed,
    /// A frame saw the connection to the Daemon lost and not made again.
    Closed,
}

/// What the Agent Store holds: the pinned root Session, the Agent Link, the submission awaiting
/// the Agent's answer, the Model ID picked and sent, the child agents and the prompts.
#[derive(Debug, Default)]
pub struct AgentState {
    /// The root Session pinned by the last `pin_root`; every selector reads it until the next pin.
    root: Option<Session>,
    link: AgentLink,
    /// A submission was sent and the Agent has not answered.
    awaiting: Option<AwaitingSubmission>,
    /// The Model ID picked and sent, shown until the Session carries it.
    pending_model: Option<ModelId>,
    /// The child agents, with their launch order and delivered results.
    children: children::Children,
    /// What waits on the user: the Waiting Sessions in order, the sent set and the dismissals.
    prompts: prompts::Prompts,
    /// Restored user turns on their way back to the Composer.
    restorations: restorations::Restorations,
    /// The replies of the requests sent, and how many have settled.
    replies: replies::PendingReplies,
}

/// Selector: the Agent can no longer be reached.
pub fn agent_gone(state: &AgentState) -> bool {
    state.link != AgentLink::Connected
}

/// Selector: the Composer is free to send or recall: no submission awaits the Agent's answer and
/// no approval or question waits on the user.
pub fn composer_free(state: &AgentState) -> bool {
    awaiting(state).is_none() && waiting_kind(state).is_none()
}

/// Selector: the error to show when the Agent is gone, none while it is connected.
pub fn agent_error(state: &AgentState) -> Option<&'static str> {
    agent_gone(state).then_some(AGENT_COMMAND_CHANNEL_CLOSED_ERROR)
}

/// Selector: the mode in force. The Session's once published (a blank mode changes nothing), the
/// `startup` mode before that.
pub fn mode(agent: &AgentStore, startup: &str) -> String {
    agent
        .select(|session| session.live().mode().to_owned())
        .filter(|mode| !mode.is_empty())
        .unwrap_or_else(|| startup.to_owned())
}

/// Selector: whether Auto Approval is on for the root Session. False before a Session is
/// published.
pub fn auto_approval(agent: &AgentStore) -> bool {
    agent.select(Session::auto_approval).unwrap_or(false)
}

/// Selector: whether Yolo Mode is on for the root Session; off before one is published.
pub fn yolo(agent: &AgentStore) -> bool {
    agent.select(Session::yolo).unwrap_or(false)
}

/// Selector: what the root's MCP servers are doing, by pointer: it changes only when the state
/// does. None before a root with servers or problems publishes one.
pub fn mcp_state(agent: &AgentStore) -> Option<Arc<McpState>> {
    agent
        .select(|session| session.live().mcp().cloned())
        .flatten()
}

/// Selector: the root's `.mcp.json` and the answer for it, by pointer. None when there is no file
/// to show.
pub fn project_servers(agent: &AgentStore) -> Option<Arc<ProjectServersSummary>> {
    agent
        .select(|session| session.live().project_servers().cloned())
        .flatten()
}

/// Selector: the Model ID in force, spelled by `spell`. A Model ID picked and not yet in force
/// wins over the Session's; before a Session is published it is the `startup` name.
pub fn model_name(agent: &AgentStore, startup: &str, spell: fn(&ModelId) -> String) -> String {
    match pending_model(agent.state()) {
        Some(model) => spell(model),
        None => agent
            .select(|session| spell(&session.settings().model))
            .unwrap_or_else(|| startup.to_owned()),
    }
}

/// The UI's seam to the Agent: a Client of the Daemon, whose updates the store folds into its own
/// copy of the root.
#[derive(Debug)]
pub struct AgentStore {
    remote: remote::Remote,
    state: AgentState,
}

impl AgentStore {
    /// Reads the latest published Session once and pins it as the root, so every selector until
    /// the next pin sees the same Session. The Runtime pins once per frame, so the pinned root is the Session the frame's `observe_session` compares and applies.
    pub fn pin_root(&mut self) {
        self.state.root = Some(self.remote.published().clone());
    }

    /// The pinned root. `AgentStore::remote` pins it at construction and `pin_root` refreshes it, so
    /// it is `Some` for a Remote store.
    pub fn root(&self) -> Option<&Session> {
        self.state.root.as_ref()
    }

    /// Reads the pinned root through `f`; None only when no root is pinned (never, for a Remote store).
    pub fn select<T>(&self, f: impl FnOnce(&Session) -> T) -> Option<T> {
        self.state.root.as_ref().map(f)
    }

    pub fn state(&self) -> &AgentState {
        &self.state
    }

    /// True once the Agent is gone.
    pub fn is_closed(&self) -> bool {
        self.remote.is_lost()
    }

    /// Records that a frame saw the Agent gone; false if it already had, so the caller handles
    /// the loss once.
    pub fn mark_closed(&mut self) -> bool {
        std::mem::replace(&mut self.state.link, AgentLink::Closed) != AgentLink::Closed
    }

    /// Cancels the active work of `session` (the root Session when none) and says whether the
    /// Cancel reached the Agent.
    pub fn cancel(&mut self, session: Option<Uuid>) -> bool {
        let session_id = session
            .or_else(|| self.select(Session::id))
            .unwrap_or_default();
        let turn_id = self
            .select(|root| {
                if root.id() == session_id {
                    Some(root.current_turn_id())
                } else {
                    root.live()
                        .children()
                        .iter()
                        .find(|(id, _)| *id == session_id)
                        .map(|(_, child)| child.current_turn_id())
                }
            })
            .flatten()
            .unwrap_or_default();
        self.dispatch_to(session_id, Action::Cancel { turn_id })
    }

    /// Asks the root Session to send its queued messages now, stopping the current reply; the
    /// Agent ignores it when none can be sent. Says whether it reached the Agent.
    pub fn send_queued(&mut self) -> bool {
        self.dispatch(Action::SendQueued)
    }

    /// Asks the Agent to switch to the prompt Mode `mode` and says whether it reached the Agent.
    pub fn set_mode(&mut self, mode: String) -> bool {
        self.dispatch(Action::SetMode(mode))
    }

    /// Adds `rule` to the root Session's shell Permission Rules.
    pub fn add_shell_rule(&mut self, rule: PermissionRule) -> bool {
        self.dispatch(Action::AddSessionShellRules(vec![rule]))
    }

    /// Removes `rule` from the root Session's shell Permission Rules.
    pub fn remove_shell_rule(&mut self, rule: PermissionRule) -> bool {
        self.dispatch(Action::RemoveSessionShellRule(rule))
    }

    /// Removes `rule` from the root Session's MCP Rules.
    pub fn remove_mcp_rule(&mut self, rule: McpRule) -> bool {
        self.dispatch(Action::RemoveSessionMcpRule(rule))
    }

    /// Asks the root Session to close its MCP server `name` and start it again.
    pub fn reconnect_mcp_server(&mut self, name: ServerName) -> bool {
        let change = McpServerChange::Reconnect;
        self.dispatch(Action::McpServer { name, change })
    }

    /// Asks the root Session to turn Auto Approval on or off and says whether it reached the Agent.
    pub fn set_auto_approval(&mut self, enabled: bool) -> bool {
        self.dispatch(Action::SetAutoApproval(enabled))
    }

    /// Turns Yolo Mode on or off for the root Session and says whether it reached the Agent.
    pub fn set_yolo(&mut self, on: bool) -> bool {
        self.dispatch(Action::SetYolo(on))
    }

    /// Asks the Agent to save `setting` to `miso.toml`.
    pub fn set_setting(&mut self, setting: Setting) -> bool {
        self.dispatch(Action::SetSetting(setting))
    }

    /// Whether a pick of `key` can be saved: the root Session's config is loaded and no
    /// environment variable locks the key. Otherwise a pick applies for the session only.
    pub fn saves_default(&self, key: SettingKey) -> bool {
        self.root()
            .and_then(|root| root.live().config())
            .is_some_and(|config| !config.env_locks.contains_key(&key))
    }

    /// Sends `action` to the root Session and says whether it reached the Agent.
    fn dispatch(&mut self, action: Action) -> bool {
        let root = self.select(Session::id).unwrap_or_default();
        self.dispatch_to(root, action)
    }

    /// Sends `action` to Session `session_id` as a request under a fresh Request Id, keeps its
    /// reply, and says whether it reached the Agent. If the Agent is gone, the link says so.
    pub(super) fn dispatch_to(&mut self, session_id: Uuid, action: Action) -> bool {
        let sent = self.send_request(session_id, action);
        if !sent && self.state.link == AgentLink::Connected {
            self.state.link = AgentLink::SendFailed;
        }
        sent
    }

    /// Has the Daemon scan the root's Workspace Root for the File Reference picker.
    pub fn search_files(&mut self) {
        self.remote.search_files();
    }

    /// Asks the Daemon to shut down (`/restart`). The connection then drops and the store
    /// connects again, which starts a Daemon from this build. Returns whether the request was
    /// sent.
    pub fn restart(&mut self) -> bool {
        self.remote.shutdown()
    }

    /// Takes what the last reconnect reached, if one was made since the last call.
    pub fn take_reached(&mut self) -> Option<remote::Reached> {
        self.remote.take_reached()
    }

    /// Ends the store after a Daemon refused this build as too old, as any other failed
    /// reconnect does. Nothing happens otherwise.
    pub fn give_up(&mut self) {
        self.remote.give_up();
    }

    /// The Mode, and for a Session with no turns the Model, that a Miso taking over is to show.
    pub fn shown_settings(&self) -> remote::ShownSettings {
        self.remote.shown_settings()
    }

    /// Asks for what `shown` names, where the reload of the Session lost it.
    pub fn restore_settings(&mut self, shown: remote::ShownSettings) {
        self.remote.restore_settings(shown);
    }

    /// The root Session to open again, none for one with no turns, which has no log.
    pub fn reopen_id(&self) -> Option<Uuid> {
        self.remote.reopen_id()
    }

    /// Whether a prompt's reply was lost in a drop, with none sent since.
    pub fn prompt_in_doubt(&self) -> bool {
        self.remote.prompt_in_doubt()
    }

    /// Takes the notice the Daemon left for the UI, if any.
    pub fn take_notice(&mut self) -> Option<crate::turn::TurnSummary> {
        self.remote.take_notice()
    }

    /// Re-reads the Client's `miso.toml` and asks the Daemon to reload. A local config error
    /// leaves the running UI untouched and shows the error in the notice.
    pub fn reload(&mut self) -> bool {
        let model_names = miso_core::model_catalog::fetch::read_model_names();
        match miso_core::config::Config::load_with_state_from(
            miso_core::config::config_path(),
            &model_names,
        ) {
            Ok(loaded) => self.remote.reload(loaded, model_names),
            Err(error) => {
                self.remote
                    .queue_notice(crate::turn::TurnSummary::Error(format!(
                        "could not reload config: {error}"
                    )));
                false
            }
        }
    }

    /// Takes a successful `/reload` result waiting for the UI to apply.
    pub fn take_reloaded(&mut self) -> Option<remote::Reloaded> {
        self.remote.take_reloaded()
    }

    /// Takes the root's Sandbox when a Snapshot has told of it since the last call.
    pub fn take_sandbox(&mut self) -> Option<SandboxStatus> {
        self.remote.take_sandbox()
    }

    /// The files of the latest `search_files`, once the Daemon has answered.
    pub fn take_files(&mut self) -> Option<Vec<FileReference>> {
        self.remote.take_files()
    }

    /// Has the Daemon read the Git Snapshot of the root's Workspace Root.
    pub fn probe_git(&mut self) {
        self.remote.probe_git();
    }

    /// The answer to the latest `probe_git`, once it came: `Some(None)` is a probe that failed or
    /// timed out, which keeps the Git Snapshot on screen.
    pub fn take_git(&mut self) -> Option<Option<GitSnapshot>> {
        self.remote.take_git()
    }
}

#[cfg(test)]
mod tests;
