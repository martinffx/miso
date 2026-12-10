//! A request whose reply sender is dropped without an answer: the Client no longer waits for it.

use super::*;
use crate::client::Inbound;
use crate::protocol::{ClientCall, RpcError, ServerError, ServerMessage};

#[test]
fn a_reopen_the_daemon_refuses_drops_the_replies_pending_and_lapses_the_override() {
    let (mut store, mut rx, fixture, _, _) = waiting_store(true);
    let root = fixture.live.session().id();
    let state = interrupted(&store);
    assert!(store.cancel(None));
    rx.try_recv().unwrap();
    fixture
        .wire
        .arrive(Inbound::Message(ServerMessage::SessionUpdate {
            session_id: root,
            update: crate::protocol::Update::Closed,
        }));
    store.drain_inbound();
    let open = fixture
        .wire
        .sent()
        .into_iter()
        .find(|message| matches!(message.call, ClientCall::Open(_)))
        .expect("the closed root is opened again");

    fixture.wire.arrive(Inbound::Message(ServerMessage::Error {
        id: Some(open.id),
        error: RpcError::Server(ServerError::NotFound {
            message: "no such Session".into(),
        }),
    }));
    store.drain_inbound();
    let settled = store.drain_replies();

    assert!(store.is_closed());
    assert!(
        settled.moved,
        "the Cancel's reply was dropped, not answered"
    );
    assert!(!settled.cancel_refused);
    assert_eq!(shown(&store, &state), TurnSummary::AwaitingToolResponse);
}
