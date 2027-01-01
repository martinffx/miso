//! The subagent loader, driven with scripted messages.

use super::*;
use crate::protocol::{ListedSubagent, Update};
use miso_core::types::{RunOutcome, Session};

fn completed() -> RunOutcome {
    RunOutcome::Completed {
        response: "done".into(),
    }
}

fn child(root: &Session) -> Session {
    miso_core::test_support::child_with_outcome(root, "general", Some(completed()))
}

fn snapshot_of(root: &Session, children: &[Session]) -> Snapshot {
    Snapshot::of(
        0,
        root.clone(),
        children
            .iter()
            .map(|child| ListedSubagent::of(child).expect("a Subagent"))
            .collect(),
    )
}

fn child_snapshot(child: &Session) -> ChildSnapshot {
    ChildSnapshot::of(child.id(), 1, child.clone(), child.live())
}

fn mode_change(id: Uuid) -> Inbound {
    Inbound::Message(ServerMessage::SessionUpdate {
        session_id: id,
        update: Update::Live {
            after_seq: 1,
            change: miso_core::types::LiveChange::Mode("plan".into()),
        },
    })
}

fn answer(id: RequestId, child: &Session) -> Inbound {
    Inbound::Message(ServerMessage::ok(
        id,
        ServerResult::Subagent(Box::new(child_snapshot(child))),
    ))
}

#[test]
fn a_load_asks_for_each_listed_subagent_once() {
    let root = Session::default();
    let (first, second) = (child(&root), child(&root));
    let mut loader = Loader::new(&snapshot_of(&root, &[first.clone(), second.clone()]));

    let (_, asked_first) = loader.next_request().expect("an ask");
    let (_, asked_second) = loader.next_request().expect("an ask");

    assert_eq!([asked_first, asked_second], [first.id(), second.id()]);
    assert!(loader.next_request().is_none(), "no more asks");
}

#[test]
fn a_load_of_no_subagents_makes_no_asks() {
    let root = Session::default();
    let mut loader = Loader::new(&snapshot_of(&root, &[]));

    assert!(loader.next_request().is_none());
    assert!(loader.finished());
}

#[test]
fn updates_before_a_reply_are_held_and_those_of_that_subagent_dropped() {
    let root = Session::default();
    let (first, second) = (child(&root), child(&root));
    let mut loader = Loader::new(&snapshot_of(&root, &[first.clone(), second.clone()]));
    let (ask_first, _) = loader.next_request().expect("an ask");
    let (ask_second, _) = loader.next_request().expect("an ask");

    loader.receive(mode_change(first.id()));
    loader.receive(mode_change(second.id()));
    loader.receive(answer(ask_second, &second));
    loader.receive(mode_change(second.id()));
    loader.receive(answer(ask_first, &first));

    assert!(loader.finished());
    let load = loader.into_parts();
    assert_eq!(
        load.subagents
            .iter()
            .map(|snapshot| snapshot.session_id)
            .collect::<Vec<_>>(),
        [first.id(), second.id()],
        "in the order they were listed"
    );
    // The updates held before a reply are older than it and dropped; one that arrived after the
    // reply is newer than it and kept.
    assert_eq!(load.held.len(), 1, "{:?}", load.held.len());
    assert!(
        matches!(
            &load.held[0],
            Inbound::Message(ServerMessage::SessionUpdate { session_id, .. })
                if *session_id == second.id()
        ),
        "the update that came after the reply is kept"
    );
}

#[test]
fn the_roots_announcements_are_kept_whichever_subagent_they_name() {
    let root = Session::default();
    let child = child(&root);
    let mut loader = Loader::new(&snapshot_of(&root, std::slice::from_ref(&child)));
    let (ask, _) = loader.next_request().expect("an ask");
    let delegation = child.delegation().expect("a Subagent").clone();

    for change in [
        miso_core::types::LiveChange::ChildStarted {
            session_id: child.id(),
            delegation,
        },
        miso_core::types::LiveChange::ChildEnded {
            session_id: child.id(),
            outcome: completed(),
            context_breakdown: None,
        },
    ] {
        loader.receive(Inbound::Message(ServerMessage::SessionUpdate {
            session_id: root.id(),
            update: Update::Live {
                after_seq: 1,
                change,
            },
        }));
    }
    loader.receive(answer(ask, &child));

    let load = loader.into_parts();
    assert_eq!(load.held.len(), 2, "the root's announcements are kept");
    assert_eq!(load.subagents.len(), 1);
}

#[test]
fn a_refused_load_is_skipped_and_the_other_subagents_still_load() {
    let root = Session::default();
    let (first, second) = (child(&root), child(&root));
    let mut loader = Loader::new(&snapshot_of(&root, &[first.clone(), second.clone()]));
    let (ask_first, _) = loader.next_request().expect("an ask");
    let (ask_second, _) = loader.next_request().expect("an ask");

    loader.receive(Inbound::Message(ServerMessage::error(
        Some(ask_first),
        crate::protocol::RpcError::Server(crate::protocol::ServerError::NotFound {
            message: "no log".into(),
        }),
    )));
    loader.receive(answer(ask_second, &second));

    let load = loader.into_parts();
    assert_eq!(
        load.subagents
            .iter()
            .map(|snapshot| snapshot.session_id)
            .collect::<Vec<_>>(),
        [second.id()],
        "the refused Subagent has no Session"
    );
}

#[test]
fn messages_of_the_root_keep_their_order_around_a_reply() {
    let root = Session::default();
    let (first, second) = (child(&root), child(&root));
    let mut loader = Loader::new(&snapshot_of(&root, &[first.clone(), second.clone()]));
    let (ask_first, _) = loader.next_request().expect("an ask");
    let (ask_second, _) = loader.next_request().expect("an ask");

    loader.receive(mode_change(root.id()));
    loader.receive(answer(ask_first, &first));
    loader.receive(Inbound::Message(ServerMessage::SessionUpdate {
        session_id: root.id(),
        update: Update::Closed,
    }));
    loader.receive(answer(ask_second, &second));

    let load = loader.into_parts();
    assert_eq!(load.held.len(), 2, "both root messages, in order");
    assert!(matches!(
        &load.held[0],
        Inbound::Message(ServerMessage::SessionUpdate {
            update: Update::Live { .. },
            ..
        })
    ));
    assert!(matches!(
        &load.held[1],
        Inbound::Message(ServerMessage::SessionUpdate {
            update: Update::Closed,
            ..
        })
    ));
}
