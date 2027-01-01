//! A deliberate stop (`miso stop`) end to end: the Daemon answers with the count of unfinished
//! work, every connection is told and closed, the Daemon is gone, and the next one carries the
//! cut-off turn on.

use super::harness::{Arrival, Conn, Home};
use serde_json::json;
use std::time::Duration;

/// Waits for `conn` to be told the Daemon has stopped, reading past anything else, and then for
/// the connection to end.
fn told_and_closed(conn: &mut Conn) {
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        assert!(!left.is_zero(), "the daemon never said it had stopped");
        match conn.next_within(left) {
            // A notice carries no id and an empty params object.
            Arrival::Message(message)
                if message.get("method") == Some(&json!("daemon/stopped")) =>
            {
                break;
            }
            // Updates and answers the Daemon owed before the stop come first.
            Arrival::Message(_) => {}
            Arrival::Closed => panic!("the daemon closed the connection with no notice"),
            Arrival::Quiet => panic!("the daemon never said it had stopped"),
        }
    }
    assert!(
        conn.closed_within(Duration::from_secs(20)),
        "the daemon did not close the connection after its notice"
    );
}

#[test]
fn a_deliberate_stop_tells_a_second_client_and_then_closes_it() {
    let home = Home::new();
    let mut daemon = home.spawn_daemon();
    let mut asker = home.client();
    let mut other = home.client();
    asker.open_new(&home);

    let unfinished = asker.stop_deliberately();

    assert_eq!(unfinished, 0, "a root with no turn has no work to carry on");
    // The asking Client is told too, and its connection closes as the process exits.
    told_and_closed(&mut asker);
    // So is a Client that asked for nothing.
    told_and_closed(&mut other);
    let status = daemon.wait_exit();
    assert!(!status.success(), "the stop is a crash: {status:?}");

    // Nothing is left listening: a Client that wakes on the notice cannot reach the dying Daemon.
    assert!(
        Conn::connect(&home.socket()).is_err(),
        "the daemon's socket is still there"
    );
}

#[test]
fn a_turn_in_flight_is_counted_as_unfinished_work() {
    let home = Home::new();
    let mut daemon = home.spawn_daemon();
    let mut client = home.client();
    let id = client.open_new(&home);
    client.attach(id);
    client.submit(id, "stop marker");
    home.proxy.wait_for_connections(1);
    client.wait_until_stored(id);

    let unfinished = client.stop_deliberately();

    assert_eq!(
        unfinished, 1,
        "the root with a turn in flight is unfinished"
    );
    told_and_closed(&mut client);
    daemon.wait_exit();

    // The next Daemon carries the cut-off turn on with a fresh provider call.
    let _next = home.spawn_daemon();
    let mut resumed = home.client();
    resumed
        .open_resume(&home, id)
        .expect("the cut-off root is recovered from its log");
    let snapshot = resumed.attach(id);
    let turns = snapshot["session"]["turns"].as_array().expect("turns");
    assert_eq!(turns.len(), 1, "{turns:?}");
    home.proxy.wait_for_connections(2);
}

#[test]
fn a_plain_shutdown_sends_no_notice_and_still_stops() {
    let home = Home::new();
    let mut daemon = home.spawn_daemon();
    let mut asker = home.client();
    let mut other = home.client();
    asker.open_new(&home);

    let answered = asker.call("shutdown", json!({}));

    assert_eq!(answered, Ok(json!("Shutdown")));
    // The other Client's connection simply ends with the process: no notice on it.
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let mut told = false;
    while std::time::Instant::now() < deadline {
        match other.next_within(Duration::from_secs(1)) {
            Arrival::Message(message) => {
                told = message.get("method") == Some(&json!("daemon/stopped"));
            }
            Arrival::Closed => break,
            Arrival::Quiet => {}
        }
    }
    assert!(!told, "a plain shutdown tells no Client");
    daemon.wait_exit();
}

/// Two Clients hold one root with a turn in flight: the root is counted once, and both are told.
#[test]
fn one_working_root_held_by_two_clients_counts_once() {
    let home = Home::new();
    let mut daemon = home.spawn_daemon();
    let mut first = home.client();
    let id = first.open_new(&home);
    first.attach(id);
    first.submit(id, "shared marker");
    home.proxy.wait_for_connections(1);
    first.wait_until_stored(id);
    let mut second = home.client();
    second.open_resume(&home, id).expect("join the live root");

    let unfinished = first.stop_deliberately();

    assert_eq!(unfinished, 1, "one root with one turn in flight");
    told_and_closed(&mut first);
    told_and_closed(&mut second);
    daemon.wait_exit();
}
