//! What the Server does with a message over the line limit, through a Server with a small one.

use super::*;
use miso_client::{AttachParams, Snapshot};

/// Room for every answer here but the ones made to be too big.
const LIMIT: usize = 64 * 1024;

impl Fixture {
    /// A Client of a Server that writes no line over `LIMIT`, with `id` open.
    async fn open_limited(&self, start: OpenStart) -> (Client, Uuid) {
        let server = Server::with_max_line(self.registry.clone(), LIMIT, test_build_id());
        let mut client = self.connect_to(server, 1 << 20);
        client.hello().await;
        let id = client.open(start).await;
        (client, id)
    }
}

async fn attach(client: &mut Client, session_id: Uuid) -> Response {
    client
        .call(ClientCall::Attach(AttachParams {
            plan_reviews: false,
            session_id,
        }))
        .await
}

fn over_the_limit(response: &Response) -> bool {
    matches!(
        response,
        Err(RpcError::Server(ServerError::Io { message })) if message.contains("line limit")
    )
}

/// A prompt whose committed line, and every Snapshot holding it, is over `LIMIT`.
/// Four bytes a character, to stay under the cap on a prompt's characters.
fn long_prompt() -> String {
    "\u{1F980}".repeat(miso_core::input_limits::MAX_USER_INPUT_CHARS)
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_over_the_limit_is_an_error_naming_the_request() {
    let f = Fixture::new(instant("answer")).await;
    for n in 0..600 {
        let name = format!("{n:0>200}");
        std::fs::write(f.launch().join(name), "").unwrap();
    }
    let (mut client, id) = f.open_limited(OpenStart::New).await;

    // `call` checks that the error names this request.
    let files = file_paths(&mut client, id).await;

    assert!(over_the_limit(&files), "{files:?}");
    client.hello().await;
    client.hang_up().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_snapshot_over_the_limit_leaves_nothing_followed() {
    let f = Fixture::new(instant("answer")).await;
    let (mut driver, id) = f.open(OpenStart::New).await;
    let reply = driver.submit(id, &long_prompt()).await;
    assert_eq!(outcome(&reply), Some(&Outcome::UserTurn), "{reply:?}");
    let probe = f.probe(id).await;
    until_session(&probe, |session| answered(session, "answer")).await;
    let (mut follower, _) = f.open_limited(OpenStart::Resume { id }).await;

    let attached = attach(&mut follower, id).await;
    driver.submit(id, "more").await;
    until_session(&probe, |session| session.turns().len() == 4).await;

    assert!(over_the_limit(&attached), "{attached:?}");
    follower.assert_silent(Duration::from_millis(200)).await;
    drop(probe);
    follower.hang_up().await;
    driver.hang_up().await;
    f.settle().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_update_over_the_limit_is_lagged_for_the_root_and_the_client_can_attach_again() {
    let f = Fixture::new(instant("answer")).await;
    let (mut driver, id) = f.open(OpenStart::New).await;
    let (mut follower, _) = f.open_limited(OpenStart::Resume { id }).await;
    let attached = attach(&mut follower, id).await;
    assert!(
        matches!(attached, Ok(ServerResult::Snapshot(_))),
        "{attached:?}"
    );

    driver.submit(id, &long_prompt()).await;
    let lagged = loop {
        let (from, update) = follower.next_update().await;
        if matches!(update, Update::Lagged) {
            break from;
        }
    };

    assert_eq!(lagged, id);
    follower.assert_silent(Duration::from_millis(200)).await;
    // The Snapshot now holds the prompt too: an error, once, rather than a loop.
    let again = attach(&mut follower, id).await;
    assert!(over_the_limit(&again), "{again:?}");
    let fresh = follower.open(OpenStart::New).await;
    let attached = attach(&mut follower, fresh).await;
    assert!(
        matches!(&attached, Ok(ServerResult::Snapshot(snapshot))
            if matches!(&**snapshot, Snapshot { session, .. } if session.id() == fresh)),
        "{attached:?}"
    );
    follower.leave().await;
    driver.hang_up().await;
    f.settle().await;
}

/// No scripted child writes a line big enough on its own, so the choice is tested by itself:
/// Clients ignore `Lagged` on a child.
#[test]
fn a_childs_update_over_the_limit_is_lagged_for_the_root() {
    let (root, child) = (Uuid::new_v4(), Uuid::new_v4());
    let update = ServerMessage::SessionUpdate {
        session_id: child,
        update: Update::Closed,
    };

    let sent = stand_in(update, Some(root));

    assert!(
        matches!(sent, ServerMessage::SessionUpdate { session_id, update: Update::Lagged }
            if session_id == root),
        "{sent:?}"
    );
}
