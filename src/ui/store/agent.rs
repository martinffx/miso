//! The Agent Store: the UI's one seam to the Agent. It reads the latest Session the Agent
//! published, sends the Agent Commands, and records that the Agent is gone.

use crate::agent::live_session::SessionView;
use crate::agent::protocol::{Action, Command};
use crate::agent::shell_permissions::PermissionRule;
use crate::agent::types::Session;
use crate::config::{ModelId, Setting};
use crate::file_search::FileReference;
use crate::git_snapshot::GitSnapshot;
use tokio::sync::mpsc;
use uuid::Uuid;

mod children;
mod prompt_queue;
mod prompts;
#[cfg(feature = "daemon")]
pub(crate) mod remote;
mod replies;
mod restorations;
mod submission;
pub(crate) use children::{
    ChildView, ChildrenSlice, child, children_in_launch_order, children_slice, delivered,
    session_label,
};
pub(crate) use prompt_queue::{
    ApprovalCall, ItemState, Owner, PromptHead, WaitingKind, WaitingQuestion,
};
pub(crate) use prompts::{
    ReplyOutcome, prompt_head, question_failure, sessions_waiting, waiting_kind,
};
pub(crate) use replies::{PromptFailure, Settled, replies_settled};
pub(crate) use submission::{AwaitingSubmission, SubmissionSource};
pub(crate) use submission::{awaiting, is_awaiting, pending_model};

/// The Agent's command channel, as the UI holds it.
pub type AgentCommandSink = mpsc::UnboundedSender<Command>;

/// The error shown when a Command cannot reach the Agent.
pub(crate) const AGENT_COMMAND_CHANNEL_CLOSED_ERROR: &str = "agent command channel closed";

/// Whether the UI can still reach the Agent. It only moves away from `Connected`, as a closed
/// channel stays closed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum AgentLink {
    #[default]
    Connected,
    /// A Command found the Agent gone; the frame has not yet seen its Session view close.
    SendFailed,
    /// A frame saw the Agent's Session view close.
    Closed,
}

/// What the Agent Store holds: the pinned root Session, the Agent Link, the submission awaiting
/// the Agent's answer, the Model ID picked and sent, the child agents and the prompts.
#[derive(Debug, Default)]
pub(crate) struct AgentState {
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
pub(crate) fn agent_gone(state: &AgentState) -> bool {
    state.link != AgentLink::Connected
}

/// Selector: the Composer is free to send or recall: no submission awaits the Agent's answer and
/// no approval or question waits on the user.
pub(crate) fn composer_free(state: &AgentState) -> bool {
    awaiting(state).is_none() && waiting_kind(state).is_none()
}

/// Selector: the error to show when the Agent is gone, none while it is connected.
pub(crate) fn agent_error(state: &AgentState) -> Option<&'static str> {
    agent_gone(state).then_some(AGENT_COMMAND_CHANNEL_CLOSED_ERROR)
}

/// Selector: the mode in force. The Session's once published (a blank mode changes nothing), the
/// `startup` mode before that.
pub(crate) fn mode(agent: &AgentStore, startup: &str) -> String {
    agent
        .select(|session| session.live().mode().to_owned())
        .filter(|mode| !mode.is_empty())
        .unwrap_or_else(|| startup.to_owned())
}

/// Selector: the Model ID in force, spelled by `spell`. A Model ID picked and not yet in force
/// wins over the Session's; before a Session is published it is the `startup` name.
pub(crate) fn model_name(
    agent: &AgentStore,
    startup: &str,
    spell: fn(&ModelId) -> String,
) -> String {
    match pending_model(agent.state()) {
        Some(model) => spell(model),
        None => agent
            .select(|session| spell(&session.settings().model))
            .unwrap_or_else(|| startup.to_owned()),
    }
}

/// How the Agent is reached: an in-process one, read through a `SessionView` and written through
/// a command channel, or (daemon build) a Daemon behind a Client, whose updates the store folds
/// into its own copy of the root.
#[derive(Debug)]
enum Transport {
    InProcess {
        view: Option<SessionView>,
        sink: Option<AgentCommandSink>,
    },
    #[cfg(feature = "daemon")]
    Remote(Box<remote::Remote>),
}

/// The UI's seam to the Agent, over one `Transport`.
#[derive(Debug)]
pub struct AgentStore {
    transport: Transport,
    state: AgentState,
}

impl AgentStore {
    pub fn new(view: SessionView, sink: AgentCommandSink) -> Self {
        Self {
            transport: Transport::InProcess {
                view: Some(view),
                sink: Some(sink),
            },
            state: AgentState::default(),
        }
    }

    /// A store with no Agent behind it: it sees no Session and delivers nothing.
    #[cfg(any(test, feature = "daemon"))]
    fn without_agent() -> Self {
        Self {
            transport: Transport::InProcess {
                view: None,
                sink: None,
            },
            state: AgentState::default(),
        }
    }

    /// A store with no Agent behind it, for tests: it sees no Session and delivers nothing.
    #[cfg(test)]
    pub(crate) fn detached() -> Self {
        Self::without_agent()
    }

    #[cfg(test)]
    pub(crate) fn with_sink(mut self, new_sink: AgentCommandSink) -> Self {
        match &mut self.transport {
            Transport::InProcess { sink, .. } => *sink = Some(new_sink),
            #[cfg(feature = "daemon")]
            Transport::Remote(_) => {}
        }
        self
    }

    /// Attaches the Agent's view unless one is attached already.
    #[cfg(test)]
    pub(crate) fn attach_view(&mut self, new_view: SessionView) {
        match &mut self.transport {
            Transport::InProcess { view, .. } => {
                view.get_or_insert(new_view);
            }
            #[cfg(feature = "daemon")]
            Transport::Remote(_) => {}
        }
    }

    /// Reads the latest published Session once and pins it as the root, so every selector until
    /// the next pin sees the same Session. The Runtime pins once per frame, so the pinned root is the Session the frame's `observe_session` compares and applies.
    pub(crate) fn pin_root(&mut self) {
        match &self.transport {
            Transport::InProcess { view, .. } => {
                if let Some(view) = view {
                    self.state.root = Some(view.observe());
                }
            }
            #[cfg(feature = "daemon")]
            Transport::Remote(remote) => self.state.root = Some(remote.published().clone()),
        }
    }

    /// The pinned root: None until the first `pin_root` of an attached Agent.
    pub(crate) fn root(&self) -> Option<&Session> {
        self.state.root.as_ref()
    }

    /// Reads the pinned root through `f`; before anything is pinned it reads the view's latest.
    /// None while no Agent is attached.
    pub(crate) fn select<T>(&self, f: impl FnOnce(&Session) -> T) -> Option<T> {
        match &self.state.root {
            Some(root) => Some(f(root)),
            None => match &self.transport {
                Transport::InProcess { view, .. } => view.as_ref().map(|view| f(&view.observe())),
                #[cfg(feature = "daemon")]
                Transport::Remote(_) => None,
            },
        }
    }

    pub(crate) fn state(&self) -> &AgentState {
        &self.state
    }

    /// True once the Agent is gone.
    pub(crate) fn is_closed(&self) -> bool {
        match &self.transport {
            Transport::InProcess { view, .. } => view.as_ref().is_some_and(SessionView::is_closed),
            #[cfg(feature = "daemon")]
            Transport::Remote(remote) => remote.is_lost(),
        }
    }

    /// Records that a frame saw the Agent gone; false if it already had, so the caller handles
    /// the loss once.
    pub(crate) fn mark_closed(&mut self) -> bool {
        std::mem::replace(&mut self.state.link, AgentLink::Closed) != AgentLink::Closed
    }

    /// Cancels the active work of `session` (the root Session when none) and says whether the
    /// Cancel reached the Agent.
    pub(crate) fn cancel(&mut self, session: Option<Uuid>) -> bool {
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

    /// Asks the Agent to switch to the prompt Mode `mode` and says whether it reached the Agent.
    pub(crate) fn set_mode(&mut self, mode: String) -> bool {
        self.dispatch(Action::SetMode(mode))
    }

    /// Adds `rule` to the root Session's shell Permission Rules.
    pub(crate) fn add_shell_rule(&mut self, rule: PermissionRule) -> bool {
        self.dispatch(Action::AddSessionShellRules(vec![rule]))
    }

    /// Removes `rule` from the root Session's shell Permission Rules.
    pub(crate) fn remove_shell_rule(&mut self, rule: PermissionRule) -> bool {
        self.dispatch(Action::RemoveSessionShellRule(rule))
    }

    /// Asks the Agent to save `setting` to `miso.toml`.
    pub(crate) fn set_setting(&mut self, setting: Setting) -> bool {
        self.dispatch(Action::SetSetting(setting))
    }

    /// Sends `action` to the root Session and says whether it reached the Agent.
    fn dispatch(&mut self, action: Action) -> bool {
        // Only a test store has no view; it addresses the nil Session.
        let root = self.select(Session::id).unwrap_or_default();
        self.dispatch_to(root, action)
    }

    /// Sends `action` to Session `session_id` as a request under a fresh Request Id, keeps its
    /// reply, and says whether it reached the Agent. If the Agent is gone, the link says so. A
    /// store with no sink delivers nothing and reports no error.
    pub(super) fn dispatch_to(&mut self, session_id: Uuid, action: Action) -> bool {
        let sent = self.send_request(session_id, action);
        if !sent && self.has_agent() && self.state.link == AgentLink::Connected {
            self.state.link = AgentLink::SendFailed;
        }
        sent
    }

    /// Whether an Agent is attached to send to, in-process or behind the Daemon.
    fn has_agent(&self) -> bool {
        match &self.transport {
            Transport::InProcess { sink, .. } => sink.is_some(),
            #[cfg(feature = "daemon")]
            Transport::Remote(_) => true,
        }
    }

    /// Has the Daemon scan the root's Workspace Root for the File Reference picker, and says
    /// whether it did. In-process it does not: the Picker scans the directory itself.
    pub(crate) fn search_files(&mut self) -> bool {
        match &mut self.transport {
            Transport::InProcess { .. } => false,
            #[cfg(feature = "daemon")]
            Transport::Remote(remote) => {
                remote.search_files();
                true
            }
        }
    }

    /// Asks the Daemon to shut down (`/restart`). The connection then drops and the store
    /// connects again, which starts a Daemon from this build. There is no Daemon in-process.
    #[cfg(feature = "daemon")]
    pub(crate) fn restart(&mut self) {
        if let Transport::Remote(remote) = &mut self.transport {
            remote.shutdown();
        }
    }

    /// The files of the latest `search_files`, once the Daemon has answered.
    pub(crate) fn take_files(&mut self) -> Option<Vec<FileReference>> {
        match &mut self.transport {
            Transport::InProcess { .. } => None,
            #[cfg(feature = "daemon")]
            Transport::Remote(remote) => remote.take_files(),
        }
    }

    /// Has the Daemon read the Git Snapshot of the root's Workspace Root, and says whether it
    /// did. In-process it does not: the Runtime probes its own directory.
    pub(crate) fn probe_git(&mut self) -> bool {
        match &mut self.transport {
            Transport::InProcess { .. } => false,
            #[cfg(feature = "daemon")]
            Transport::Remote(remote) => {
                remote.probe_git();
                true
            }
        }
    }

    /// The answer to the latest `probe_git`, once it came: `Some(None)` is a probe that failed or
    /// timed out, which keeps the Git Snapshot on screen.
    pub(crate) fn take_git(&mut self) -> Option<Option<GitSnapshot>> {
        match &mut self.transport {
            Transport::InProcess { .. } => None,
            #[cfg(feature = "daemon")]
            Transport::Remote(remote) => remote.take_git(),
        }
    }

    /// Hands `command` to the Agent over whichever transport the store has, and says whether it
    /// reached it.
    fn deliver(&mut self, command: Command) -> bool {
        match &mut self.transport {
            Transport::InProcess { sink, .. } => {
                sink.as_ref().is_some_and(|sink| sink.send(command).is_ok())
            }
            #[cfg(feature = "daemon")]
            Transport::Remote(remote) => remote.send(command),
        }
    }
}

#[cfg(test)]
mod tests;
