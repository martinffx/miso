//! Which folder the Client names when it connects again.

use super::*;

/// The folder the second `open` named, after a connection to a Session seated by `seat` dropped.
fn reopened_from(seat: fn(&mut Session)) -> serde_json::Value {
    let daemon = FakeDaemon::start(move |index, conn| {
        if index == 0 {
            seat(&mut conn.session);
            conn.seat();
        } else {
            conn.seat();
            conn.hold();
        }
    });
    let mut app = connect(&daemon, StartupSessionMode::New).unwrap();
    let opens = || {
        let calls = daemon.calls().into_iter();
        let opens = calls.filter(|(method, _)| method == "open");
        opens.map(|(_, params)| params).collect::<Vec<_>>()
    };

    let deadline = Instant::now() + PATIENCE;
    while opens().len() < 2 && Instant::now() < deadline {
        app.store.drain_inbound();
        thread::sleep(Duration::from_millis(5));
    }
    opens()[1]["cwd"].clone()
}

/// The folder Miso was started in may have become a repository of its own since.
#[test]
fn a_session_is_resumed_from_its_workspace_root() {
    let root = miso_session::test_origin().workspace_root().to_path_buf();

    assert_eq!(reopened_from(with_a_turn), serde_json::json!(root));
}

#[test]
fn a_session_with_no_log_is_opened_again_from_the_launch_folder() {
    assert_eq!(reopened_from(|_| {}), serde_json::json!(cwd()));
}
