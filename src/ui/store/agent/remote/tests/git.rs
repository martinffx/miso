//! The git probe the Runtime asks the Daemon for.

use super::*;
use crate::git_snapshot::GitSnapshot;

/// The `git` call the store sent last.
fn asked(rig: &Rig) -> ClientMessage {
    rig.calls().pop().expect("a call was sent")
}

fn main_branch() -> GitSnapshot {
    GitSnapshot::branch("main", Some((3, 1)))
}

#[test]
fn a_probe_asks_for_the_git_snapshot_of_the_root_and_takes_the_answer_once() {
    let mut rig = Rig::new();
    assert!(rig.store.probe_git());

    let call = asked(&rig);
    assert!(matches!(&call.call, ClientCall::Git(git) if git.session_id == rig.root));
    assert_eq!(rig.store.take_git(), None);
    rig.receive(answer(call.id, ServerResult::Git(Some(main_branch()))));

    assert_eq!(rig.store.take_git(), Some(Some(main_branch())));
    assert_eq!(rig.store.take_git(), None);
}

#[test]
fn a_probe_that_failed_or_timed_out_is_answered_as_none() {
    let mut rig = Rig::new();
    rig.store.probe_git();

    rig.receive(answer(asked(&rig).id, ServerResult::Git(None)));

    assert_eq!(rig.store.take_git(), Some(None));
}

#[test]
fn an_answer_nobody_asked_for_is_dropped() {
    let mut rig = Rig::new();

    rig.receive(answer(
        Uuid::new_v4(),
        ServerResult::Git(Some(main_branch())),
    ));

    assert_eq!(rig.store.take_git(), None);
}

#[test]
fn a_refused_probe_is_a_failed_one() {
    let mut rig = Rig::new();
    rig.store.probe_git();

    rig.receive(Inbound::Message(ServerMessage::Error {
        id: Some(asked(&rig).id),
        error: RpcError::Server(ServerError::NotLive),
    }));

    assert_eq!(rig.store.take_git(), Some(None));
}

#[test]
fn a_probe_in_flight_when_the_connection_drops_is_a_failed_one() {
    let mut rig = Rig::new();
    rig.store.probe_git();
    let call = asked(&rig);

    rig.reconnects();
    rig.receive(Inbound::Disconnected(None));

    assert_eq!(rig.store.take_git(), Some(None));
    // The answer that comes late is nobody's.
    rig.receive(answer(call.id, ServerResult::Git(Some(main_branch()))));
    assert_eq!(rig.store.take_git(), None);
}

#[test]
fn a_probe_that_cannot_be_sent_is_a_failed_one() {
    let mut rig = Rig::new();
    rig.wire.stop();

    assert!(rig.store.probe_git());

    assert_eq!(rig.store.take_git(), Some(None));
}

#[test]
fn an_in_process_store_leaves_the_probe_to_the_runtime() {
    let mut store = AgentStore::detached();

    assert!(!store.probe_git());
    assert_eq!(store.take_git(), None);
}
