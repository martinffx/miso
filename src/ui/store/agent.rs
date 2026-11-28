//! The Agent Store: the UI's one seam to the Agent. It reads the latest Session the Agent
//! published, sends the Agent Commands, and records that the Agent is gone.

use crate::agent::live_session::SessionView;
use crate::agent::protocol::Command;
use crate::agent::types::Session;
use crate::config::ModelId;
use crate::ui::realm::types::AwaitingSubmission;
use tokio::sync::mpsc;

mod children;
mod prompts;
mod submission;
pub(crate) use children::{ChildView, child, children_in_launch_order, delivered, session_label};
pub(crate) use prompts::{ReplyOutcome, prompt_head, question_failure, sessions_waiting};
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
#[derive(Debug, Clone, Default)]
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
}

/// Selector: the Agent can no longer be reached.
pub(crate) fn agent_gone(state: &AgentState) -> bool {
    state.link != AgentLink::Connected
}

/// Selector: the error to show when the Agent is gone, none while it is connected.
pub(crate) fn agent_error(state: &AgentState) -> Option<&'static str> {
    agent_gone(state).then_some(AGENT_COMMAND_CHANNEL_CLOSED_ERROR)
}

#[derive(Debug)]
pub struct AgentStore {
    view: Option<SessionView>,
    sink: Option<AgentCommandSink>,
    state: AgentState,
}

impl AgentStore {
    pub fn new(view: SessionView, sink: AgentCommandSink) -> Self {
        Self {
            view: Some(view),
            sink: Some(sink),
            state: AgentState::default(),
        }
    }

    /// A store with no Agent behind it, for tests: it sees no Session and delivers nothing.
    #[cfg(test)]
    pub(crate) fn detached() -> Self {
        Self {
            view: None,
            sink: None,
            state: AgentState::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_sink(mut self, sink: AgentCommandSink) -> Self {
        self.sink = Some(sink);
        self
    }

    /// Attaches the Agent's view unless one is attached already.
    #[cfg(test)]
    pub(crate) fn attach_view(&mut self, view: SessionView) {
        self.view.get_or_insert(view);
    }

    /// Reads the latest published Session once and pins it as the root, so every selector until
    /// the next pin sees the same Session. The Model pins once per frame, so the pinned root is the Session the frame's `observe_session` compares and applies.
    pub(crate) fn pin_root(&mut self) {
        if let Some(view) = &self.view {
            self.state.root = Some(view.observe());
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
            None => self.view.as_ref().map(|view| f(&view.observe())),
        }
    }

    pub(crate) fn state(&self) -> &AgentState {
        &self.state
    }

    /// True once the Agent is gone.
    pub(crate) fn is_closed(&self) -> bool {
        self.view.as_ref().is_some_and(SessionView::is_closed)
    }

    /// Records that a frame saw the Agent gone; false if it already had, so the caller handles
    /// the loss once.
    pub(crate) fn mark_closed(&mut self) -> bool {
        std::mem::replace(&mut self.state.link, AgentLink::Closed) != AgentLink::Closed
    }

    /// Sends `command` and says whether it reached the Agent. If the Agent is gone, the link
    /// says so. A store with no sink delivers nothing and reports no error.
    pub(crate) fn dispatch(&mut self, command: Command) -> bool {
        let sent = self
            .sink
            .as_ref()
            .is_some_and(|sink| sink.send(command).is_ok());
        if !sent && self.sink.is_some() && self.state.link == AgentLink::Connected {
            self.state.link = AgentLink::SendFailed;
        }
        sent
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::Same;
    use crate::ui::store::test_support::LiveFixture;

    #[test]
    fn dispatch_reaches_the_sink() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut store = AgentStore::detached().with_sink(tx);

        assert!(store.dispatch(Command::Cancel));
        assert_eq!(agent_error(store.state()), None);
        assert!(matches!(rx.try_recv().unwrap(), Command::Cancel));
    }

    #[test]
    fn dispatch_to_a_closed_sink_returns_state_with_the_error() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        drop(rx);
        let mut store = AgentStore::detached().with_sink(tx);

        assert!(!store.dispatch(Command::Cancel));
        assert_eq!(
            agent_error(store.state()),
            Some(AGENT_COMMAND_CHANNEL_CLOSED_ERROR)
        );
        assert_eq!(
            agent_error(store.state()),
            Some("agent command channel closed")
        );
    }

    #[test]
    fn dispatch_without_a_sink_reports_no_error() {
        let mut store = AgentStore::detached();

        assert!(!store.dispatch(Command::Cancel));
        assert_eq!(agent_error(store.state()), None);
    }

    /// `session` with a checklist, a change `LiveSession::publish` keeps.
    fn with_todo(session: &Session, content: &str) -> Session {
        let mut next = session.clone();
        next.replace_todos(vec![crate::agent::todo::TodoItem {
            content: content.into(),
            status: crate::agent::todo::TodoStatus::Todo,
        }])
        .unwrap();
        next
    }

    #[test]
    fn select_reads_the_pinned_root_until_the_next_pin() {
        let mut fixture = LiveFixture::new();
        let view = fixture.view.clone();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut store = AgentStore::new(view, tx);
        store.pin_root();
        let pinned = fixture.live.session().clone();

        let next = with_todo(&pinned, "later");
        fixture.live.publish(&next);
        assert!(!next.same(&pinned));

        assert!(store.select(|session| session.same(&pinned)).unwrap());
        store.pin_root();
        assert!(store.select(|session| session.same(&next)).unwrap());
    }

    #[test]
    fn select_returns_the_latest_root() {
        let mut fixture = LiveFixture::new();
        let view = fixture.view.clone();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let store = AgentStore::new(view, tx);
        assert_eq!(
            store.select(|session| session.id()),
            Some(fixture.live.session().id())
        );

        let next = with_todo(fixture.live.session(), "later");
        assert!(!next.same(fixture.live.session()));
        fixture.live.publish(&next);

        assert!(store.select(|session| session.same(&next)).unwrap());
        assert!(!store.is_closed());
        drop(fixture.live);
        assert!(store.is_closed());
        assert_eq!(AgentStore::detached().select(|session| session.id()), None);
    }
}
