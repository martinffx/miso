use super::*;
use crate::agent::types::{
    Approver, apply_certain_decider, apply_decider, apply_start_assistant_turn,
};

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
fn waiting_session(calls: usize) -> (Session, Vec<ItemId>) {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let ids: Vec<ItemId> = (0..calls)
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

#[test]
fn children_wait_in_launch_order_when_read_from_the_roots_live_state() {
    // Fixed ids that are not in launch order when sorted by value.
    let ids = [0x40_u128, 0x10, 0x30, 0x20].map(uuid::Uuid::from_u128);
    let mut root = Session::default();
    for id in ids {
        let (mut child, _) = waiting_session(1);
        child.set_id_for_test(id);
        root.live_mut().put_child(child);
    }

    let owners: Vec<Owner> =
        waiting_sessions(&root, root.live().children().iter().map(|(_, child)| child))
            .iter()
            .map(|waiting| waiting.owner)
            .collect();

    assert_eq!(owners, ids.map(Owner::Child));
}

#[test]
fn a_child_stops_waiting_once_its_session_no_longer_lists_the_call() {
    let (mut child, ids) = waiting_session(1);
    let mut root = Session::default();
    root.live_mut().put_child(child.clone());
    let waiting = |root: &Session| {
        waiting_sessions(root, root.live().children().iter().map(|(_, c)| c)).len()
    };
    assert_eq!(waiting(&root), 1);

    apply_decider(&mut child, |s| {
        s.approve_provider_tool(ids[0], Approver::Auto)
    })
    .unwrap();
    root.live_mut().put_child(child);

    assert_eq!(waiting(&root), 0);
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
    let (mut root, ids) = waiting_session(2);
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
    let (root, _) = waiting_session(1);
    let (child, _) = waiting_session(1);
    let owners: Vec<Owner> = waiting_sessions(&root, [&child])
        .iter()
        .map(|session| session.owner)
        .collect();
    assert_eq!(
        owners,
        vec![Owner::Root(root.id()), Owner::Child(child.id())]
    );
}

const QUESTION_INPUT: &str =
    r#"{"questions":[{"id":"q","question":"Choose?","options":[{"label":"Yes"}]}]}"#;

/// Appends an asked question call to the session's open turn.
fn ask(session: &mut Session, index: usize) -> ItemId {
    let id = apply_decider(session, |s| {
        s.append_provider_tool_call(
            format!("fc_q{index}"),
            format!("call_q{index}"),
            "question",
            QUESTION_INPUT,
        )
    })
    .unwrap();
    apply_decider(session, |s| s.ask_provider_question(id)).unwrap();
    id
}

/// A session whose response is complete with `questions` asked questions.
fn asking_session(questions: usize) -> (Session, Vec<ItemId>) {
    let mut session = Session::default();
    apply_start_assistant_turn(&mut session).unwrap();
    let ids = (0..questions).map(|i| ask(&mut session, i)).collect();
    assert!(apply_certain_decider(&mut session, |s| s.await_tool_response()));
    (session, ids)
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
    let (root, _) = asking_session(1);
    let mut queue = PromptQueue::default();
    observe(&mut queue, &root, &[]);

    assert_eq!(queue.waiting_kind(), Some(WaitingKind::Question));
}

#[test]
fn a_sent_id_is_marked_sent_until_a_snapshot_drops_it() {
    let (mut root, ids) = waiting_session(2);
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
    let (root, ids) = waiting_session(1);
    let (child, child_ids) = waiting_session(1);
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
    let (root, ids) = asking_session(1);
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
    let (root, root_ids) = waiting_session(1);
    let (child, child_ids) = waiting_session(2);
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
    let (root, ids) = waiting_session(2);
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
