//! A deliberate stop (`miso stop`): the Client stays disconnected, and a wake that cannot start
//! a Daemon leaves the app running.

use super::*;

/// A Daemon that stops when the user asks it to (`miso stop`): it seats the Client, sends the
/// deliberate-stop notice and its connection ends. Nothing is listening afterwards, so a wake
/// cannot start one (the launcher refuses), as when a user stopped it for good.
#[test]
fn a_stopped_daemon_stays_disconnected_and_a_failed_wake_ends_nothing() {
    let daemon = FakeDaemon::start(|_, conn| {
        conn.seat();
        conn.send(&ServerMessage::DaemonStopped);
        // The connection ends here: the script returns and drops the stream.
    });
    let mut app = connect(&daemon, StartupSessionMode::New).unwrap();

    drain_until(&mut app, |app| app.store.is_stopped());
    assert!(app.store.is_stopped(), "the stop notice reached the store");
    assert_eq!(app.ended.reason(), None);

    // The connection's EOF follows; it must not reconnect for a Daemon the user stopped.
    let calls_after_stop = daemon.calls().len();
    thread::sleep(Duration::from_millis(50));
    app.store.drain_inbound();
    assert!(app.store.is_stopped(), "the EOF did not reconnect");
    assert_eq!(
        daemon.calls().len(),
        calls_after_stop,
        "nothing was sent after the stop"
    );

    // A submission wakes no Daemon (the launcher refuses) and the app is left running, so the
    // draft can be sent again once one is listening.
    assert!(
        app.store
            .submit("hello".into(), SubmissionSource::Picker)
            .is_none()
    );
    assert!(app.store.is_stopped(), "the store stays stopped");
    assert_eq!(
        app.ended.reason(),
        None,
        "a failed wake leaves the app running"
    );
}

/// The user stops the Daemon that a restart brought back, just as the Client connects to it.
#[test]
fn a_daemon_stopped_while_the_client_reconnects_is_not_started_again() {
    let daemon = FakeDaemon::start(|index, conn| {
        if index == 0 {
            // The script returns, which drops the connection.
            return conn.seat();
        }
        conn.greet();
        conn.read();
        conn.send(&ServerMessage::DaemonStopped);
    });
    let mut app = connect(&daemon, StartupSessionMode::New).unwrap();

    drain_until(&mut app, |app| app.store.is_stopped());

    assert!(app.store.is_stopped());
    assert_eq!(app.ended.reason(), None, "nothing ends the app");
    let hellos = daemon.calls();
    let hellos = hellos.iter().filter(|(method, _)| method == "hello");
    assert_eq!(hellos.count(), 2, "it did not connect once more");
}
