use super::*;
use crate::agent::protocol::AgentError;
use crate::agent::protocol::DecisionRejection;
use crate::agent::types::Session;
use crate::agent::types::{apply_certain_decider, apply_decider, apply_start_assistant_turn};
use crate::ui::store::test_support::LiveFixture;
use tokio::sync::mpsc::UnboundedReceiver;
use uuid::Uuid;

const QUESTION_INPUT: &str =
    r#"{"questions":[{"id":"q","question":"Choose?","options":[{"label":"Yes"}]}]}"#;

fn store() -> (AgentStore, UnboundedReceiver<Command>, LiveFixture) {
    let fixture = LiveFixture::new();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let mut store = AgentStore::new(fixture.view.clone(), tx);
    store.pin_root();
    (store, rx, fixture)
}

fn gate_request() -> crate::tool::GateRequest {
    crate::tool::GateRequest {
        arguments: serde_json::json!({"command": "pwd"}),
        approval: Some(crate::tool::ApprovalRequest {
            shell: None,
            title: "Run shell command".into(),
            details: serde_json::json!({"command": "pwd"}),
        }),
        exclusive_resource: None,
    }
}

/// A session whose response is complete with `calls` calls waiting for approval.
fn approving(calls: usize) -> (Session, Vec<ItemId>) {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let ids = (0..calls)
        .map(|index| {
            let id = apply_decider(&mut session, |s| {
                s.append_provider_tool_call(
                    format!("fc_{index}"),
                    format!("call_{index}"),
                    "shell",
                    r#"{"command":"pwd"}"#,
                )
            })
            .unwrap();
            apply_decider(&mut session, |s| {
                s.prepare_provider_tool(id, gate_request())
            })
            .unwrap();
            id
        })
        .collect();
    assert!(apply_certain_decider(&mut session, |s| s.await_tool_response()));
    (session, ids)
}

/// A session whose response is complete with `questions` asked questions.
fn asking(questions: usize) -> (Session, Vec<ItemId>) {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let ids = (0..questions)
        .map(|index| {
            let id = apply_decider(&mut session, |s| {
                s.append_provider_tool_call(
                    format!("fq_{index}"),
                    format!("call_q{index}"),
                    "question",
                    QUESTION_INPUT,
                )
            })
            .unwrap();
            apply_decider(&mut session, |s| s.ask_provider_question(id)).unwrap();
            id
        })
        .collect();
    assert!(apply_certain_decider(&mut session, |s| s.await_tool_response()));
    (session, ids)
}

/// Plays the Agent: publishes `root` with each of `children` listed, then has `store` pin it
/// and read what waits. Reports whether the head or the chip count moved.
fn publish(
    fixture: &mut LiveFixture,
    store: &mut AgentStore,
    root: &Session,
    children: &[&Session],
) -> bool {
    let waiting =
        |store: &AgentStore| (prompt_head(store.state()), sessions_waiting(store.state()));
    let before = waiting(store);
    fixture.live.edit_for_test(|live| {
        *live = root.clone();
        for child in children {
            live.live_mut().put_child((*child).clone());
        }
    });
    store.pin_root();
    store.observe_prompts();
    waiting(store) != before
}

/// The head's items as `(id, state)`: calls first, then questions.
fn head_items(store: &AgentStore) -> Option<(Owner, Vec<(ItemId, ItemState)>)> {
    prompt_head(store.state()).map(|head| {
        let items = head
            .calls
            .iter()
            .map(|(call, state)| (call.tool_item_id, *state))
            .chain(
                head.questions
                    .iter()
                    .map(|(question, state)| (question.id.tool_item_id, *state)),
            )
            .collect();
        (head.owner, items)
    })
}

fn approve() -> Decision {
    Decision::Approve { note: None }
}

fn deny() -> Decision {
    Decision::Deny { note: None }
}

fn answer(session: &Session, id: ItemId, reply: QuestionReply) -> QuestionResponse {
    QuestionResponse {
        id: QuestionId {
            session_id: session.id(),
            tool_item_id: id,
        },
        reply,
    }
}

#[test]
fn the_head_is_the_session_that_waited_first_and_survives_a_republish() {
    let (mut store, _rx, mut fixture) = store();
    let (child, child_ids) = approving(1);
    assert!(publish(
        &mut fixture,
        &mut store,
        &Session::default(),
        &[&child]
    ));
    assert_eq!(sessions_waiting(store.state()), 1);

    // The root joins later and queues behind the child.
    let (mut root, root_ids) = approving(1);
    root.set_id_for_test(fixture.live.session().id());
    assert!(publish(&mut fixture, &mut store, &root, &[&child]));
    assert_eq!(sessions_waiting(store.state()), 2);
    assert_eq!(
        head_items(&store),
        Some((
            Owner::Child(child.id()),
            vec![(child_ids[0], ItemState::Open)]
        ))
    );

    // Nothing moved: no change is reported.
    assert!(!publish(&mut fixture, &mut store, &root, &[&child]));

    // The child is done: the root takes over.
    assert!(publish(&mut fixture, &mut store, &root, &[]));
    assert_eq!(
        head_items(&store),
        Some((Owner::Root(root.id()), vec![(root_ids[0], ItemState::Open)]))
    );
}

#[test]
fn a_sent_decision_hides_the_call_at_once_and_a_rejection_reopens_it() {
    let (mut store, mut rx, mut fixture) = store();
    let (mut root, ids) = approving(2);
    root.set_id_for_test(fixture.live.session().id());
    publish(&mut fixture, &mut store, &root, &[]);

    assert!(store.decide(ids[0], approve()));
    assert_eq!(
        rx.try_recv().unwrap(),
        Command::SessionCommand {
            session_id: root.id(),
            command: Box::new(Command::ToolApproval {
                tool_item_id: ids[0],
                decision: approve()
            })
        }
    );
    assert_eq!(
        head_items(&store).unwrap().1,
        vec![(ids[0], ItemState::Sent), (ids[1], ItemState::Open)]
    );

    // The Agent refuses the decision: only that call is open again, and it is reported once.
    fixture.live.edit_for_test(|live| {
        live.live_mut().fail_prompt(
            PromptKey {
                session_id: root.id(),
                tool_item_id: ids[0],
            },
            PromptFailure::Decision(DecisionRejection::NotWaiting),
        )
    });
    store.pin_root();
    assert_eq!(store.take_prompt_failures().len(), 1);
    assert!(store.take_prompt_failures().is_empty());
    assert_eq!(
        head_items(&store).unwrap().1,
        vec![(ids[0], ItemState::Open), (ids[1], ItemState::Open)]
    );
}

#[test]
fn a_sent_mark_goes_when_the_session_stops_listing_the_call() {
    let (mut store, _rx, mut fixture) = store();
    let (mut root, ids) = approving(2);
    root.set_id_for_test(fixture.live.session().id());
    publish(&mut fixture, &mut store, &root, &[]);
    store.decide(ids[0], approve());

    apply_decider(&mut root, |s| {
        s.approve_provider_tool(ids[0], crate::agent::types::Approver::Manual { note: None })
    })
    .unwrap();
    publish(&mut fixture, &mut store, &root, &[]);

    assert_eq!(
        head_items(&store).unwrap().1,
        vec![(ids[1], ItemState::Open)]
    );
}

#[test]
fn decide_is_refused_for_a_closed_call_a_stranger_and_an_empty_queue() {
    let (mut store, mut rx, mut fixture) = store();
    assert!(!store.decide(Uuid::new_v4(), approve()));

    let (mut root, ids) = approving(2);
    root.set_id_for_test(fixture.live.session().id());
    publish(&mut fixture, &mut store, &root, &[]);
    assert!(store.decide(ids[0], approve()));
    rx.try_recv().unwrap();

    // Already sent, not listed, and sent again are all refused, sending nothing.
    assert!(!store.decide(ids[0], deny()));
    assert!(!store.decide(Uuid::new_v4(), deny()));
    assert!(rx.try_recv().is_err());
}

#[test]
fn decide_is_refused_for_a_call_of_a_session_that_is_not_the_head() {
    let (mut store, mut rx, mut fixture) = store();
    let (child, child_ids) = approving(1);
    let (mut root, root_ids) = approving(1);
    root.set_id_for_test(fixture.live.session().id());
    publish(&mut fixture, &mut store, &Session::default(), &[&child]);
    publish(&mut fixture, &mut store, &root, &[&child]);

    assert!(!store.decide(root_ids[0], approve()));
    assert!(rx.try_recv().is_err());

    // The head's own call is scoped to the child that owns it.
    assert!(store.decide(child_ids[0], deny()));
    let Command::SessionCommand { session_id, .. } = rx.try_recv().unwrap() else {
        panic!("a child's decision is scoped to the child");
    };
    assert_eq!(session_id, child.id());
}

#[test]
fn decide_to_a_gone_agent_marks_nothing_sent() {
    let (mut store, rx, mut fixture) = store();
    let (mut root, ids) = approving(1);
    root.set_id_for_test(fixture.live.session().id());
    publish(&mut fixture, &mut store, &root, &[]);
    drop(rx);

    assert!(!store.decide(ids[0], approve()));
    assert_eq!(
        head_items(&store).unwrap().1,
        vec![(ids[0], ItemState::Open)]
    );
}

#[test]
fn a_reply_is_sent_only_for_the_open_question_on_screen() {
    let (mut store, mut rx, mut fixture) = store();
    let (mut root, ids) = asking(2);
    root.set_id_for_test(fixture.live.session().id());
    publish(&mut fixture, &mut store, &root, &[]);
    let reply = || QuestionReply::Answered {
        answers: Default::default(),
    };

    // The second question is not the one on screen.
    assert_eq!(
        store.reply(answer(&root, ids[1], reply())),
        ReplyOutcome::Refused
    );
    assert_eq!(
        store.reply(answer(&root, Uuid::new_v4(), reply())),
        ReplyOutcome::Refused
    );
    assert!(rx.try_recv().is_err());

    assert_eq!(
        store.reply(answer(&root, ids[0], reply())),
        ReplyOutcome::Sent
    );
    assert!(matches!(
        rx.try_recv().unwrap(),
        Command::QuestionResponse(_)
    ));
    // Sent, so it is no longer the open one; the next question is shown.
    assert_eq!(
        store.reply(answer(&root, ids[0], reply())),
        ReplyOutcome::Refused
    );
    let head = prompt_head(store.state()).unwrap();
    let (shown, state) = head.shown_question().unwrap();
    assert_eq!((shown.id.tool_item_id, *state), (ids[1], ItemState::Open));
}

#[test]
fn a_reply_that_cannot_be_sent_offers_the_question_again_with_the_error() {
    let (mut store, rx, mut fixture) = store();
    let (mut root, ids) = asking(1);
    root.set_id_for_test(fixture.live.session().id());
    publish(&mut fixture, &mut store, &root, &[]);
    drop(rx);

    let outcome = store.reply(answer(
        &root,
        ids[0],
        QuestionReply::Answered {
            answers: Default::default(),
        },
    ));

    assert_eq!(outcome, ReplyOutcome::Failed { declined: false });
    assert_eq!(
        question_failure(store.state(), ids[0]),
        Some(super::super::AGENT_COMMAND_CHANNEL_CLOSED_ERROR)
    );
    assert_eq!(
        head_items(&store).unwrap().1,
        vec![(ids[0], ItemState::Open)]
    );
}

#[test]
fn a_question_failure_in_the_session_clears_the_sent_mark_and_keeps_its_text() {
    let (mut store, _rx, mut fixture) = store();
    let (mut root, ids) = asking(1);
    root.set_id_for_test(fixture.live.session().id());
    publish(&mut fixture, &mut store, &root, &[]);
    let sent = store.reply(answer(&root, ids[0], QuestionReply::Declined {}));
    assert_eq!(sent, ReplyOutcome::Sent);

    fixture.live.edit_for_test(|live| {
        live.live_mut().fail_prompt(
            PromptKey {
                session_id: root.id(),
                tool_item_id: ids[0],
            },
            PromptFailure::Question(AgentError::Other("save failed".into())),
        )
    });
    store.pin_root();
    assert_eq!(store.take_prompt_failures().len(), 1);

    assert_eq!(
        head_items(&store).unwrap().1,
        vec![(ids[0], ItemState::Open)]
    );
    assert!(question_failure(store.state(), ids[0]).is_some());

    // Sending the answer again drops the text.
    store.reply(answer(&root, ids[0], QuestionReply::Declined {}));
    assert_eq!(question_failure(store.state(), ids[0]), None);
}

#[test]
fn a_question_declined_with_the_agent_gone_stays_hidden_until_a_new_session() {
    let (mut store, rx, mut fixture) = store();
    let (mut root, ids) = asking(1);
    root.set_id_for_test(fixture.live.session().id());
    publish(&mut fixture, &mut store, &root, &[]);
    drop(rx);
    // The first send finds the Agent gone.
    store.dispatch(Command::Cancel);
    assert!(agent_gone(store.state()));

    let outcome = store.reply(answer(&root, ids[0], QuestionReply::Declined {}));

    assert_eq!(outcome, ReplyOutcome::Dismissed);
    assert_eq!(prompt_head(store.state()), None);
    assert_eq!(sessions_waiting(store.state()), 0);
    // A republish that still lists the question does not bring it back.
    publish(&mut fixture, &mut store, &root, &[]);
    assert_eq!(prompt_head(store.state()), None);

    store.clear_prompts();
    assert!(publish(&mut fixture, &mut store, &root, &[]));
    assert!(prompt_head(store.state()).is_some());
}

#[test]
fn declining_with_the_agent_gone_hides_every_waiting_session_until_a_new_session() {
    let (mut store, rx, mut fixture) = store();
    let (mut root, ids) = asking(2);
    root.set_id_for_test(fixture.live.session().id());
    let (child, _) = approving(1);
    publish(&mut fixture, &mut store, &root, &[&child]);
    drop(rx);
    store.dispatch(Command::Cancel);

    let outcome = store.reply(answer(&root, ids[0], QuestionReply::Declined {}));

    // Neither the root's other question nor the child's approval behind it takes over.
    assert_eq!(outcome, ReplyOutcome::Dismissed);
    assert_eq!(prompt_head(store.state()), None);
    assert_eq!(sessions_waiting(store.state()), 0);
    publish(&mut fixture, &mut store, &root, &[&child]);
    assert_eq!(prompt_head(store.state()), None);

    store.clear_prompts();
    publish(&mut fixture, &mut store, &root, &[&child]);
    assert_eq!(sessions_waiting(store.state()), 2);
}

#[test]
fn a_declined_reply_that_fails_to_send_hides_the_question_and_says_why() {
    let (mut store, rx, mut fixture) = store();
    let (mut root, ids) = asking(1);
    root.set_id_for_test(fixture.live.session().id());
    publish(&mut fixture, &mut store, &root, &[]);
    drop(rx);

    let outcome = store.reply(answer(&root, ids[0], QuestionReply::Declined {}));

    assert_eq!(outcome, ReplyOutcome::Failed { declined: true });
    assert_eq!(prompt_head(store.state()), None);
    assert!(question_failure(store.state(), ids[0]).is_some());
}

#[test]
fn a_new_session_forgets_the_queue_and_the_sent_marks() {
    let (mut store, _rx, mut fixture) = store();
    let (mut root, ids) = approving(1);
    root.set_id_for_test(fixture.live.session().id());
    publish(&mut fixture, &mut store, &root, &[]);
    store.decide(ids[0], approve());

    store.clear_prompts();

    assert_eq!(prompt_head(store.state()), None);
    assert_eq!(sessions_waiting(store.state()), 0);
    publish(&mut fixture, &mut store, &root, &[]);
    assert_eq!(
        head_items(&store).unwrap().1,
        vec![(ids[0], ItemState::Open)]
    );
}

#[test]
fn a_prompt_failure_is_offered_once_by_pointer_and_again_when_it_is_replaced() {
    let (mut store, _rx, mut fixture) = store();
    let key = PromptKey {
        session_id: fixture.live.session().id(),
        tool_item_id: Uuid::new_v4(),
    };
    let fail = |fixture: &mut LiveFixture, reason| {
        fixture.live.edit_for_test(|live| {
            live.live_mut()
                .fail_prompt(key, PromptFailure::Decision(reason))
        })
    };
    fail(&mut fixture, DecisionRejection::NotWaiting);
    store.pin_root();
    assert_eq!(store.take_prompt_failures().len(), 1);
    assert!(store.take_prompt_failures().is_empty());

    fail(&mut fixture, DecisionRejection::NotWaiting);
    store.pin_root();
    assert_eq!(store.take_prompt_failures().len(), 1);
}

#[test]
fn a_child_failure_is_offered_and_the_roots_entry_wins_for_the_same_prompt() {
    let (mut store, _rx, mut fixture) = store();
    let mut child = Session::default();
    let key = PromptKey {
        session_id: child.id(),
        tool_item_id: Uuid::new_v4(),
    };
    child
        .live_mut()
        .fail_prompt(key, PromptFailure::Decision(DecisionRejection::NotWaiting));
    fixture.live.edit_for_test(|live| {
        live.live_mut().put_child(child.clone());
    });
    store.pin_root();
    let fresh = store.take_prompt_failures();
    assert_eq!(fresh.len(), 1);
    assert_eq!(fresh[0].0, key);

    fixture.live.edit_for_test(|live| {
        live.live_mut().fail_prompt(
            key,
            PromptFailure::Decision(DecisionRejection::AlreadyDecided),
        )
    });
    store.pin_root();
    let fresh = store.take_prompt_failures();
    assert_eq!(fresh.len(), 1);
    assert_eq!(
        *fresh[0].1,
        PromptFailure::Decision(DecisionRejection::AlreadyDecided)
    );
}

#[test]
fn a_prompt_failure_that_leaves_and_returns_is_offered_again() {
    let (mut store, _rx, mut fixture) = store();
    let key = PromptKey {
        session_id: fixture.live.session().id(),
        tool_item_id: Uuid::new_v4(),
    };
    let with_failure = fixture.live.session().clone();
    fixture.live.edit_for_test(|live| {
        live.live_mut().fail_prompt(
            key,
            PromptFailure::Decision(DecisionRejection::RulesRefused),
        )
    });
    store.pin_root();
    let failing = fixture.live.session().clone();
    assert_eq!(store.take_prompt_failures().len(), 1);

    fixture
        .live
        .edit_for_test(|live| *live = with_failure.clone());
    store.pin_root();
    assert!(store.take_prompt_failures().is_empty());
    fixture.live.edit_for_test(|live| *live = failing.clone());
    store.pin_root();
    assert_eq!(store.take_prompt_failures().len(), 1);
}
