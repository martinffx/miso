//! The Agent Store: the UI's one seam to the Agent. It reads the latest Session the Agent
//! published, sends the Agent Commands, and records that the Agent is gone.

use crate::agent::live_session::SessionView;
use crate::agent::protocol::Command;
use crate::agent::shell_permissions::PermissionRule;
use crate::agent::types::Session;
use crate::agent::types::{RestoredUserTurn, TurnId};
use crate::config::{ModelId, Setting};
use crate::ui::realm::types::AwaitingSubmission;
use std::collections::HashSet;
use tokio::sync::mpsc;
use uuid::Uuid;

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
    /// Restored user turns on their way back to the Composer.
    restorations: Restorations,
}

/// Restored user turns offered by the published Sessions: buffered until no submission is
/// awaiting, then taken once. Turns are keyed by Session and turn id, so a skipped or repeated
/// version neither loses nor duplicates them.
#[derive(Debug, Clone, Default)]
struct Restorations {
    buffered: Vec<(Uuid, Vec<RestoredUserTurn>)>,
    inserted: HashSet<(Uuid, TurnId)>,
}

/// What `take_restorations` handed out: the text to put in the Composer and the turn ids to
/// acknowledge to the Agent.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct TakenRestorations {
    /// The restored text, in order.
    pub(crate) text: Vec<String>,
    /// The turn ids to acknowledge, by Session.
    pub(crate) acknowledgements: Vec<(Uuid, Vec<TurnId>)>,
}

/// Selector: the Agent can no longer be reached.
pub(crate) fn agent_gone(state: &AgentState) -> bool {
    state.link != AgentLink::Connected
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

    /// Cancels the active work of `session` (the root Session when none) and says whether the
    /// Cancel reached the Agent.
    pub(crate) fn cancel(&mut self, session: Option<Uuid>) -> bool {
        self.dispatch(match session {
            Some(session_id) => Command::SessionCommand {
                session_id,
                command: Box::new(Command::Cancel),
            },
            None => Command::Cancel,
        })
    }

    /// Asks the Agent to switch to the prompt Mode `mode` and says whether it reached the Agent.
    pub(crate) fn set_mode(&mut self, mode: String) -> bool {
        self.dispatch(Command::SetMode(mode))
    }

    /// Tells the Agent the restored text of `turn_ids` is in the Composer.
    pub(crate) fn ack_restoration(&mut self, session_id: Uuid, turn_ids: Vec<TurnId>) -> bool {
        self.dispatch(Command::AcknowledgeRestoration {
            session_id,
            turn_ids,
        })
    }

    /// Buffers the restored turns of `session_id` that are neither buffered nor inserted yet.
    /// Returns whether any were new.
    pub(crate) fn offer_restorations<'a>(
        &mut self,
        session_id: Uuid,
        turns: impl IntoIterator<Item = &'a RestoredUserTurn>,
    ) -> bool {
        let restorations = &mut self.state.restorations;
        let fresh: Vec<RestoredUserTurn> = turns
            .into_iter()
            .filter(|turn| {
                !restorations.inserted.contains(&(session_id, turn.turn_id))
                    && !restorations.buffered.iter().any(|(id, buffered)| {
                        *id == session_id
                            && buffered.iter().any(|other| other.turn_id == turn.turn_id)
                    })
            })
            .cloned()
            .collect();
        let any = !fresh.is_empty();
        if any {
            restorations.buffered.push((session_id, fresh));
        }
        any
    }

    /// Empties the buffer, marking each turn inserted once. Nothing is taken while a submission
    /// is awaiting: the buffered turns land after its settle.
    pub(crate) fn take_restorations(&mut self) -> TakenRestorations {
        if awaiting(&self.state).is_some() {
            return TakenRestorations::default();
        }
        let restorations = &mut self.state.restorations;
        let batches = std::mem::take(&mut restorations.buffered);
        let mut text = Vec::new();
        for (session_id, turns) in &batches {
            for turn in turns {
                if restorations.inserted.insert((*session_id, turn.turn_id)) {
                    text.extend(turn.items.iter().cloned());
                }
            }
        }
        let acknowledgements = batches
            .into_iter()
            .map(|(session_id, turns)| {
                (session_id, turns.iter().map(|turn| turn.turn_id).collect())
            })
            .collect();
        TakenRestorations {
            text,
            acknowledgements,
        }
    }

    /// Adds `rule` to the root Session's shell Permission Rules.
    pub(crate) fn add_shell_rule(&mut self, rule: PermissionRule) -> bool {
        self.dispatch(Command::AddSessionShellRules(vec![rule]))
    }

    /// Removes `rule` from the root Session's shell Permission Rules.
    pub(crate) fn remove_shell_rule(&mut self, rule: PermissionRule) -> bool {
        self.dispatch(Command::RemoveSessionShellRule(rule))
    }

    /// Asks the Agent to save `setting` to `miso.toml`.
    pub(crate) fn set_setting(&mut self, setting: Setting) -> bool {
        self.dispatch(Command::SetSetting(setting))
    }

    /// Sends `command` and says whether it reached the Agent. If the Agent is gone, the link
    /// says so. A store with no sink delivers nothing and reports no error.
    fn dispatch(&mut self, command: Command) -> bool {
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
    use crate::ui::realm::types::SubmissionSource as AwaitingSource;
    use crate::ui::store::test_support::LiveFixture;

    fn restored(text: &str) -> RestoredUserTurn {
        RestoredUserTurn {
            turn_id: TurnId::new_v4(),
            items: vec![text.to_string()],
        }
    }

    #[test]
    fn a_restoration_is_inserted_once() {
        let mut store = AgentStore::detached();
        let (session, a) = (Uuid::new_v4(), restored("a"));
        assert!(store.offer_restorations(session, std::slice::from_ref(&a)));
        assert!(!store.offer_restorations(session, std::slice::from_ref(&a)));
        let taken = store.take_restorations();
        assert_eq!(taken.text, ["a"]);
        assert_eq!(taken.acknowledgements, [(session, vec![a.turn_id])]);
        assert!(!store.offer_restorations(session, std::slice::from_ref(&a)));
        assert_eq!(store.take_restorations(), TakenRestorations::default());
    }

    #[test]
    fn the_same_turn_id_in_another_session_is_new() {
        let mut store = AgentStore::detached();
        let a = restored("a");
        assert!(store.offer_restorations(Uuid::new_v4(), std::slice::from_ref(&a)));
        assert!(store.offer_restorations(Uuid::new_v4(), std::slice::from_ref(&a)));
    }

    #[test]
    fn restorations_are_held_while_a_submission_awaits_and_taken_after() {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut store = AgentStore::detached().with_sink(tx);
        let (session, a) = (Uuid::new_v4(), restored("a"));
        let id = store
            .submit("hi".into(), AwaitingSource::Picker)
            .expect("the Agent is there");
        assert!(store.offer_restorations(session, std::slice::from_ref(&a)));

        assert_eq!(store.take_restorations(), TakenRestorations::default());
        store.settle(id);
        assert_eq!(store.take_restorations().text, ["a"]);
    }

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

    type Action = Box<dyn FnOnce(&mut AgentStore) -> bool>;
    type Repeatable = Box<dyn Fn(&mut AgentStore) -> bool>;

    fn sent(act: impl FnOnce(&mut AgentStore) -> bool) -> (bool, Option<Command>, AgentStore) {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut store = AgentStore::detached().with_sink(tx);
        let reached = act(&mut store);
        (reached, rx.try_recv().ok(), store)
    }

    fn rule(text: &str) -> PermissionRule {
        PermissionRule::try_from(text.to_owned()).unwrap()
    }

    #[test]
    fn each_action_sends_its_command() {
        let id = Uuid::new_v4();
        let turn = Uuid::new_v4();
        let setting = Setting::Theme("dracula".into());
        let cases: Vec<(Action, Command)> = vec![
            (Box::new(|s| s.cancel(None)), Command::Cancel),
            (
                Box::new(move |s| s.cancel(Some(id))),
                Command::SessionCommand {
                    session_id: id,
                    command: Box::new(Command::Cancel),
                },
            ),
            (
                Box::new(|s| s.set_mode("plan".into())),
                Command::SetMode("plan".into()),
            ),
            (
                Box::new(move |s| s.ack_restoration(id, vec![turn])),
                Command::AcknowledgeRestoration {
                    session_id: id,
                    turn_ids: vec![turn],
                },
            ),
            (
                Box::new(|s| s.add_shell_rule(rule("make"))),
                Command::AddSessionShellRules(vec![rule("make")]),
            ),
            (
                Box::new(|s| s.remove_shell_rule(rule("make"))),
                Command::RemoveSessionShellRule(rule("make")),
            ),
            (
                Box::new({
                    let setting = setting.clone();
                    move |s| s.set_setting(setting)
                }),
                Command::SetSetting(setting),
            ),
        ];
        for (act, expected) in cases {
            let (reached, command, store) = sent(act);
            assert!(reached);
            assert_eq!(command, Some(expected));
            assert_eq!(agent_error(store.state()), None);
        }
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
            let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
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
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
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
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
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
