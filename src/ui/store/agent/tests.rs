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
fn a_submission_sends_its_text_as_one_request_to_the_root() {
    use crate::ui::store::agent::SubmissionSource;
    let (mut store, mut rx, fixture, _, _) = waiting_store(true);

    let id = store
        .submit(
            "hi".into(),
            SubmissionSource::Composer { draft: "hi".into() },
        )
        .unwrap();

    let (to, action) = rx.try_recv_to().unwrap();
    assert_eq!(to, fixture.live.session().id());
    assert_eq!(
        action,
        Action::SubmitComposer {
            submission_id: id,
            text: "hi".into(),
        }
    );
    assert!(rx.try_recv_to().is_err());
}

#[test]
fn a_root_cancel_is_one_request_naming_the_roots_latest_turn() {
    let (mut store, mut rx, fixture, _, _) = waiting_store(true);

    assert!(store.cancel(None));

    let (to, action) = rx.try_recv_to().unwrap();
    assert_eq!(to, fixture.live.session().id());
    assert_eq!(
        action,
        crate::ui::store::test_support::cancel_of(fixture.live.session())
    );
    assert!(rx.try_recv_to().is_err());
}

#[test]
fn a_cancel_to_an_unknown_child_names_the_nil_turn() {
    let (mut store, mut rx, _fixture, _, _) = waiting_store(true);
    let child = Uuid::new_v4();

    assert!(store.cancel(Some(child)));

    assert_eq!(
        rx.try_recv_to().unwrap(),
        (
            child,
            Action::Cancel {
                turn_id: Uuid::nil()
            }
        )
    );
    assert!(rx.try_recv_to().is_err());
}

/// One action over the root's `(root, call, question)` ids: whether it was accepted, and the
/// action it must send.
type Row = Box<dyn Fn(Uuid, Uuid, Uuid) -> (Repeatable, Action)>;

#[test]
fn each_other_action_sends_exactly_one_request_to_the_root() {
    use crate::agent::protocol::{Decision, QuestionId, QuestionResponse};
    use crate::agent::question::QuestionReply;
    // Each row says whether a call waits for approval: the question shows only without one.
    let rows: Vec<(bool, Row)> = vec![
        (
            true,
            Box::new(|_, _, _| {
                (
                    Box::new(|s| s.set_model("openai/gpt-5.5".parse().unwrap(), None)),
                    Action::SetModel("openai/gpt-5.5".parse().unwrap()),
                )
            }),
        ),
        (
            true,
            Box::new(|_, _, _| {
                (
                    Box::new(|s| s.set_mode("plan".into())),
                    Action::SetMode("plan".into()),
                )
            }),
        ),
        (
            true,
            Box::new(|_, _, _| {
                let id = Uuid::new_v4();
                (
                    Box::new(move |s| s.ack_restoration(id, vec![])),
                    Action::AcknowledgeRestoration {
                        session_id: id,
                        turn_ids: vec![],
                    },
                )
            }),
        ),
        (
            true,
            Box::new(|_, _, _| {
                (
                    Box::new(|s| s.add_shell_rule(rule("make"))),
                    Action::AddSessionShellRules(vec![rule("make")]),
                )
            }),
        ),
        (
            true,
            Box::new(|_, _, _| {
                (
                    Box::new(|s| s.remove_shell_rule(rule("make"))),
                    Action::RemoveSessionShellRule(rule("make")),
                )
            }),
        ),
        (
            true,
            Box::new(|_, _, _| {
                (
                    Box::new(|s| s.set_setting(Setting::Theme("dracula".into()))),
                    Action::SetSetting(Setting::Theme("dracula".into())),
                )
            }),
        ),
        (
            true,
            Box::new(|_, call, _| {
                (
                    Box::new(move |s| s.decide(call, Decision::Approve { note: None })),
                    Action::ToolApproval {
                        tool_item_id: call,
                        decision: Decision::Approve { note: None },
                    },
                )
            }),
        ),
        (
            false,
            Box::new(|root, _, question| {
                let response = move || QuestionResponse {
                    id: QuestionId {
                        session_id: root,
                        tool_item_id: question,
                    },
                    reply: QuestionReply::Declined {},
                };
                (
                    Box::new(move |s| s.reply(response()) == ReplyOutcome::Sent),
                    Action::QuestionResponse(response()),
                )
            }),
        ),
    ];
    for (index, (approval, row)) in rows.iter().enumerate() {
        let (mut store, mut rx, fixture, call, question) = waiting_store(*approval);
        let root = fixture.live.session().id();
        let (act, expected) = row(root, call, question);
        assert!(act(&mut store), "row {index}: {expected:?}");
        assert_eq!(rx.try_recv_to().unwrap(), (root, expected), "row {index}");
        assert!(rx.try_recv_to().is_err(), "row {index}");
    }
}

/// The turn override the UI writes over `store`'s Session: Interrupted until the turn inputs
/// change.
fn interrupted(store: &AgentStore) -> TurnState {
    TurnState::default().reduce(TurnAction::Override(TurnOverride {
        summary: TurnSummary::Interrupted,
        inputs: store.select(TurnInputs::of),
        replies_settled: replies_settled(store.state()),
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
