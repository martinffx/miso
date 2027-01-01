//! A deliberate stop: what the Server answers, what every connection is told, and that a stop is
//! still a crash. The accept loop's own side of it is in `process::tests`.

use super::*;
use crate::test_support::{Fixture, Script, answered, instant, until_session};
use std::time::Instant;

impl Fixture {
    /// A Client on a pipe to `server`, greeted, so a test can hold several on one Server.
    async fn greeted(&self, server: &Server, buffer: usize) -> Client {
        let mut client = self.connect_to(server.clone(), buffer);
        client.hello().await;
        client
    }
}

/// Reads the next message, which must be the stop notice.
async fn notice(client: &mut Client) -> ServerMessage {
    let read = tokio::time::timeout(Duration::from_secs(10), client.reader.next())
        .await
        .expect("the notice arrives");
    let line = read
        .expect("the connection is open")
        .expect("a line came before the connection ended");
    line.expect("the notice parses")
}

/// Asserts that nothing more is sent for `quiet`, and that the connection is still open.
async fn still_open(client: &mut Client, quiet: Duration) {
    assert!(
        tokio::time::timeout(quiet, client.reader.next())
            .await
            .is_err(),
        "nothing follows the notice"
    );
    assert!(
        !client.served.is_finished(),
        "the task keeps the connection until the process exits"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deliberate_stop_answers_with_the_count_and_then_tells_every_client() {
    let f = Fixture::new(instant("answer")).await;
    let server = Server::new(f.registry.clone(), test_build_id());
    let mut asker = f.greeted(&server, 1 << 20).await;
    let mut other = f.greeted(&server, 1 << 20).await;

    let answered = asker
        .call(ClientCall::Shutdown(ShutdownParams { deliberate: true }))
        .await;

    assert!(
        matches!(answered, Ok(ServerResult::Stopping { unfinished: 0 })),
        "the asking Client is answered before it is told: {answered:?}"
    );
    assert_eq!(
        server.shutdown_requested().await,
        ShutdownKind::Deliberate,
        "the plain stop is not what was asked for"
    );
    server.announce_stop();

    // Both connections are told, before either of them ends.
    assert!(matches!(
        notice(&mut asker).await,
        ServerMessage::DaemonStopped
    ));
    assert!(matches!(
        notice(&mut other).await,
        ServerMessage::DaemonStopped
    ));
    still_open(&mut other, Duration::from_millis(200)).await;
    still_open(&mut asker, Duration::from_millis(200)).await;
    server.notices_written().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plain_shutdown_tells_no_client() {
    let f = Fixture::new(instant("answer")).await;
    let server = Server::new(f.registry.clone(), test_build_id());
    let mut asker = f.greeted(&server, 1 << 20).await;
    let mut other = f.greeted(&server, 1 << 20).await;

    let answered = asker
        .call(ClientCall::Shutdown(ShutdownParams::default()))
        .await;

    assert!(
        matches!(answered, Ok(ServerResult::Shutdown)),
        "{answered:?}"
    );
    assert_eq!(server.shutdown_requested().await, ShutdownKind::Restart);
    // The accept loop announces nothing for a plain stop, and neither connection hears of one.
    server.notices_written().await;
    still_open(&mut other, Duration::from_millis(200)).await;
    still_open(&mut asker, Duration::from_millis(200)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_first_stop_asked_for_is_the_one_the_daemon_takes() {
    let f = Fixture::new(instant("answer")).await;
    let server = Server::new(f.registry.clone(), test_build_id());
    let mut first = f.greeted(&server, 1 << 20).await;
    let mut second = f.greeted(&server, 1 << 20).await;

    first
        .call(ClientCall::Shutdown(ShutdownParams { deliberate: true }))
        .await
        .expect("the deliberate stop is answered");
    assert_eq!(server.shutdown_requested().await, ShutdownKind::Deliberate);
    let _ = second
        .call(ClientCall::Shutdown(ShutdownParams::default()))
        .await;

    assert_eq!(
        server.shutdown_requested().await,
        ShutdownKind::Deliberate,
        "a later plain stop does not turn the deliberate one into a plain one"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plain_stop_asked_for_first_is_not_turned_deliberate() {
    let f = Fixture::new(instant("answer")).await;
    let server = Server::new(f.registry.clone(), test_build_id());
    let mut first = f.greeted(&server, 1 << 20).await;
    let mut second = f.greeted(&server, 1 << 20).await;

    first
        .call(ClientCall::Shutdown(ShutdownParams::default()))
        .await
        .expect("the plain stop is answered");
    assert_eq!(server.shutdown_requested().await, ShutdownKind::Restart);
    let answered = second
        .call(ClientCall::Shutdown(ShutdownParams { deliberate: true }))
        .await;
    assert!(
        matches!(answered, Ok(ServerResult::Stopping { .. })),
        "each Client is answered for what it asked: {answered:?}"
    );

    assert_eq!(
        server.shutdown_requested().await,
        ShutdownKind::Restart,
        "the first stop asked for is the one the daemon acts on"
    );
}

/// A deliberate stop counts the live roots that loading would carry on: a root parked only on an
/// approval is not one of them, and a root two Clients hold is one root.
#[tokio::test(flavor = "multi_thread")]
async fn a_deliberate_stop_counts_the_roots_with_work() {
    let f = Fixture::new(Script::ShellCall).await;
    let server = Server::new(f.registry.clone(), test_build_id());
    let mut first = f.greeted(&server, 1 << 20).await;
    let mut second = f.greeted(&server, 1 << 20).await;
    let id = first.open(OpenStart::New).await;
    second.open(OpenStart::Resume { id }).await;
    // A shell call waits for the user: the root is parked, with nothing to carry on.
    first.submit(id, "run it").await;
    let probe = f.probe(id).await;
    let session = until_session(&probe, |session| !session.awaiting_approvals().is_empty()).await;
    assert!(session.is_parked(), "{:?}", session.turns());
    drop(probe);

    let answered = first
        .call(ClientCall::Shutdown(ShutdownParams { deliberate: true }))
        .await;

    assert!(
        matches!(answered, Ok(ServerResult::Stopping { unfinished: 0 })),
        "{answered:?}"
    );
}

/// Nothing follows the notice, even for a Client that was following a Session with updates still
/// owed, and its connection stays open: the stop is a crash, so nothing is drained first.
#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_connection_writes_nothing_but_the_notice() {
    let f = Fixture::new(Script::Flood).await;
    let server = Server::new(f.registry.clone(), test_build_id());
    let mut driver = f.greeted(&server, 1 << 20).await;
    let id = driver.open(OpenStart::New).await;
    let mut follower = f.greeted(&server, 1 << 20).await;
    follower.open(OpenStart::Resume { id }).await;
    let attached = follower
        .call(ClientCall::Attach(AttachParams {
            plan_reviews: false,
            session_id: id,
        }))
        .await;
    assert!(
        matches!(attached, Ok(ServerResult::Snapshot(_))),
        "{attached:?}"
    );
    driver.submit(id, "flood").await;
    let probe = f.probe(id).await;
    until_session(&probe, |session| answered(session, "x")).await;
    drop(probe);

    let answered = driver
        .call(ClientCall::Shutdown(ShutdownParams { deliberate: true }))
        .await;
    assert!(
        matches!(answered, Ok(ServerResult::Stopping { .. })),
        "{answered:?}"
    );
    server.announce_stop();

    // Whatever updates the follower still had owed may come first; nothing comes after the notice.
    let mut follower = follower;
    loop {
        match notice(&mut follower).await {
            ServerMessage::DaemonStopped => break,
            ServerMessage::SessionUpdate { .. } => {}
            other => panic!("expected updates and then the notice, got {other:?}"),
        }
    }
    still_open(&mut follower, Duration::from_millis(200)).await;
    assert!(matches!(
        notice(&mut driver).await,
        ServerMessage::DaemonStopped
    ));
}

/// A Client that does not read its socket cannot hold the stop up: the notices share one deadline,
/// so the Daemon goes on without it.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_does_not_read_cannot_hold_the_stop_up() {
    let f = Fixture::new(Script::Flood).await;
    let server = Server::new(f.registry.clone(), test_build_id());
    let mut driver = f.greeted(&server, 1 << 20).await;
    let id = driver.open(OpenStart::New).await;
    // A pipe too small to hold an update, and a Client that never reads it: its Server task is
    // stuck in a write when the stop comes.
    let mut stuck = f.greeted(&server, 256).await;
    stuck.open(OpenStart::Resume { id }).await;
    // Attached, it follows the Session; the pipe it reads is small enough that a flood of updates
    // soon stops its Server task in a write.
    let attached = stuck
        .call(ClientCall::Attach(AttachParams {
            plan_reviews: false,
            session_id: id,
        }))
        .await;
    assert!(
        matches!(attached, Ok(ServerResult::Snapshot(_))),
        "{attached:?}"
    );
    driver.submit(id, "flood").await;
    let probe = f.probe(id).await;
    until_session(&probe, |session| answered(session, "x")).await;
    drop(probe);
    // The stuck Client's task is held in a write, and stays there.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        !stuck.served.is_finished(),
        "the stuck Client holds its task"
    );
    let mut good = f.greeted(&server, 1 << 20).await;

    let answered = good
        .call(ClientCall::Shutdown(ShutdownParams { deliberate: true }))
        .await;
    assert!(
        matches!(answered, Ok(ServerResult::Stopping { .. })),
        "{answered:?}"
    );
    let started = Instant::now();
    server.announce_stop();
    assert!(matches!(
        notice(&mut good).await,
        ServerMessage::DaemonStopped
    ));

    server.notices_written().await;

    let waited = started.elapsed();
    assert!(
        waited >= crate::server::shutdown::NOTICE_DEADLINE,
        "the deadline was not waited out: {waited:?}"
    );
    assert!(
        waited < Duration::from_secs(2),
        "the stop was held up: {waited:?}"
    );
}

/// Reading a Subagent's log can take longer than the notices are given, so a stop does not wait
/// for it: a Client that missed the notice would take the EOF for a lost Daemon and start one.
#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_still_being_read_does_not_hold_the_notice_up() {
    let f = Fixture::new(instant("answer")).await;
    let server = Server::new(f.registry.clone(), test_build_id());
    let mut client = f.greeted(&server, 1 << 20).await;
    let id = client.open(OpenStart::New).await;
    client.attach_snapshot(id).await;
    // A log that is a pipe nobody writes to: reading it does not end.
    let child = Uuid::new_v4();
    let log = f.probe(id).await.store().child_log_path(id, child);
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    let made = std::process::Command::new("mkfifo").arg(&log).status();
    assert!(made.unwrap().success());
    let call = ClientCall::Turns(miso_client::TurnsParams {
        session_id: child,
        range: miso_client::TurnRange::Last {
            n: std::num::NonZeroUsize::MIN,
        },
    });
    client.send(Uuid::new_v4(), call).await;
    // Opening it to write succeeds once the Server is reading it.
    let reading = tokio::task::spawn_blocking(move || {
        std::fs::OpenOptions::new().write(true).open(log).unwrap()
    })
    .await
    .unwrap();

    server.announce_stop();

    // The updates the attach owes may have gone out before the request was taken.
    loop {
        match notice(&mut client).await {
            ServerMessage::DaemonStopped => break,
            ServerMessage::SessionUpdate { .. } => {}
            other => panic!("expected the notice, got {other:?}"),
        }
    }
    server.notices_written().await;
    // The read ends, so the runtime can.
    drop(reading);
}
