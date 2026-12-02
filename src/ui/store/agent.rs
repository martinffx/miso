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
        if !sent && self.sink.is_some() && self.state.link == AgentLink::Connected {
            self.state.link = AgentLink::SendFailed;
        }
        sent
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::protocol::Reply;
    use crate::agent::types::apply_decider;
    use crate::identity::Same;
    use crate::ui::store::test_support::LiveFixture;
    use crate::ui::store::turn::{
        SessionTurnMemo, TurnAction, TurnInputs, TurnOverride, TurnState, TurnSummary, shown_turn,
    };

    #[test]
    fn a_cancel_reaches_the_sink() {
        let (tx, mut rx) = crate::ui::store::test_support::command_channel();
        let mut store = AgentStore::detached().with_sink(tx);

        assert!(store.cancel(None));
        assert_eq!(agent_error(store.state()), None);
        assert!(matches!(rx.try_recv().unwrap(), Action::Cancel { .. }));
    }

    #[test]
    fn a_cancel_to_a_closed_sink_returns_state_with_the_error() {
        let (tx, rx) = crate::ui::store::test_support::command_channel();
        drop(rx);
        let mut store = AgentStore::detached().with_sink(tx);

        assert!(!store.cancel(None));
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
    fn a_cancel_without_a_sink_reports_no_error() {
        let mut store = AgentStore::detached();

        assert!(!store.cancel(None));
        assert_eq!(agent_error(store.state()), None);
    }

    type Repeatable = Box<dyn Fn(&mut AgentStore) -> bool>;

    fn rule(text: &str) -> PermissionRule {
        PermissionRule::try_from(text.to_owned()).unwrap()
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

    /// A root Session with a question waiting for an answer and, when `approval`, a call waiting
    /// for approval (which shows first), a store over it, the commands it sends, and the call and
    /// question ids.
    fn waiting_store(
        approval: bool,
    ) -> (
        AgentStore,
        crate::ui::store::test_support::ActionReceiver,
        LiveFixture,
        Uuid,
        Uuid,
    ) {
        use crate::agent::types::{apply_certain_decider, apply_start_assistant_turn};
        let mut fixture = LiveFixture::new();
        let mut session = Session::default();
        session.set_id_for_test(fixture.live.session().id());
        apply_start_assistant_turn(&mut session).unwrap();
        let mut call = Uuid::nil();
        if approval {
            call = apply_decider(&mut session, |s| {
                s.append_provider_tool_call("fc", "call", "shell", r#"{"command":"pwd"}"#)
            })
            .unwrap();
            apply_decider(&mut session, |s| {
                s.prepare_provider_tool(
                    call,
                    crate::tool::GateRequest {
                        arguments: serde_json::json!({"command": "pwd"}),
                        approval: Some(crate::tool::ApprovalRequest {
                            shell: None,
                            title: "Run shell command".into(),
                            details: serde_json::json!({"command": "pwd"}),
                        }),
                        exclusive_resource: None,
                    },
                )
            })
            .unwrap();
        }
        let question = apply_decider(&mut session, |s| {
            s.append_provider_tool_call(
                "fq",
                "call_q",
                "question",
                r#"{"questions":[{"id":"q","question":"Choose?","options":[{"label":"Yes"}]}]}"#,
            )
        })
        .unwrap();
        apply_decider(&mut session, |s| s.ask_provider_question(question)).unwrap();
        assert!(apply_certain_decider(&mut session, |s| s.await_tool_response()));
        fixture.live.edit_for_test(|live| *live = session.clone());
        let (tx, rx) = crate::ui::store::test_support::command_channel();
        let mut store = AgentStore::new(fixture.view.clone(), tx);
        store.pin_root();
        store.observe_prompts();
        (store, rx, fixture, call, question)
    }

    #[test]
    fn a_cancel_names_the_latest_turn_of_the_session_it_targets() {
        use crate::ui::store::test_support::{cancel_of, child_with_outcome, publish_child};
        let (mut store, mut rx, mut fixture, _, _) = waiting_store(true);
        let root = fixture.live.session();
        let mut child = child_with_outcome(root, "inspect", None);
        child
            .turns_mut_for_test()
            .push(crate::ui::store::test_support::running_tool_turn(
                Uuid::new_v4(),
            ));
        publish_child(&mut fixture, &mut store, child.clone());

        assert!(store.cancel(None));
        assert!(store.cancel(Some(child.id())));

        let (_, of_root) = rx.try_recv_to().unwrap();
        let (to_child, of_child) = rx.try_recv_to().unwrap();
        assert_eq!(of_root, cancel_of(fixture.live.session()));
        assert_eq!(
            (to_child, of_child.clone()),
            (child.id(), cancel_of(&child))
        );
        assert_ne!(of_root, of_child);
    }

    #[test]
    fn each_action_sends_exactly_one_request_to_its_session() {
        use crate::agent::protocol::{Decision, QuestionId, QuestionResponse};
        use crate::agent::question::QuestionReply;
        use crate::ui::store::agent::SubmissionSource;
        let id = Uuid::new_v4();
        let nil = Uuid::nil();
        // `None` is the root.
        let cases = |root: Uuid,
                     call: Uuid,
                     question: Uuid|
         -> Vec<(Repeatable, Option<Uuid>, Action, bool)> {
            vec![
                (
                    Box::new(|s| {
                        s.submit(
                            "hi".into(),
                            SubmissionSource::Composer { draft: "hi".into() },
                        )
                        .is_some()
                    }),
                    None,
                    Action::SubmitComposer {
                        submission_id: nil,
                        text: String::new(),
                    },
                    true,
                ),
                (
                    Box::new(|s| s.cancel(None)),
                    None,
                    Action::Cancel { turn_id: nil },
                    true,
                ),
                (
                    Box::new(move |s| s.cancel(Some(id))),
                    Some(id),
                    Action::Cancel { turn_id: nil },
                    true,
                ),
                (
                    Box::new(|s| s.set_model("openai/gpt-5.5".parse().unwrap(), None)),
                    None,
                    Action::SetModel("openai/gpt-5.5".parse().unwrap()),
                    true,
                ),
                (
                    Box::new(|s| s.set_mode("plan".into())),
                    None,
                    Action::SetMode("plan".into()),
                    true,
                ),
                (
                    Box::new(move |s| s.ack_restoration(id, vec![])),
                    None,
                    Action::AcknowledgeRestoration {
                        session_id: id,
                        turn_ids: vec![],
                    },
                    true,
                ),
                (
                    Box::new(|s| s.add_shell_rule(rule("make"))),
                    None,
                    Action::AddSessionShellRules(vec![rule("make")]),
                    true,
                ),
                (
                    Box::new(|s| s.remove_shell_rule(rule("make"))),
                    None,
                    Action::RemoveSessionShellRule(rule("make")),
                    true,
                ),
                (
                    Box::new(|s| s.set_setting(Setting::Theme("dracula".into()))),
                    None,
                    Action::SetSetting(Setting::Theme("dracula".into())),
                    true,
                ),
                (
                    Box::new(move |s| s.decide(call, Decision::Approve { note: None })),
                    None,
                    Action::ToolApproval {
                        tool_item_id: call,
                        decision: Decision::Approve { note: None },
                    },
                    true,
                ),
                (
                    Box::new(move |s| {
                        s.reply(QuestionResponse {
                            id: QuestionId {
                                session_id: root,
                                tool_item_id: question,
                            },
                            reply: QuestionReply::Declined {},
                        }) == ReplyOutcome::Sent
                    }),
                    None,
                    Action::QuestionResponse(QuestionResponse {
                        id: QuestionId {
                            session_id: root,
                            tool_item_id: question,
                        },
                        reply: QuestionReply::Declined {},
                    }),
                    false,
                ),
            ]
        };
        let (_, _, fixture, call, question) = waiting_store(true);
        let count = cases(fixture.live.session().id(), call, question).len();
        for index in 0..count {
            // The question shows only without a call waiting for approval.
            let (_, _, _, approval) =
                cases(Uuid::nil(), Uuid::nil(), Uuid::nil()).swap_remove(index);
            let (mut store, mut rx, fixture, call, question) = waiting_store(approval);
            let root = fixture.live.session().id();
            let (act, target, expected, _) = cases(root, call, question).swap_remove(index);
            assert!(act(&mut store), "case {index}: {expected:?}");
            let (session, action) = rx.try_recv_to().unwrap();
            assert_eq!(session, target.unwrap_or(root));
            // A submission's id is fresh, so compare which action it is.
            assert_eq!(
                std::mem::discriminant(&action),
                std::mem::discriminant(&expected)
            );
            if matches!(expected, Action::SubmitComposer { .. }) {
                assert!(matches!(&action, Action::SubmitComposer { text, .. } if text == "hi"));
            } else if matches!(expected, Action::Cancel { .. }) {
                // A Cancel names the target's latest turn: the root's, or nil for a child the
                // store does not know.
                let named = match target {
                    None => crate::ui::store::test_support::cancel_of(fixture.live.session()),
                    Some(_) => expected,
                };
                assert_eq!(action, named);
            } else {
                assert_eq!(action, expected);
            }
            assert!(rx.try_recv_to().is_err());
        }
    }

    /// The turn override the UI writes over `store`'s Session: Interrupted until the turn inputs
    /// change.
    fn interrupted(store: &AgentStore) -> TurnState {
        let settled = replies_settled(store.state());
        TurnState::default().reduce(TurnAction::Override(TurnOverride {
            summary: TurnSummary::Interrupted,
            inputs: store.select(|session| TurnInputs::of(session, settled)),
        }))
    }

    fn shown(store: &AgentStore, state: &TurnState) -> TurnSummary {
        shown_turn(store, state, &mut SessionTurnMemo::default()).summary
    }

    fn rejected() -> Reply {
        Reply::Rejected {
            reason: crate::agent::types::event::Rejection::Blank,
        }
    }

    fn submit_text(store: &mut AgentStore) -> bool {
        store
            .submit(
                "hi".into(),
                crate::ui::store::agent::SubmissionSource::Composer { draft: "hi".into() },
            )
            .is_some()
    }

    #[test]
    fn a_set_mode_reply_settling_leaves_an_interrupted_override_shown() {
        let (mut store, mut rx, _fixture, _, _) = waiting_store(true);
        let state = interrupted(&store);
        assert!(store.set_mode("plan".into()));
        rx.try_recv().unwrap();
        let id = rx.last_request_id().unwrap();
        store.drain_replies();
        assert_eq!(shown(&store, &state), TurnSummary::Interrupted);

        rx.reply_to(id, rejected());
        store.drain_replies();

        assert_eq!(shown(&store, &state), TurnSummary::Interrupted);
    }

    #[test]
    fn a_submit_reply_settling_lapses_an_interrupted_override() {
        let (mut store, mut rx, _fixture, _, _) = waiting_store(true);
        let state = interrupted(&store);
        assert!(submit_text(&mut store));
        rx.try_recv().unwrap();
        let id = rx.last_request_id().unwrap();
        store.drain_replies();
        assert_eq!(shown(&store, &state), TurnSummary::Interrupted);

        rx.reply_to(id, rejected());
        store.drain_replies();

        assert_eq!(shown(&store, &state), TurnSummary::AwaitingToolResponse);
    }

    #[test]
    fn a_submission_reply_is_handed_over_once_in_the_frame_it_settles() {
        let (mut store, mut rx, _fixture, _, _) = waiting_store(true);
        assert!(submit_text(&mut store));
        let Action::SubmitComposer { submission_id, .. } = rx.try_recv().unwrap() else {
            panic!("expected SubmitComposer");
        };
        let id = rx.last_request_id().unwrap();
        assert!(store.drain_replies().submission.is_none());

        rx.reply_to(id, rejected());
        let settled = store.drain_replies();

        assert_eq!(settled.submission, Some((submission_id, rejected())));
        assert!(store.drain_replies().submission.is_none());
    }

    #[test]
    fn only_a_refused_cancel_to_the_root_is_flagged() {
        let (mut store, mut rx, _fixture, _, _) = waiting_store(true);
        for (reply, refused) in [
            (rejected(), true),
            (
                Reply::Accepted {
                    seqs: std::ops::RangeInclusive::new(1, 0),
                    outcome: None,
                },
                false,
            ),
        ] {
            assert!(store.cancel(None));
            rx.try_recv().unwrap();
            let id = rx.last_request_id().unwrap();
            rx.reply_to(id, reply);
            assert_eq!(store.drain_replies().cancel_refused, refused);
        }
    }

    #[test]
    fn a_dropped_reply_sender_lapses_an_interrupted_override() {
        let (mut store, rx, _fixture, _, _) = waiting_store(true);
        let state = interrupted(&store);
        assert!(store.cancel(None));
        drop(rx);

        store.drain_replies();

        assert_eq!(shown(&store, &state), TurnSummary::AwaitingToolResponse);
    }

    #[test]
    fn a_closed_link_fails_every_pending_request() {
        let (mut store, mut rx, _fixture, _, _) = waiting_store(true);
        let state = interrupted(&store);
        assert!(store.cancel(None));
        assert!(store.cancel(None));
        rx.try_recv().unwrap();
        let first = rx.last_request_id().unwrap();
        rx.try_recv().unwrap();
        let second = rx.last_request_id().unwrap();

        store.fail_pending_replies();

        assert_eq!(shown(&store, &state), TurnSummary::AwaitingToolResponse);
        // A request left pending would settle here and lapse the override written after the fail.
        let fresh = interrupted(&store);
        rx.reply_to(first, rejected());
        rx.reply_to(second, rejected());
        store.drain_replies();
        assert_eq!(shown(&store, &fresh), TurnSummary::Interrupted);
    }

    #[test]
    fn a_closed_link_failing_only_a_set_mode_leaves_the_override_shown() {
        let (mut store, _rx, _fixture, _, _) = waiting_store(true);
        let state = interrupted(&store);
        assert!(store.set_mode("plan".into()));

        store.fail_pending_replies();

        assert_eq!(shown(&store, &state), TurnSummary::Interrupted);
    }

    #[test]
    fn a_reply_to_a_child_addressed_cancel_leaves_an_interrupted_override_shown() {
        let (mut store, mut rx, _fixture, _, _) = waiting_store(true);
        let state = interrupted(&store);
        assert!(store.cancel(Some(Uuid::new_v4())));
        rx.try_recv().unwrap();
        let id = rx.last_request_id().unwrap();

        rx.reply_to(id, rejected());
        assert!(!store.drain_replies().moved);

        assert_eq!(shown(&store, &state), TurnSummary::Interrupted);
    }

    #[test]
    fn each_actions_root_reply_lapses_an_interrupted_override_only_if_it_bears_an_outcome() {
        use crate::agent::protocol::{Decision, QuestionId, QuestionResponse};
        use crate::agent::question::QuestionReply;
        type Act = Box<dyn Fn(&mut AgentStore, Uuid, Uuid) -> bool>;
        let id = Uuid::new_v4();
        // (name, needs an approval waiting, acts given the call and question ids, lapses)
        let cases: Vec<(&str, bool, Act, bool)> = vec![
            ("submit", true, Box::new(|s, _, _| submit_text(s)), true),
            ("cancel", true, Box::new(|s, _, _| s.cancel(None)), true),
            (
                "approval",
                true,
                Box::new(|s, call, _| s.decide(call, Decision::Approve { note: None })),
                true,
            ),
            (
                "question",
                false,
                Box::new(|s, _, question| {
                    let session_id = s.select(Session::id).unwrap();
                    s.reply(QuestionResponse {
                        id: QuestionId {
                            session_id,
                            tool_item_id: question,
                        },
                        reply: QuestionReply::Declined {},
                    }) == ReplyOutcome::Sent
                }),
                true,
            ),
            (
                "set mode",
                true,
                Box::new(|s, _, _| s.set_mode("plan".into())),
                false,
            ),
            (
                "set model",
                true,
                Box::new(|s, _, _| s.set_model("openai/gpt-5.5".parse().unwrap(), None)),
                false,
            ),
            (
                "acknowledge restoration",
                true,
                Box::new(move |s, _, _| s.ack_restoration(id, vec![])),
                false,
            ),
            (
                "add shell rule",
                true,
                Box::new(|s, _, _| s.add_shell_rule(rule("make"))),
                false,
            ),
            (
                "remove shell rule",
                true,
                Box::new(|s, _, _| s.remove_shell_rule(rule("make"))),
                false,
            ),
            (
                "set setting",
                true,
                Box::new(|s, _, _| s.set_setting(Setting::Theme("dracula".into()))),
                false,
            ),
        ];
        for (name, approval, act, lapses) in cases {
            let (mut store, mut rx, _fixture, call, question) = waiting_store(approval);
            let state = interrupted(&store);
            assert!(act(&mut store, call, question), "{name}");
            rx.try_recv().unwrap();
            let request = rx.last_request_id().unwrap();

            rx.reply_to(request, rejected());
            store.drain_replies();

            let expected = if lapses {
                TurnSummary::AwaitingToolResponse
            } else {
                TurnSummary::Interrupted
            };
            assert_eq!(shown(&store, &state), expected, "{name}");
        }
    }

    #[test]
    fn a_request_that_did_not_reach_the_agent_keeps_no_pending_reply() {
        let fixture = LiveFixture::new();
        let (tx, rx) = crate::ui::store::test_support::command_channel();
        drop(rx);
        let mut store = AgentStore::new(fixture.view.clone(), tx);
        store.pin_root();
        let state = interrupted(&store);

        assert!(!store.cancel(None));
        // A kept entry would settle as Failed here and lapse the override.
        store.drain_replies();

        assert_eq!(shown(&store, &state), TurnSummary::Interrupted);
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
