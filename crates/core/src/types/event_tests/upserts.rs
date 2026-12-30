//! What an upsert of a turn header or a single item changes, and what it leaves as it was: an
//! unchanged one publishes nothing and keeps the held `Arc`s (ADR-0012).

use super::*;

#[test]
fn an_unchanged_assistant_header_upsert_keeps_the_turn_arc() {
    let turn = assistant(TurnStatus::Streaming, vec![response("hello").1]);
    let session = session_of(vec![turn.clone()]);

    let next = session.update(&upsert(&turn)).unwrap();

    assert!(Arc::ptr_eq(&session.turns()[0], &next.turns()[0]));
    assert!(next.same(&session));
}

#[test]
fn an_assistant_header_upsert_changes_only_the_header_the_turn_holds() {
    let turn = assistant(TurnStatus::Streaming, vec![response("hello").1]);
    let session = session_of(vec![turn.clone()]);
    let mut moved = turn.clone();
    let Turn::Assistant(assistant) = &mut moved else {
        unreachable!()
    };
    assistant.started_at += chrono::Duration::seconds(1);
    let started_at = assistant.started_at;

    let next = session.update(&upsert(&moved)).unwrap();

    assert!(!Arc::ptr_eq(&session.turns()[0], &next.turns()[0]));
    assert_eq!(
        next.turns()[0].as_assistant().unwrap().started_at(),
        started_at
    );
    assert_eq!(item_ids(&next.turns()[0]), item_ids(&turn));
}

#[test]
fn an_identical_item_upsert_keeps_the_turn_and_item_arcs() {
    let (item_id, item) = response("hello");
    let turn = assistant(TurnStatus::Streaming, vec![item.clone()]);
    let session = session_of(vec![turn.clone()]);

    // An item already held keeps its place whatever `after` says, and an equal one is no change.
    let next = session
        .update(&item_upsert(&turn, Some(Uuid::new_v4()), item))
        .unwrap();

    assert!(Arc::ptr_eq(&session.turns()[0], &next.turns()[0]));
    assert_eq!(item_ids(&next.turns()[0]), vec![item_id]);
    let held = &session.turns()[0].as_assistant().unwrap().items[0];
    let kept = &next.turns()[0].as_assistant().unwrap().items[0];
    assert!(Arc::ptr_eq(held, kept));
    assert!(next.same(&session));
}

#[test]
fn an_identical_user_snapshot_tool_upsert_keeps_the_turn_arc() {
    let snapshot = user_snapshot_tool("call_a");
    let turn = user(UserTurnStatus::Ready, vec![snapshot.clone()]);
    let session = session_of(vec![turn.clone()]);

    let next = session
        .update(&item_upsert(&turn, None, Item::Tool(snapshot)))
        .unwrap();

    assert!(Arc::ptr_eq(&session.turns()[0], &next.turns()[0]));
    assert_eq!(next.turns()[0].as_user().unwrap().tool_items().len(), 1);
    assert!(next.same(&session));
}

#[test]
fn an_identical_settled_tool_upsert_still_drops_its_live_progress() {
    let item = tool("call_1");
    let Item::Tool(known) = &item else {
        unreachable!()
    };
    let known_id = known.id;
    let turn = assistant(TurnStatus::Finalized, vec![item.clone()]);
    let mut session = session_of(vec![turn.clone()]);
    session.live_mut().set_tool_progress(
        known_id,
        crate::tool::context::ToolProgress {
            started_at: None,
            text: "50%".into(),
            data: None,
        },
    );

    let next = session.update(&item_upsert(&turn, None, item)).unwrap();

    assert!(Arc::ptr_eq(&session.turns()[0], &next.turns()[0]));
    assert!(next.live().tool_progress().get(&known_id).is_none());
}

#[test]
fn a_user_header_upsert_replaces_the_message_items_it_carries() {
    let held = user(UserTurnStatus::Ready, vec![user_snapshot_tool("call_a")]);
    let session = session_of(vec![held.clone()]);
    let mut edited = held.clone();
    let Turn::User(edited_turn) = &mut edited else {
        unreachable!()
    };
    edited_turn.items = arcs(vec![UserItem {
        text: "changed".into(),
        skill_request: None,
        piped: None,
        plan: None,
    }]);

    let next = session.update(&upsert(&edited)).unwrap();

    let updated = next.turns()[0].as_user().unwrap();
    assert_eq!(updated.text(), "changed");
    assert_eq!(updated.tool_items().len(), 1);
}
