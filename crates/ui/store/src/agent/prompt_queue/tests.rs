use super::*;
use crate::test_support::{approving, ask, asking, gate_request};
use miso_core::types::{
    Approver, Excerpt, Session, apply_certain_decider, apply_decider, apply_start_assistant_turn,
};

/// `waiting_sessions` of these Sessions as the store holds them.
fn waiting_sessions<'a>(
    root: &Session,
    children: impl IntoIterator<Item = &'a Session>,
) -> Vec<WaitingSession> {
    let children: Vec<Excerpt> = children.into_iter().map(Excerpt::from).collect();
    super::waiting_sessions(&Excerpt::from(root), &children)
}

#[test]
fn children_wait_in_the_order_their_copies_are_held() {
    // Fixed ids that are not in launch order when sorted by value.
    let ids = [0x40_u128, 0x10, 0x30, 0x20].map(uuid::Uuid::from_u128);
    let root = Session::default();
    let children = ids.map(|id| {
        let (mut child, _) = approving(1);
        child.set_id_for_test(id);
        child
    });

    let owners: Vec<Owner> = waiting_sessions(&root, &children)
        .iter()
        .map(|waiting| waiting.owner)
        .collect();

    assert_eq!(owners, ids.map(Owner::Child));
}

#[test]
fn a_child_stops_waiting_once_its_session_no_longer_lists_the_call() {
    let (mut child, ids) = approving(1);
    let root = Session::default();
    let waiting = |child: &Session| waiting_sessions(&root, [child]).len();
    assert_eq!(waiting(&child), 1);

    apply_decider(&mut child, |s| {
        s.approve_provider_tool(ids[0], Approver::Auto)
    })
    .unwrap();

    assert_eq!(waiting(&child), 0);
}

#[test]
fn a_streaming_turn_has_nothing_waiting() {
    let mut root = Session::default();
    apply_start_assistant_turn(&mut root).unwrap();
    let id = apply_decider(&mut root, |s| {
        s.append_provider_tool_call("fc", "call", "shell", "{}")
    })
    .unwrap();
    apply_decider(&mut root, |s| s.prepare_provider_tool(id, gate_request())).unwrap();
    assert!(waiting_sessions(&root, []).is_empty());
}

#[test]
fn a_call_approved_by_a_rule_disappears_and_a_late_one_appears() {
    let (mut root, ids) = approving(2);
    let waiting_ids = |root: &Session| -> Vec<ItemId> {
        waiting_sessions(root, [])
            .iter()
            .flat_map(|session| session.calls.iter().map(|call| call.tool_item_id))
            .collect()
    };
    assert_eq!(waiting_ids(&root), ids);
    apply_decider(&mut root, |s| {
        s.approve_provider_tool(ids[0], Approver::Auto)
    })
    .unwrap();
    assert_eq!(waiting_ids(&root), vec![ids[1]]);
    apply_decider(&mut root, |s| {
        s.approve_provider_tool(ids[1], Approver::Auto)
    })
    .unwrap();
    assert!(waiting_sessions(&root, []).is_empty());
}

#[test]
fn children_wait_after_the_root() {
    let (root, _) = approving(1);
    let (child, _) = approving(1);
    let owners: Vec<Owner> = waiting_sessions(&root, [&child])
        .iter()
        .map(|session| session.owner)
        .collect();
    assert_eq!(
        owners,
        vec![Owner::Root(root.id()), Owner::Child(child.id())]
    );
}

/// The head's items as `(id, state)`: calls first, then questions.
fn head_items(queue: &PromptQueue) -> Option<(Owner, Vec<(ItemId, ItemState)>)> {
    queue.head().map(|head| {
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

fn observe(queue: &mut PromptQueue, root: &Session, children: &[&Session]) {
    queue.observe(waiting_sessions(root, children.iter().copied()));
}

#[test]
fn a_session_lists_its_approvals_first_then_every_asked_question() {
    let mut root = Session::default();
    apply_start_assistant_turn(&mut root).unwrap();
    let call = apply_decider(&mut root, |s| {
        s.append_provider_tool_call("fc_s", "call_s", "shell", r#"{"command":"pwd"}"#)
    })
    .unwrap();
    apply_decider(&mut root, |s| s.prepare_provider_tool(call, gate_request())).unwrap();
    let first = ask(&mut root, 0);
    let second = ask(&mut root, 1);
    assert!(apply_certain_decider(&mut root, |s| s.await_tool_response()));
    let mut queue = PromptQueue::default();
    observe(&mut queue, &root, &[]);

    let open = ItemState::Open;
    assert_eq!(
        head_items(&queue),
        Some((
            Owner::Root(root.id()),
            vec![(call, open), (first, open), (second, open)]
        ))
    );
    assert_eq!(queue.waiting_kind(), Some(WaitingKind::Approval));
}

#[test]
fn a_session_with_only_questions_waits_on_a_question() {
    let (root, _) = asking(1);
    let mut queue = PromptQueue::default();
    observe(&mut queue, &root, &[]);

    assert_eq!(queue.waiting_kind(), Some(WaitingKind::Question));
}

#[test]
fn a_sent_id_is_marked_sent_until_a_snapshot_drops_it() {
    let (mut root, ids) = approving(2);
    let mut queue = PromptQueue::default();
    observe(&mut queue, &root, &[]);
    queue.mark_sent(ids[0]);

    assert_eq!(
        head_items(&queue),
        Some((
            Owner::Root(root.id()),
            vec![(ids[0], ItemState::Sent), (ids[1], ItemState::Open)]
        ))
    );

    // The snapshot stops listing the call, so the overlay entry goes with it.
    apply_decider(&mut root, |s| {
        s.approve_provider_tool(ids[0], Approver::Manual { note: None })
    })
    .unwrap();
    observe(&mut queue, &root, &[]);
    assert_eq!(
        head_items(&queue),
        Some((Owner::Root(root.id()), vec![(ids[1], ItemState::Open)]))
    );
    queue.mark_sent(ids[0]);
    observe(&mut queue, &root, &[]);
    // Marking an id no snapshot lists leaves nothing behind once the next snapshot arrives.
    assert_eq!(
        head_items(&queue),
        Some((Owner::Root(root.id()), vec![(ids[1], ItemState::Open)]))
    );
}

#[test]
fn a_rejection_reopens_only_its_own_id() {
    let (root, ids) = approving(1);
    let (child, child_ids) = approving(1);
    let mut queue = PromptQueue::default();
    observe(&mut queue, &root, &[&child]);
    queue.mark_sent(ids[0]);
    queue.mark_sent(child_ids[0]);

    queue.reject(child_ids[0]);

    // The root's call stays sent; the child's call is open again once the root is done.
    assert_eq!(
        head_items(&queue),
        Some((Owner::Root(root.id()), vec![(ids[0], ItemState::Sent)]))
    );
    observe(&mut queue, &Session::default(), &[&child]);
    assert_eq!(
        head_items(&queue),
        Some((
            Owner::Child(child.id()),
            vec![(child_ids[0], ItemState::Open)]
        ))
    );
}

#[test]
fn a_failed_question_reply_reopens_the_question() {
    let (root, ids) = asking(1);
    let mut queue = PromptQueue::default();
    observe(&mut queue, &root, &[]);
    queue.mark_sent(ids[0]);
    assert_eq!(
        head_items(&queue),
        Some((Owner::Root(root.id()), vec![(ids[0], ItemState::Sent)]))
    );

    queue.reject(ids[0]);
    assert_eq!(
        head_items(&queue),
        Some((Owner::Root(root.id()), vec![(ids[0], ItemState::Open)]))
    );
}

#[test]
fn a_session_with_only_sent_items_keeps_its_place_in_the_order() {
    let (root, root_ids) = approving(1);
    let (child, child_ids) = approving(2);
    let mut queue = PromptQueue::default();

    // The child waits first; the root joins later and queues behind it.
    observe(&mut queue, &Session::default(), &[&child]);
    observe(&mut queue, &root, &[&child]);
    queue.mark_sent(child_ids[0]);
    queue.mark_sent(child_ids[1]);

    assert_eq!(
        head_items(&queue),
        Some((
            Owner::Child(child.id()),
            vec![
                (child_ids[0], ItemState::Sent),
                (child_ids[1], ItemState::Sent)
            ]
        ))
    );

    // Once the snapshots stop listing the child, the root takes over.
    observe(&mut queue, &root, &[]);
    assert_eq!(
        head_items(&queue),
        Some((Owner::Root(root.id()), vec![(root_ids[0], ItemState::Open)]))
    );
}

#[test]
fn an_unchanged_snapshot_yields_an_equal_head() {
    let (root, ids) = approving(2);
    let mut queue = PromptQueue::default();
    observe(&mut queue, &root, &[]);
    let before = queue.head();

    observe(&mut queue, &root, &[]);
    assert_eq!(queue.head(), before);

    queue.mark_sent(ids[0]);
    assert_ne!(queue.head(), before);
}

#[test]
fn an_empty_queue_has_no_head() {
    let mut queue = PromptQueue::default();
    observe(&mut queue, &Session::default(), &[]);
    assert_eq!(queue.head(), None);
    assert_eq!(queue.waiting_kind(), None);
}
