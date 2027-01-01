//! A deliberate stop through the accept loop: the listener goes, every connection is told, and no
//! Client can hold the stop up.

use super::*;
use crate::test_support::{Exchange, Fixture, dial, eventually, instant, stopped};
use miso_client::ServerMessage;
use std::time::Instant;

/// Waits for the Daemon to exit after it was asked to stop.
async fn stopped_within(daemon: JoinHandle<io::Result<Stop>>, quiet: Duration) -> bool {
    tokio::time::timeout(quiet, daemon).await.is_ok()
}

/// A Daemon `start`ed, serving, with a Client that has said hello.
async fn serving(fixture: &Fixture) -> (JoinHandle<io::Result<Stop>>, Exchange) {
    let daemon = start(fixture);
    let client = connect(fixture).await;
    (daemon, client)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deliberate_stop_tells_every_connection_and_then_the_daemon_goes() {
    let fixture = Fixture::new(instant("hi")).await;
    let (daemon, mut asker) = serving(&fixture).await;
    let mut other = connect(&fixture).await;

    let unfinished = asker.stop_deliberately().await;

    assert_eq!(unfinished, 0, "no live root has work to carry on");
    assert!(
        matches!(
            asker.next_message().await,
            Some(ServerMessage::DaemonStopped)
        ),
        "the asking Client is told"
    );
    assert_eq!(stopped(daemon).await, Stop::Signal(libc::SIGTERM));
    assert!(
        matches!(
            other.next_message().await,
            Some(ServerMessage::DaemonStopped)
        ),
        "the other Client is told too"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_deliberate_stop_keeps_every_connection_open_until_the_process_ends() {
    let fixture = Fixture::new(instant("hi")).await;
    let (daemon, mut asker) = serving(&fixture).await;
    let mut other = connect(&fixture).await;
    let open = ClientCall::Open(OpenParams {
        start: OpenStart::New,
        cwd: fixture.launch(),
        env: BTreeMap::from([("SHELL".to_owned(), "/bin/sh".to_owned())]),
    });
    let opened = other.call(Uuid::new_v4(), open).await;
    assert!(matches!(opened, ServerResult::Opened(_)), "{opened:?}");

    asker.stop_deliberately().await;
    assert!(matches!(
        other.next_message().await,
        Some(ServerMessage::DaemonStopped)
    ));
    assert_eq!(stopped(daemon).await, Stop::Signal(libc::SIGTERM));

    // Neither connection ended before the process did: the notice is the last thing written.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        fixture.registry.live_roots().len(),
        1,
        "the root never saw its Clients leave"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plain_shutdown_tells_no_client_and_stops_as_before() {
    let fixture = Fixture::new(instant("hi")).await;
    let (daemon, mut asker) = serving(&fixture).await;
    let mut other = connect(&fixture).await;

    asker.shut_down().await;

    assert_eq!(stopped(daemon).await, Stop::Signal(libc::SIGTERM));
    // Nothing was written to either connection but the one answer.
    assert!(
        !other.ended(Duration::from_millis(200)).await,
        "a plain stop leaves the other connection open, and nothing on it"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_never_greets_does_not_block_the_stop() {
    let fixture = Fixture::new(instant("hi")).await;
    let daemon = start(&fixture);
    // Connected and silent: no `hello`, so its task waits for a line that never comes.
    let _silent = dial(&run_dir(&fixture)).await;
    eventually("the daemon accepts", || {
        run_dir(&fixture).join(SOCKET_FILE).exists()
    })
    .await;
    let mut asker = connect(&fixture).await;

    asker.stop_deliberately().await;

    assert!(
        stopped_within(daemon, Duration::from_secs(10)).await,
        "the silent connection did not hold the stop up"
    );
    // And it still holds its socket: the task parked, as every connection's did.
    assert!(
        matches!(
            asker.next_message().await,
            Some(ServerMessage::DaemonStopped)
        ),
        "the silent connection is no reason to skip the notice to the others"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_listener_is_gone_before_the_notice_arrives() {
    let fixture = Fixture::new(instant("hi")).await;
    let (daemon, mut asker) = serving(&fixture).await;

    asker.stop_deliberately().await;
    assert!(matches!(
        asker.next_message().await,
        Some(ServerMessage::DaemonStopped)
    ));

    // A Client that wakes on the notice finds nothing to connect to: the accept loop dropped the
    // listener before it announced the stop, so nothing can start a Session on the dying Daemon.
    let socket = socket(&fixture);
    let connected = std::os::unix::net::UnixStream::connect(&socket);
    assert!(
        connected.is_err(),
        "a Client could still connect to the dying daemon"
    );
    let _ = stopped(daemon).await;
}

/// A Client that asks for the stop, reads its answer, and then never reads again: its notice waits
/// in the socket's buffer.
async fn asked_and_stopped_reading(fixture: &Fixture) -> Exchange {
    let mut client = connect(fixture).await;
    client.stop_deliberately().await;
    client
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_stops_reading_does_not_hold_the_daemon_up() {
    let fixture = Fixture::new(instant("hi")).await;
    let daemon = start(&fixture);
    let started = Instant::now();
    let _unread = asked_and_stopped_reading(&fixture).await;

    assert_eq!(stopped(daemon).await, Stop::Signal(libc::SIGTERM));
    // A notice that fits in the socket's buffer is written at once, so the stop did not wait out
    // the deadline. The case where a write cannot finish is `server::tests::stop`, which can make
    // a pipe too small to hold the notice.
    assert!(
        started.elapsed() < crate::server::shutdown::NOTICE_DEADLINE,
        "the stop waited for a Client that had nothing to say: {:?}",
        started.elapsed()
    );
}
