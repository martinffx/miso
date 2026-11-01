//! The Agent Store: the UI's one seam to the Agent. It reads the latest Session the Agent
//! published, sends the Agent Commands, and records that the Agent is gone.

use crate::agent::live_session::SessionView;
use crate::agent::protocol::Command;
use crate::agent::types::Session;
use tokio::sync::mpsc;

/// The Agent's command channel, as the UI holds it.
pub type AgentCommandSink = mpsc::UnboundedSender<Command>;

/// The error shown when a Command cannot reach the Agent.
pub(crate) const AGENT_COMMAND_CHANNEL_CLOSED_ERROR: &str = "agent command channel closed";

/// What the Agent Store holds: the pinned root Session, and whether the Agent is gone.
#[derive(Debug, Clone, Default)]
pub(crate) struct AgentState {
    /// The root Session pinned by the last `pin_root`; every selector reads it until the next pin.
    root: Option<Session>,
    /// Set once a Command found the Agent gone; it never clears, as a closed channel stays closed.
    pub error: Option<&'static str>,
    /// The latest dispatched Command reached the Agent.
    pub sent: bool,
}

/// Selector: the error to show when the Agent is gone.
pub(crate) fn agent_error(state: &AgentState) -> Option<&'static str> {
    state.error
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
    /// the next pin sees the same Session. Called once per applied publish, so the pinned root is the Session the Model applied.
    pub(crate) fn pin_root(&mut self) {
        if let Some(view) = &self.view {
            self.state.root = Some(view.observe());
        }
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

    /// The view, for the wake port that waits on published Sessions.
    pub(crate) fn view(&self) -> Option<&SessionView> {
        self.view.as_ref()
    }

    /// True once the Agent is gone.
    pub(crate) fn is_closed(&self) -> bool {
        self.view.as_ref().is_some_and(SessionView::is_closed)
    }

    /// Sends `command` and says whether it reached the Agent, recording nothing.
    pub(crate) fn send(&self, command: Command) -> bool {
        self.sink
            .as_ref()
            .is_some_and(|sink| sink.send(command).is_ok())
    }

    /// Sends `command`. If the Agent is gone, the returned state carries the error. A store
    /// with no sink delivers nothing and reports no error.
    pub(crate) fn dispatch(&mut self, command: Command) -> &AgentState {
        self.state.sent = self.send(command);
        if !self.state.sent && self.sink.is_some() {
            self.state.error = Some(AGENT_COMMAND_CHANNEL_CLOSED_ERROR);
        }
        &self.state
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::Same;

    #[test]
    fn dispatch_reaches_the_sink() {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut store = AgentStore::detached().with_sink(tx);

        let state = store.dispatch(Command::Cancel);

        assert!(state.sent);
        assert_eq!(agent_error(state), None);
        assert!(matches!(rx.try_recv().unwrap(), Command::Cancel));
    }

    #[test]
    fn dispatch_to_a_closed_sink_returns_state_with_the_error() {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        drop(rx);
        let mut store = AgentStore::detached().with_sink(tx);

        let state = store.dispatch(Command::Cancel);

        assert!(!state.sent);
        assert_eq!(agent_error(state), Some(AGENT_COMMAND_CHANNEL_CLOSED_ERROR));
        assert_eq!(
            agent_error(store.state()),
            Some("agent command channel closed")
        );
    }

    #[test]
    fn dispatch_without_a_sink_reports_no_error() {
        let mut store = AgentStore::detached();

        let state = store.dispatch(Command::Cancel);

        assert!(!state.sent);
        assert_eq!(agent_error(state), None);
    }

    fn started() -> (
        crate::agent::live_session::LiveSession,
        SessionView,
        tempfile::TempDir,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let project =
            crate::project::Project::from_cwd(std::path::Path::new("/tmp/projects/miso")).unwrap();
        let session_store = crate::session_store::SessionStore::new(dir.path().into(), project);
        let (live, view) = crate::agent::live_session::LiveSession::start(
            session_store,
            crate::agent::live_session::StartupSessionMode::New,
        )
        .unwrap();
        (live, view, dir)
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
        let (mut live, view, _dir) = started();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut store = AgentStore::new(view, tx);
        store.pin_root();
        let pinned = live.session().clone();

        let next = with_todo(&pinned, "later");
        live.publish(&next);
        assert!(!next.same(&pinned));

        assert!(store.select(|session| session.same(&pinned)).unwrap());
        store.pin_root();
        assert!(store.select(|session| session.same(&next)).unwrap());
    }

    #[test]
    fn select_returns_the_latest_root() {
        let (mut live, view, _dir) = started();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let store = AgentStore::new(view, tx);
        assert_eq!(
            store.select(|session| session.id()),
            Some(live.session().id())
        );

        let next = with_todo(live.session(), "later");
        assert!(!next.same(live.session()));
        live.publish(&next);

        assert!(store.select(|session| session.same(&next)).unwrap());
        assert!(!store.is_closed());
        drop(live);
        assert!(store.is_closed());
        assert_eq!(AgentStore::detached().select(|session| session.id()), None);
    }
}
