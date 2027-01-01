use super::*;
use crate::test_support::{
    ActionReceiver, LiveFixture, approving, approving_child, asking, disconnect,
};
use miso_core::protocol::AgentError;
use miso_core::protocol::Reply;
use miso_core::question::QuestionSelection;
use miso_core::types::Session;
use miso_core::types::apply_decider;
use miso_core::types::event::Rejection;
use uuid::Uuid;

/// The Agent answers the decision or reply sent for `tool_item_id` of `session_id` with
/// `reason`, and the store's drain reopens what it names. Returns how many it reopened.
fn reject_reply(
    store: &mut AgentStore,
    rx: &ActionReceiver,
    session_id: Uuid,
    tool_item_id: ItemId,
    reason: Rejection,
) -> usize {
    rx.reply_to_prompt(session_id, tool_item_id, Reply::Rejected { reason });
    store.drain_inbound();
    let failures = store.drain_replies().prompt_failures;
    store.reopen_prompts(&failures);
    failures.len()
}

fn store() -> (AgentStore, ActionReceiver, LiveFixture) {
    let fixture = LiveFixture::new();
    let rx = fixture.receiver();
    let mut store = fixture.store();
    store.pin_root();
    (store, rx, fixture)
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
    // The store follows the root it attached to: a Snapshot of another Session is not its root's.
    let mut root = root.clone();
    root.set_id_for_test(fixture.live.session().id());
    fixture.edit(|live| {
        *live = root;
        for child in children {
            live.live_mut().put_child((*child).clone());
        }
    });
    crate::test_support::drain_load(store);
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
    let (child, child_ids) = approving_child(fixture.live.session(), "worker");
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
        rx.try_recv_to().unwrap(),
        (
            root.id(),
            Action::ToolApproval {
                tool_item_id: ids[0],
                decision: approve()
            }
        )
    );
    assert_eq!(
        head_items(&store).unwrap().1,
        vec![(ids[0], ItemState::Sent), (ids[1], ItemState::Open)]
    );

    // The Agent refuses the decision: only that call is open again, and it is reported once.
    assert_eq!(
        reject_reply(&mut store, &rx, root.id(), ids[0], Rejection::NotWaiting),
        1
    );
    assert_eq!(store.drain_replies().prompt_failures, vec![]);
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
        s.approve_provider_tool(ids[0], miso_core::types::Approver::Manual { note: None })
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
    let (mut root, root_ids) = approving(1);
    root.set_id_for_test(fixture.live.session().id());
    let (child, child_ids) = approving_child(&root, "worker");
    publish(&mut fixture, &mut store, &Session::default(), &[&child]);
    publish(&mut fixture, &mut store, &root, &[&child]);

    assert!(!store.decide(root_ids[0], approve()));
    assert!(rx.try_recv().is_err());

    // The head's own call is scoped to the child that owns it.
    assert!(store.decide(child_ids[0], deny()));
    let (session_id, _) = rx.try_recv_to().unwrap();
    assert_eq!(session_id, child.id());
}

#[test]
fn decide_to_a_gone_agent_marks_nothing_sent() {
    let (mut store, _rx, mut fixture) = store();
    let (mut root, ids) = approving(1);
    root.set_id_for_test(fixture.live.session().id());
    publish(&mut fixture, &mut store, &root, &[]);
    disconnect(&fixture.wire, &mut store);

    assert!(!store.decide(ids[0], approve()));
    assert_eq!(
        head_items(&store).unwrap().1,
        vec![(ids[0], ItemState::Open)]
    );
}

fn yes() -> QuestionReply {
    QuestionReply::Answered {
        answers: [(
            "q".into(),
            QuestionSelection::Option {
                option_index: 0,
                note: None,
            },
        )]
        .into(),
    }
}

#[test]
fn a_reply_is_sent_only_for_the_open_question_on_screen() {
    let (mut store, mut rx, mut fixture) = store();
    let (mut root, ids) = asking(2);
    root.set_id_for_test(fixture.live.session().id());
    publish(&mut fixture, &mut store, &root, &[]);

    // The second question is not the one on screen.
    assert_eq!(
        store.reply(answer(&root, ids[1], yes())),
        ReplyOutcome::Refused
    );
    assert_eq!(
        store.reply(answer(&root, Uuid::new_v4(), yes())),
        ReplyOutcome::Refused
    );
    assert!(rx.try_recv().is_err());

    assert_eq!(
        store.reply(answer(&root, ids[0], yes())),
        ReplyOutcome::Sent
    );
    assert_eq!(
        rx.try_recv().unwrap(),
        Action::QuestionResponse(answer(&root, ids[0], yes()))
    );
    // Sent, so it is no longer the open one; the next question is shown.
    assert_eq!(
        store.reply(answer(&root, ids[0], yes())),
        ReplyOutcome::Refused
    );
    let head = prompt_head(store.state()).unwrap();
    let (shown, state) = head.shown_question().unwrap();
    assert_eq!((shown.id.tool_item_id, *state), (ids[1], ItemState::Open));
}

#[test]
fn a_reply_that_cannot_be_sent_offers_the_question_again_with_the_error() {
    let (mut store, _rx, mut fixture) = store();
    let (mut root, ids) = asking(1);
    root.set_id_for_test(fixture.live.session().id());
    publish(&mut fixture, &mut store, &root, &[]);
    disconnect(&fixture.wire, &mut store);

    let outcome = store.reply(answer(&root, ids[0], yes()));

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
fn a_rejected_answer_clears_the_sent_mark_and_keeps_its_text() {
    let (mut store, mut rx, mut fixture) = store();
    let (mut root, ids) = asking(1);
    root.set_id_for_test(fixture.live.session().id());
    publish(&mut fixture, &mut store, &root, &[]);
    let sent = store.reply(answer(&root, ids[0], QuestionReply::Declined {}));
    assert_eq!(sent, ReplyOutcome::Sent);
    rx.try_recv().unwrap();

    let refused = Rejection::QuestionFailed("save failed".into());
    assert_eq!(reject_reply(&mut store, &rx, root.id(), ids[0], refused), 1);

    assert_eq!(
        head_items(&store).unwrap().1,
        vec![(ids[0], ItemState::Open)]
    );
    assert_eq!(question_failure(store.state(), ids[0]), Some("save failed"));

    // Sending the answer again drops the text.
    store.reply(answer(&root, ids[0], QuestionReply::Declined {}));
    assert_eq!(question_failure(store.state(), ids[0]), None);
}

#[test]
fn a_failure_for_a_question_of_another_session_changes_nothing_here() {
    let (mut store, _rx, mut fixture) = store();
    let (mut root, ids) = asking(1);
    root.set_id_for_test(fixture.live.session().id());
    publish(&mut fixture, &mut store, &root, &[]);
    assert_eq!(
        store.reply(answer(&root, ids[0], QuestionReply::Declined {})),
        ReplyOutcome::Sent
    );

    // The Agent reports a refusal for a question of an earlier root Session.
    store.reopen_prompts(&[PromptFailure::Answer {
        id: QuestionId {
            session_id: Uuid::new_v4(),
            tool_item_id: Uuid::new_v4(),
        },
        reason: Rejection::QuestionFailed("stale".into()),
    }]);
    store.observe_prompts();

    assert_eq!(
        head_items(&store).unwrap().1,
        vec![(ids[0], ItemState::Sent)]
    );
    assert_eq!(question_failure(store.state(), ids[0]), None);
}

#[test]
fn a_plain_error_in_the_session_leaves_a_sent_decision_sent() {
    let (mut store, _rx, mut fixture) = store();
    let (mut root, ids) = approving(1);
    root.set_id_for_test(fixture.live.session().id());
    publish(&mut fixture, &mut store, &root, &[]);
    assert!(store.decide(ids[0], approve()));

    fixture.edit(|live| live.live_mut().set_error(AgentError::Other("boom".into())));
    store.drain_inbound();
    store.pin_root();
    store.observe_prompts();

    assert_eq!(
        head_items(&store).unwrap().1,
        vec![(ids[0], ItemState::Sent)]
    );
}

#[test]
fn a_question_declined_with_the_agent_gone_stays_hidden_until_a_new_session() {
    let (mut store, _rx, mut fixture) = store();
    let (mut root, ids) = asking(1);
    root.set_id_for_test(fixture.live.session().id());
    publish(&mut fixture, &mut store, &root, &[]);
    disconnect(&fixture.wire, &mut store);
    // The first send finds the Agent gone.
    store.cancel(None);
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
    let (mut store, _rx, mut fixture) = store();
    let (mut root, ids) = asking(2);
    root.set_id_for_test(fixture.live.session().id());
    let (child, _) = approving_child(&root, "worker");
    publish(&mut fixture, &mut store, &root, &[&child]);
    disconnect(&fixture.wire, &mut store);
    store.cancel(None);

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
    let (mut store, _rx, mut fixture) = store();
    let (mut root, ids) = asking(1);
    root.set_id_for_test(fixture.live.session().id());
    publish(&mut fixture, &mut store, &root, &[]);
    disconnect(&fixture.wire, &mut store);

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
fn a_rejected_child_decision_reopens_the_childs_call() {
    let (mut store, mut rx, mut fixture) = store();
    let mut root = Session::default();
    root.set_id_for_test(fixture.live.session().id());
    let (child, child_ids) = approving_child(&root, "worker");
    publish(&mut fixture, &mut store, &root, &[&child]);
    assert!(store.decide(child_ids[0], approve()));
    rx.try_recv().unwrap();

    let reopened = reject_reply(
        &mut store,
        &rx,
        child.id(),
        child_ids[0],
        Rejection::UnknownSession,
    );

    assert_eq!(reopened, 1);
    assert_eq!(
        head_items(&store),
        Some((
            Owner::Child(child.id()),
            vec![(child_ids[0], ItemState::Open)]
        ))
    );
}

#[test]
fn an_accepted_or_failed_reply_reopens_nothing() {
    let (mut store, mut rx, mut fixture) = store();
    let (mut root, ids) = approving(2);
    root.set_id_for_test(fixture.live.session().id());
    publish(&mut fixture, &mut store, &root, &[]);
    assert!(store.decide(ids[0], approve()));
    assert!(store.decide(ids[1], deny()));
    rx.try_recv().unwrap();
    rx.try_recv().unwrap();

    rx.reply_to_prompt(
        root.id(),
        ids[0],
        Reply::Accepted {
            seqs: std::ops::RangeInclusive::new(1, 0),
            outcome: None,
        },
    );
    rx.reply_to_prompt(
        root.id(),
        ids[1],
        Reply::Failed {
            message: "disk full".into(),
        },
    );
    store.drain_inbound();

    assert_eq!(store.drain_replies().prompt_failures, vec![]);
    assert!(
        head_items(&store)
            .is_none_or(|(_, items)| items.iter().all(|(_, state)| *state == ItemState::Sent))
    );
}
