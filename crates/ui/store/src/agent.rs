//! The Agent Store: the UI's one seam to the Agent. It reads the latest Session the Agent
//! published, sends the Agent Commands, and records that the Agent is gone.

use miso_client::SandboxStatus;
use miso_core::config::{ModelId, ProjectServersSummary, Setting, SettingKey};
use miso_core::file_search::FileReference;
use miso_core::find::{Found, Query};
use miso_core::git_snapshot::GitSnapshot;
use miso_core::mcp_permissions::{McpRule, ServerName};
use miso_core::protocol::{Action, McpServerChange, RequestId};
use miso_core::shell_permissions::PermissionRule;
use miso_core::types::{Excerpt, McpState, TurnId};
use miso_core::view_state::EdgeLoad;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

use crate::turn::TurnSummary;
pub use remote::{DAEMON_STOPPED, DAEMON_STOPPED_REFUSAL, Page};

mod children;
mod copies;
mod prompt_queue;
mod prompts;
pub mod remote;
mod replies;
mod restorations;
mod submission;
pub use children::{
    ChildView, ChildrenSlice, History, any_child, child, children_in_launch_order, children_slice,
    session_label,
};
pub use copies::Copies;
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
    root: Option<Excerpt>,
    link: AgentLink,
    /// A submission was sent and the Agent has not answered.
    awaiting: Option<AwaitingSubmission>,
    /// The Model ID picked and sent, shown until the Session carries it.
    pending_model: Option<ModelId>,
    /// The Subagents' Sessions pinned with the root.
    copies: Copies,
    /// The child agents, with their launch order and delivered results.
    children: children::Children,
    /// The Subagent listing pinned with the root.
    subagents: Arc<Vec<remote::Subagent>>,
    /// What waits on the user: the Waiting Sessions in order, the sent set and the dismissals.
    prompts: prompts::Prompts,
    /// Restored user turns on their way back to the Composer.
    restorations: restorations::Restorations,
    /// The replies of the requests sent, and how many have settled.
    replies: replies::PendingReplies,
    /// The Daemon was stopped (`miso stop`) when the root was last pinned: its Waiting Sessions
    /// are hidden and its work is stale. Not `agent_gone`: a submission wakes the Daemon.
    stopped: bool,
}

/// Selector: the Agent can no longer be reached.
pub fn agent_gone(state: &AgentState) -> bool {
    state.link != AgentLink::Connected
}

/// Selector: the line the Activity Row shows for a Daemon that is stopped or for what failed
/// after it stopped. It is for display only: what an action does is decided by
/// [`AgentStore::is_stopped`], never by whether this is `Some`.
pub fn stopped(agent: &AgentStore) -> Option<TurnSummary> {
    agent.stopped_summary()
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
    agent.select(Excerpt::auto_approval).unwrap_or(false)
}

/// Selector: whether Yolo Mode is on for the root Session; off before one is published.
pub fn yolo(agent: &AgentStore) -> bool {
    agent.select(Excerpt::yolo).unwrap_or(false)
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
/// Windows.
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
        self.state.copies = self.remote.copies().clone();
        self.state.subagents = Arc::clone(self.remote.subagents());
        // The prompts a stop hides come back with the Snapshot a wake opens, which is the copy
        // this pins.
        self.state.stopped = self.remote.is_stopped();
    }

    /// The pinned root. `AgentStore::remote` pins it at construction and `pin_root` refreshes it, so
    /// it is `Some` for a Remote store.
    pub fn root(&self) -> Option<&Excerpt> {
        self.state.root.as_ref()
    }

    /// The Subagents' Sessions pinned with the root.
    pub fn copies(&self) -> &Copies {
        &self.state.copies
    }

    /// Reads the pinned root through `f`; None only when no root is pinned (never, for a Remote store).
    pub fn select<T>(&self, f: impl FnOnce(&Excerpt) -> T) -> Option<T> {
        self.state.root.as_ref().map(f)
    }

    pub fn state(&self) -> &AgentState {
        &self.state
    }

    /// True once the Agent is gone.
    pub fn is_closed(&self) -> bool {
        self.remote.is_lost()
    }

    /// Whether the Daemon was stopped deliberately (`miso stop`) and waits for the user to send
    /// something. The Session and Composer drafts are kept; a submission wakes it.
    pub fn is_stopped(&self) -> bool {
        self.remote.is_stopped()
    }

    /// The line the Activity Row shows for a stopped Daemon and for what failed after it stopped:
    /// the last refusal, else that it is stopped. For display only — no behaviour reads it; an
    /// action is refused or allowed by [`AgentStore::is_stopped`].
    pub fn stopped_summary(&self) -> Option<TurnSummary> {
        self.remote
            .refusal()
            .map(|note| TurnSummary::Error(note.to_string()))
            .or_else(|| {
                self.is_stopped()
                    .then(|| TurnSummary::Notice(DAEMON_STOPPED.into()))
            })
    }

    /// Prepares a submission: wakes a stopped Daemon, so the request the submission sends has one
    /// to go to. Does nothing when the Daemon can be reached already. Returns why the submission
    /// may not go out: the wake failed, and the store stays stopped, free to be tried again; or
    /// another terminal changed the Mode or the Model that was showing.
    ///
    /// The Snapshot the wake opened replaces the copy and is published at once, while the pinned
    /// root stays the one the frame pinned: nothing reads a half-applied frame. A destination for
    /// main is resolved against the root the wake opened (`main_destination`).
    pub fn wake_for_submission(&mut self) -> Result<(), String> {
        if !self.is_stopped() {
            return Ok(());
        }
        let ready = self.remote.wake_for_submission();
        // A Daemon answers again, whether or not the submission may go out: the prompts the stop
        // hid are its Session's now. The root stays the one the frame pinned until it pins again;
        // the wake published the new one.
        if !self.is_stopped() {
            self.state.link = AgentLink::Connected;
            self.state.stopped = false;
        }
        ready
    }

    /// Records why the store refused what the user asked for: the refusal shows where the
    /// Daemon's errors show, and the draft is kept. Cleared by the next submission that goes out.
    pub(super) fn refuse(&mut self, reason: &str) {
        self.remote.note_refusal(reason);
    }

    /// Records the refusal of an action that needed a Daemon the user stopped: the short reason
    /// shows where the Daemon's errors show, and nothing was sent or woken.
    pub fn refuse_while_stopped(&mut self) {
        self.remote.refuse_while_stopped();
    }

    /// The root a submission to main goes to after a wake: the one the wake opened, not the root
    /// the frame pinned before it.
    pub fn main_destination(&self) -> Uuid {
        self.remote.root_id()
    }

    /// Whether a draft written for `agent` still has somewhere to go: main always, a Subagent's
    /// Session id only while the root still lists it. A draft is never redirected to main.
    pub fn knows_destination(&self, agent: Option<Uuid>) -> bool {
        agent.is_none_or(|session| self.remote.lists_child(session))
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
            .or_else(|| self.select(Excerpt::id))
            .unwrap_or_default();
        let turn_id = self
            .root()
            .filter(|root| root.id() == session_id)
            .or_else(|| self.state.copies.get(session_id))
            .map(Excerpt::current_turn_id)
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

    /// Sends `action` to the root Session and says whether it reached the Agent. Nothing goes to
    /// a Daemon that is stopped: the request is refused with a short message, and the Daemon is
    /// not woken. A stopped store's root is the one the frame pinned, so a request cannot reach a
    /// Daemon the user has not started.
    fn dispatch(&mut self, action: Action) -> bool {
        let root = self.select(Excerpt::id).unwrap_or_default();
        self.dispatch_to(root, action)
    }

    /// Sends `action` to Session `session_id` as a request under a fresh Request Id, keeps its
    /// reply, and says whether it reached the Agent. If the Agent is gone, the link says so; if
    /// the Daemon is stopped, the refusal says so and the Daemon stays stopped; a request the
    /// Client refused before writing it keeps nothing outstanding and says why.
    pub(super) fn dispatch_to(&mut self, session_id: Uuid, action: Action) -> bool {
        match self.send_request(session_id, action) {
            Ok(()) => true,
            Err(remote::Unanswered::Unreachable) => {
                if self.is_stopped() {
                    self.refuse(DAEMON_STOPPED_REFUSAL);
                } else if self.state.link == AgentLink::Connected {
                    self.state.link = AgentLink::SendFailed;
                }
                false
            }
            Err(remote::Unanswered::Refused(reason)) => {
                self.refuse(&reason);
                false
            }
        }
    }

    /// The turn at the top of the view while it is held, `None` while it follows.
    pub fn view_from(&mut self, turn: Option<TurnId>) {
        self.remote.view_from(turn);
    }

    /// Names the turns on screen, near it, selected or held, by Session, in place of those named
    /// before. They are in use until others are named.
    pub fn use_turns(&mut self, turns: Vec<(Uuid, TurnId)>) {
        self.remote.use_turns(turns);
    }

    /// Asks for the turns missing before held turn `gap` of `session`, unless asked already:
    /// those just before it, or when `newer` those just after the turn held before the gap.
    pub fn load_edge(&mut self, session: Uuid, gap: TurnId, newer: bool) {
        self.remote.load_edge(session, gap, newer);
    }

    /// Lets the loads that failed be asked for again.
    pub fn retry_edges(&mut self) {
        self.remote.retry_edges();
    }

    /// How the loads at the edges have got on, by the turn each is before.
    pub fn edges(&self) -> Arc<HashMap<TurnId, EdgeLoad>> {
        Arc::clone(self.remote.edge_loads())
    }

    /// Asks for the turns of `session` after turn `after`, or its first, to read once and not
    /// keep. `None` when the Daemon cannot be asked.
    pub fn read_turns(&mut self, session: Uuid, after: Option<TurnId>) -> Option<RequestId> {
        self.remote.read_turns(session, after)
    }

    /// The page asked for as `id`, or why there is none, once it came.
    pub fn take_page(&mut self, id: RequestId) -> Option<Result<Page, Arc<str>>> {
        self.remote.take_page(id)
    }

    /// Gives up the page that is out, if one is.
    pub fn cancel_read(&mut self) {
        self.remote.cancel_read();
    }

    /// Loads the turns around `turn` of `session`, for a view that is to show it, in place of
    /// any jump before.
    pub fn load_around(&mut self, session: Uuid, turn: TurnId) {
        self.remote.load_around(session, turn);
    }

    /// Gives up the jump: its turns, if they still come, are dropped.
    pub fn cancel_jump(&mut self) {
        self.remote.cancel_jump();
    }

    /// Whether the turns of a jump are still on the way.
    pub fn jumping(&self) -> bool {
        self.remote.jumping()
    }

    /// Has the Daemon scan the root's Workspace Root for the File Reference picker.
    pub fn search_files(&mut self) {
        self.remote.search_files();
    }

    /// Has the Daemon search the whole log of `session`, in place of any search before it.
    /// `None` when the Daemon cannot be asked.
    pub fn find(&mut self, session: Uuid, query: Query) -> Option<RequestId> {
        self.remote.find(session, query)
    }

    /// The answer to the `find` sent as `id`, once it came: `Some(None)` when there will be none.
    pub fn take_found(&mut self, id: RequestId) -> Option<Option<Found>> {
        self.remote.take_found(id)
    }

    /// Cancels the `find` that is out, if one is.
    pub fn cancel_find(&mut self) {
        self.remote.cancel_find();
    }

    /// Asks the Daemon to shut down (`/restart`). The connection then drops and the store
    /// connects again, which starts a Daemon from this build. Returns whether the request was
    /// sent.
    pub fn restart(&mut self) -> bool {
        self.remote.shutdown()
    }

    /// Takes what the last reconnect or wake reached, if one was made since the last call.
    pub fn take_reached(&mut self) -> Option<remote::Reached> {
        self.remote.take_reached()
    }

    /// Ends the store after a reconnect met a Daemon that refuses this build as too old, as any
    /// other failed reconnect does. Nothing happens otherwise: a store whose wake was refused so
    /// stays stopped.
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

    /// Where the Daemon's Self-Update stands, `None` until it has said.
    pub fn self_update(&self) -> Option<&remote::SelfUpdate> {
        self.remote.self_update()
    }

    /// The release to ask the user about, once: the one at launch with `ask`, or `/update`'s.
    pub fn take_update_offer(&mut self) -> Option<semver::Version> {
        self.remote.take_update_offer()
    }

    /// Asks the Daemon to check for, install or skip a release. False when nothing was sent.
    pub fn send_self_update(&mut self, params: remote::SelfUpdateParams) -> bool {
        self.remote.send_self_update(params)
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
