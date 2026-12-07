//! The file search the Picker asks the Daemon for.

use super::*;
use crate::file_search::FileReference;

/// The `files` call the store sent last.
fn asked(rig: &Rig) -> ClientMessage {
    rig.calls().pop().expect("a call was sent")
}

#[test]
fn a_search_asks_for_the_files_of_the_root_and_takes_the_answer_once() {
    let mut rig = Rig::new();
    assert!(rig.store.search_files());

    let call = asked(&rig);
    assert!(matches!(&call.call, ClientCall::Files(files) if files.session_id == rig.root));
    assert_eq!(rig.store.take_files(), None);
    rig.receive(answer(
        call.id,
        ServerResult::Files(vec![FileReference::from_path("src/main.rs")]),
    ));

    assert_eq!(
        rig.store.take_files(),
        Some(vec![FileReference::from_path("src/main.rs")])
    );
    assert_eq!(rig.store.take_files(), None);
}

#[test]
fn the_answer_to_an_earlier_search_is_dropped() {
    let mut rig = Rig::new();
    rig.store.search_files();
    let first = asked(&rig);
    rig.store.search_files();
    let second = asked(&rig);

    rig.receive(answer(
        first.id,
        ServerResult::Files(vec![FileReference::from_path("old.rs")]),
    ));
    assert_eq!(rig.store.take_files(), None);
    rig.receive(answer(
        second.id,
        ServerResult::Files(vec![FileReference::from_path("new.rs")]),
    ));

    assert_eq!(
        rig.store.take_files(),
        Some(vec![FileReference::from_path("new.rs")])
    );
}

#[test]
fn a_refused_search_finds_nothing() {
    let mut rig = Rig::new();
    rig.store.search_files();

    rig.receive(Inbound::Message(ServerMessage::Error {
        id: Some(asked(&rig).id),
        error: RpcError::Server(ServerError::NotLive),
    }));

    assert_eq!(rig.store.take_files(), Some(Vec::new()));
}

#[test]
fn a_search_in_flight_when_the_connection_drops_finds_nothing() {
    let mut rig = Rig::new();
    rig.store.search_files();
    let call = asked(&rig);

    rig.reconnects();
    rig.receive(Inbound::Disconnected(None));

    assert_eq!(rig.store.take_files(), Some(Vec::new()));
    // The answer that comes late is nobody's.
    rig.receive(answer(
        call.id,
        ServerResult::Files(vec![FileReference::from_path("late.rs")]),
    ));
    assert_eq!(rig.store.take_files(), None);
}

#[test]
fn a_search_that_cannot_be_sent_finds_nothing() {
    let mut rig = Rig::new();
    rig.wire.stop();

    assert!(rig.store.search_files());

    assert_eq!(rig.store.take_files(), Some(Vec::new()));
}
