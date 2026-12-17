use super::*;
use crate::agent::protocol::Reply;
use crate::agent::types::apply_decider;
use crate::identity::Same;
use crate::ui::store::agent::remote::fake::FakeConnection;
use crate::ui::store::test_support::{ActionReceiver, LiveFixture, disconnect};
use crate::ui::store::turn::{
    SessionTurnMemo, TurnAction, TurnInputs, TurnOverride, TurnState, TurnSummary, shown_turn,
};

mod reply_loss;

#[test]
fn a_cancel_reaches_the_daemon() {
    let wire = FakeConnection::default();
    let mut rx = ActionReceiver::over(wire.clone());
    let mut store = crate::ui::store::test_support::detached_over(&wire);

    assert!(store.cancel(None));
    assert_eq!(agent_error(store.state()), None);
    assert!(matches!(rx.try_recv().unwrap(), Action::Cancel { .. }));
}

#[test]
fn a_cancel_after_the_connection_is_lost_returns_state_with_the_error() {
    let wire = FakeConnection::default();
    let mut store = crate::ui::store::test_support::detached_over(&wire);
    disconnect(&wire, &mut store);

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
fn a_cancel_before_any_turn_names_the_nil_turn_and_reports_no_error() {
    let wire = FakeConnection::default();
    let mut rx = ActionReceiver::over(wire.clone());
    let mut store = crate::ui::store::test_support::detached_over(&wire);
    let root = store.select(Session::id).unwrap();

    assert!(store.cancel(None));

    assert_eq!(
        rx.try_recv_to().unwrap(),
        (
            root,
            Action::Cancel {
                turn_id: Uuid::nil()
            }
        )
    );
    assert_eq!(agent_error(store.state()), None);
}

type Repeatable = Box<dyn Fn(&mut AgentStore) -> bool>;

fn mcp_rule(text: &str) -> crate::agent::mcp_permissions::McpRule {
    crate::agent::mcp_permissions::McpRule::try_from(text.to_owned()).unwrap()
}

fn rule(text: &str) -> PermissionRule {
    PermissionRule::try_from(text.to_owned()).unwrap()
}

#[test]
fn every_request_gets_a_fresh_request_id() {
    let fixture = LiveFixture::new();
    let mut store = fixture.store();

    assert!(store.set_mode("plan".into()));
    assert!(store.set_mode("plan".into()));

    let ids: Vec<_> = fixture.wire.sent().iter().map(|call| call.id).collect();
    assert_eq!(ids.len(), 2);
    assert_ne!(ids[0], ids[1]);
}

/// A root Session with a question waiting for an answer and, when `approval`, a call waiting
/// for approval (which shows first), a store over it, the commands it sends, and the call and
/// question ids.
fn waiting_store(approval: bool) -> (AgentStore, ActionReceiver, LiveFixture, Uuid, Uuid) {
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
                        subject: crate::tool::ApprovalSubject::Other,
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
    let rx = fixture.receiver();
    let mut store = fixture.store();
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
            SubmissionSource::Composer {
                draft: "hi".into(),
                kind: crate::ui::store::composer::DraftKind::Prompt,
                agent: None,
            },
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
                    Box::new(|s| s.remove_mcp_rule(mcp_rule("docs/search"))),
                    Action::RemoveSessionMcpRule(mcp_rule("docs/search")),
                )
            }),
        ),
        (
            true,
            Box::new(|_, _, _| (Box::new(|s| s.set_yolo(true)), Action::SetYolo(true))),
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
            crate::ui::store::agent::SubmissionSource::Composer {
                draft: "hi".into(),
                kind: crate::ui::store::composer::DraftKind::Prompt,
                agent: None,
            },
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

    store.drain_inbound();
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

    store.drain_inbound();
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

    store.drain_inbound();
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
        store.drain_inbound();
        assert_eq!(store.drain_replies().cancel_refused, refused);
    }
}

#[test]
fn a_dropped_connection_lapses_an_interrupted_override() {
    let (mut store, _rx, fixture, _, _) = waiting_store(true);
    let state = interrupted(&store);
    assert!(store.cancel(None));
    disconnect(&fixture.wire, &mut store);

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
    store.drain_inbound();
    rx.reply_to(second, rejected());
    store.drain_inbound();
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

    store.drain_inbound();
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
            "remove mcp rule",
            true,
            Box::new(|s, _, _| s.remove_mcp_rule(mcp_rule("docs/search"))),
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

        store.drain_inbound();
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
    let mut store = fixture.store();
    disconnect(&fixture.wire, &mut store);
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
        Box::new(|s| s.remove_mcp_rule(mcp_rule("docs/search"))),
        Box::new(|s| s.set_auto_approval(true)),
        Box::new(|s| s.set_setting(Setting::Theme("dracula".into()))),
    ];
    for act in actions {
        let wire = FakeConnection::default();
        let mut store = crate::ui::store::test_support::detached_over(&wire);
        disconnect(&wire, &mut store);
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
    let store = fixture.store();
    let published = fixture.live.session().live().mode().to_owned();

    let wire = FakeConnection::default();
    assert_eq!(
        mode(
            &crate::ui::store::test_support::detached_over(&wire),
            "startup"
        ),
        "startup"
    );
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
    let mut store = fixture.store();
    let spell: fn(&ModelId) -> String = |model| model.to_string();
    let current = fixture.live.session().settings().model.clone();

    // A Client always has the Session it attached to, so the startup name never shows.
    let wire = FakeConnection::default();
    assert_eq!(
        model_name(
            &crate::ui::store::test_support::detached_over(&wire),
            "startup",
            spell
        ),
        Session::default().settings().model.to_string()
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
    let mut store = fixture.store();
    store.pin_root();
    let pinned = store.root().unwrap().clone();

    let next = with_todo(fixture.live.session(), "later");
    fixture.replace(&next);
    store.drain_inbound();

    assert!(store.select(|session| session.same(&pinned)).unwrap());
    store.pin_root();
    assert!(!store.select(|session| session.same(&pinned)).unwrap());
    assert_eq!(store.select(todo_texts), Some(vec!["later".to_owned()]));
}

#[test]
fn a_publish_is_invisible_before_drain_inbound_and_visible_after() {
    let mut fixture = LiveFixture::new();
    let mut store = fixture.store();
    store.pin_root();

    let next = with_todo(fixture.live.session(), "later");
    fixture.replace(&next);
    store.pin_root();
    assert_eq!(
        store.select(todo_texts),
        Some(Vec::new()),
        "not yet drained"
    );

    store.drain_inbound();
    assert_eq!(store.select(todo_texts), Some(Vec::new()), "not yet pinned");

    store.pin_root();
    assert_eq!(store.select(todo_texts), Some(vec!["later".to_owned()]));
}

#[test]
fn a_restoration_not_in_the_first_snapshot_stays_hidden_until_entitled() {
    use crate::agent::protocol::Outcome;
    use crate::agent::types::RestoredUserTurn;
    use crate::agent::types::event::{SessionEvent, SessionField};
    let mut fixture = LiveFixture::new();
    let mut store = fixture.store();
    let mut rx = fixture.receiver();
    let restored = RestoredUserTurn {
        turn_id: Uuid::new_v4(),
        items: vec!["draft".to_owned()],
    };
    let event = SessionEvent::SessionSet(SessionField::Restorations(
        std::iter::once(restored.clone()).collect(),
    ));
    fixture.edit(|session| *session = session.fold(&event).unwrap());
    let shown = |store: &mut AgentStore| {
        store.drain_inbound();
        store.pin_root();
        store.select(|session| session.pending_restorations().len())
    };

    // Another Client's restoration: pending in the Session, not offered to this store.
    assert_eq!(shown(&mut store), Some(0));
    assert!(store.cancel(None));
    rx.try_recv().unwrap();
    let id = rx.last_request_id().unwrap();
    assert_eq!(shown(&mut store), Some(0));

    // Its own Cancel's reply names the restoration: now it is entitled.
    rx.reply_to(
        id,
        crate::ui::store::test_support::accepted(Outcome::Restored {
            turn_ids: vec![restored.turn_id],
        }),
    );
    assert_eq!(shown(&mut store), Some(1));
}

fn todo_texts(session: &Session) -> Vec<String> {
    session
        .todos()
        .iter()
        .map(|todo| todo.content.clone())
        .collect()
}

#[test]
fn select_reads_the_attached_root_and_a_lost_connection_closes_the_store() {
    let fixture = LiveFixture::new();
    let mut store = fixture.store();
    assert_eq!(
        store.select(|session| session.id()),
        Some(fixture.live.session().id())
    );
    assert!(!store.is_closed());

    disconnect(&fixture.wire, &mut store);

    assert!(store.is_closed());
    let wire = FakeConnection::default();
    assert_eq!(
        crate::ui::store::test_support::detached_over(&wire).select(Session::is_root_without_turns),
        Some(true)
    );
}

#[test]
fn auto_approval_reads_the_root_session_and_set_auto_approval_sends_action() {
    let mut fixture = LiveFixture::new();
    let mut rx = fixture.receiver();
    let mut store = fixture.store();

    assert!(!auto_approval(&crate::ui::store::test_support::detached()));
    assert!(!auto_approval(&store));

    fixture.edit(|session| {
        apply_decider(session, |s| s.set_auto_approval(true)).unwrap();
    });
    store.drain_inbound();
    store.pin_root();
    assert!(auto_approval(&store));

    assert!(store.set_auto_approval(false));
    let (to, action) = rx.try_recv_to().unwrap();
    assert_eq!(to, fixture.live.session().id());
    assert_eq!(action, Action::SetAutoApproval(false));
}

#[test]
fn set_auto_approval_unavailable_rejection_is_collected_without_moving_outcomes() {
    let fixture = LiveFixture::new();
    let mut rx = fixture.receiver();
    let mut store = fixture.store();
    store.pin_root();

    assert!(store.set_auto_approval(true));
    rx.try_recv().unwrap();
    let id = rx.last_request_id().unwrap();
    rx.reply_to(
        id,
        Reply::Rejected {
            reason: crate::agent::types::event::Rejection::AutoApprovalUnavailable(
                "set decision_model to use auto approval".into(),
            ),
        },
    );

    store.drain_inbound();
    let settled = store.drain_replies();
    assert!(!settled.moved);
    assert_eq!(replies_settled(store.state()), 0);
    assert_eq!(
        settled.auto_approval_unavailable,
        vec!["set decision_model to use auto approval".to_string()]
    );
}
