//! The Agent Store: the UI's one seam to the Agent. It reads the latest Session the Agent
//! published, sends the Agent Commands, and records that the Agent is gone.

use crate::agent::live_session::SessionView;
use crate::agent::protocol::{Action, Command};
use crate::agent::shell_permissions::PermissionRule;
use crate::agent::types::Session;
use crate::config::{ModelId, Setting};
use tokio::sync::mpsc;
use uuid::Uuid;

mod children;
mod prompt_queue;
mod prompts;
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
    /// Restored user turns on their way back to the Composer.
    restorations: restorations::Restorations,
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
    /// the next pin sees the same Session. The Runtime pins once per frame, so the pinned root is the Session the frame's `observe_session` compares and applies.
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

    /// Cancels the active work of `session` (the root Session when none) and says whether the
    /// Cancel reached the Agent.
    pub(crate) fn cancel(&mut self, session: Option<Uuid>) -> bool {
        match session {
            Some(session_id) => self.dispatch_to(session_id, Action::Cancel),
            None => self.dispatch(Action::Cancel),
        }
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

    /// Sends `action` to Session `session_id` as a request under a fresh Request Id and says
    /// whether it reached the Agent. Nobody reads the reply yet. If the Agent is gone, the link
    /// says so. A store with no sink delivers nothing and reports no error.
    pub(super) fn dispatch_to(&mut self, session_id: Uuid, action: Action) -> bool {
        let sent = self
            .sink
            .as_ref()
            .is_some_and(|sink| sink.send(Command::request(session_id, action)).is_ok());
        if !sent && self.sink.is_some() && self.state.link == AgentLink::Connected {
            self.state.link = AgentLink::SendFailed;
        }
        sent
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::types::apply_decider;
    use crate::identity::Same;
    use crate::ui::store::test_support::LiveFixture;

    #[test]
    fn dispatch_reaches_the_sink() {
        let (tx, mut rx) = crate::ui::store::test_support::command_channel();
        let mut store = AgentStore::detached().with_sink(tx);

        assert!(store.dispatch(Action::Cancel));
        assert_eq!(agent_error(store.state()), None);
        assert!(matches!(rx.try_recv().unwrap(), Action::Cancel));
    }

    #[test]
    fn dispatch_to_a_closed_sink_returns_state_with_the_error() {
        let (tx, rx) = crate::ui::store::test_support::command_channel();
        drop(rx);
        let mut store = AgentStore::detached().with_sink(tx);

        assert!(!store.dispatch(Action::Cancel));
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

        assert!(!store.dispatch(Action::Cancel));
        assert_eq!(agent_error(store.state()), None);
    }

    type Act = Box<dyn FnOnce(&mut AgentStore) -> bool>;
    type Repeatable = Box<dyn Fn(&mut AgentStore) -> bool>;

    /// Runs `act` on a store over a real root Session and returns what the Agent received, with
    /// that root's id.
    fn sent(
        act: impl FnOnce(&mut AgentStore) -> bool,
    ) -> (bool, Option<(Uuid, Action)>, AgentStore, Uuid) {
        let fixture = LiveFixture::new();
        let root = fixture.view.observe().id();
        let (tx, mut rx) = crate::ui::store::test_support::command_channel();
        let mut store = AgentStore::new(fixture.view.clone(), tx);
        let reached = act(&mut store);
        (reached, rx.try_recv_to().ok(), store, root)
    }

    fn rule(text: &str) -> PermissionRule {
        PermissionRule::try_from(text.to_owned()).unwrap()
    }

    #[test]
    fn each_action_sends_a_request_to_the_root_or_the_addressed_session() {
        let id = Uuid::new_v4();
        let turn = Uuid::new_v4();
        let setting = Setting::Theme("dracula".into());
        // `None` is the root.
        let cases: Vec<(Act, Option<Uuid>, Action)> = vec![
            (Box::new(|s| s.cancel(None)), None, Action::Cancel),
            (
                Box::new(move |s| s.cancel(Some(id))),
                Some(id),
                Action::Cancel,
            ),
            (
                Box::new(|s| s.set_mode("plan".into())),
                None,
                Action::SetMode("plan".into()),
            ),
            (
                Box::new(move |s| s.ack_restoration(id, vec![turn])),
                None,
                Action::AcknowledgeRestoration {
                    session_id: id,
                    turn_ids: vec![turn],
                },
            ),
            (
                Box::new(|s| s.add_shell_rule(rule("make"))),
                None,
                Action::AddSessionShellRules(vec![rule("make")]),
            ),
            (
                Box::new(|s| s.remove_shell_rule(rule("make"))),
                None,
                Action::RemoveSessionShellRule(rule("make")),
            ),
            (
                Box::new({
                    let setting = setting.clone();
                    move |s| s.set_setting(setting)
                }),
                None,
                Action::SetSetting(setting),
            ),
        ];
        for (act, target, expected) in cases {
            let (reached, request, store, root) = sent(act);
            assert!(reached);
            assert_eq!(request, Some((target.unwrap_or(root), expected)));
            assert_eq!(agent_error(store.state()), None);
        }
    }

    #[test]
    fn every_request_gets_a_fresh_request_id() {
        let fixture = LiveFixture::new();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut store = AgentStore::new(fixture.view.clone(), tx);

        assert!(store.set_mode("plan".into()));
        assert!(store.set_mode("plan".into()));

        let ids: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
            .map(|command| match command {
                Command::Request { request_id, .. } => request_id,
                other => panic!("expected a request, got {other:?}"),
            })
            .collect();
        assert_eq!(ids.len(), 2);
        assert_ne!(ids[0], ids[1]);
    }

    #[test]
    fn each_action_reports_a_closed_link() {
        let id = Uuid::new_v4();
        let actions: Vec<Repeatable> = vec![
            Box::new(|s| s.cancel(None)),
            Box::new(move |s| s.cancel(Some(id))),
            Box::new(|s| s.set_mode("plan".into())),
            Box::new(move |s| s.ack_restoration(id, vec![])),
            Box::new(|s| s.add_shell_rule(rule("make"))),
            Box::new(|s| s.remove_shell_rule(rule("make"))),
            Box::new(|s| s.set_setting(Setting::Theme("dracula".into()))),
        ];
        for act in actions {
            let (tx, rx) = crate::ui::store::test_support::command_channel();
            drop(rx);
            let mut store = AgentStore::detached().with_sink(tx);
            assert!(!act(&mut store));
            assert_eq!(
                agent_error(store.state()),
                Some(AGENT_COMMAND_CHANNEL_CLOSED_ERROR)
            );
        }
    }

    #[test]
    fn mode_is_the_sessions_once_published_else_the_startup_mode() {
        let fixture = LiveFixture::new();
        let (tx, _rx) = crate::ui::store::test_support::command_channel();
        let store = AgentStore::new(fixture.view.clone(), tx);
        let published = fixture.live.session().live().mode().to_owned();

        assert_eq!(mode(&AgentStore::detached(), "startup"), "startup");
        let shown = mode(&store, "startup");
        assert_eq!(
            shown,
            if published.is_empty() {
                "startup"
            } else {
                &published
            }
        );
    }

    #[test]
    fn model_name_is_pending_then_the_sessions_then_the_startup_name() {
        let fixture = LiveFixture::new();
        let (tx, _rx) = crate::ui::store::test_support::command_channel();
        let mut store = AgentStore::new(fixture.view.clone(), tx);
        let spell: fn(&ModelId) -> String = |model| model.to_string();
        let current = fixture.live.session().settings().model.clone();

        assert_eq!(
            model_name(&AgentStore::detached(), "startup", spell),
            "startup"
        );
        assert_eq!(model_name(&store, "startup", spell), current.to_string());

        let other: ModelId = if current.to_string() == "openai/gpt-5.5" {
            "openai/gpt-6.1-sol"
        } else {
            "openai/gpt-5.5"
        }
        .parse()
        .unwrap();
        store.pin_root();
        store.set_model(other.clone(), None);
        assert_eq!(model_name(&store, "startup", spell), other.to_string());
        let bare: fn(&ModelId) -> String = |model| model.model().to_string();
        assert_eq!(
            model_name(&store, "startup", bare),
            other.model().to_string()
        );
    }

    /// `session` with a checklist, a change `LiveSession::publish` keeps.
    fn with_todo(session: &Session, content: &str) -> Session {
        let mut next = session.clone();
        apply_decider(&mut next, |s| {
            s.replace_todos(vec![crate::agent::todo::TodoItem {
                content: content.into(),
                status: crate::agent::todo::TodoStatus::Todo,
            }])
        })
        .unwrap();
        next
    }

    #[test]
    fn select_reads_the_pinned_root_until_the_next_pin() {
        let mut fixture = LiveFixture::new();
        let view = fixture.view.clone();
        let (tx, _rx) = crate::ui::store::test_support::command_channel();
        let mut store = AgentStore::new(view, tx);
        store.pin_root();
        let pinned = fixture.live.session().clone();

        let next = with_todo(&pinned, "later");
        fixture.live.replace_session_for_test(&next);
        assert!(!next.same(&pinned));

        assert!(store.select(|session| session.same(&pinned)).unwrap());
        store.pin_root();
        assert!(store.select(|session| session.same(&next)).unwrap());
    }

    #[test]
    fn select_returns_the_latest_root() {
        let mut fixture = LiveFixture::new();
        let view = fixture.view.clone();
        let (tx, _rx) = crate::ui::store::test_support::command_channel();
        let store = AgentStore::new(view, tx);
        assert_eq!(
            store.select(|session| session.id()),
            Some(fixture.live.session().id())
        );

        let next = with_todo(fixture.live.session(), "later");
        assert!(!next.same(fixture.live.session()));
        fixture.live.replace_session_for_test(&next);

        assert!(store.select(|session| session.same(&next)).unwrap());
        assert!(!store.is_closed());
        drop(fixture.live);
        assert!(store.is_closed());
        assert_eq!(AgentStore::detached().select(|session| session.id()), None);
    }
}
