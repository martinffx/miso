//! Which folder the Client names when it connects again.

use super::*;
use miso_core::protocol::{Outcome, Reply};
use miso_ui_store::agent::SubmissionSource;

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
    let app = connect(&daemon, StartupSessionMode::New).unwrap();
    reopened(&daemon, app)
}

/// The folder the second `open` named, once `app` has lost its connection.
fn reopened(daemon: &FakeDaemon, mut app: ClientApp) -> serde_json::Value {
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

/// The Client is not told where the Session that `/clear` starts is, and it may be elsewhere.
#[test]
fn a_session_that_clear_started_is_resumed_from_the_launch_folder() {
    let daemon = FakeDaemon::start(|index, conn| {
        if index == 0 {
            with_a_turn(&mut conn.session);
            conn.seat();
            let clear = conn.read();
            let new = Uuid::new_v4();
            let reply = Reply::Accepted {
                seqs: std::ops::RangeInclusive::new(1, 0),
                outcome: Some(Outcome::NewSession {
                    session_id: Some(new),
                }),
            };
            conn.send(&ServerMessage::ok(clear.id, ServerResult::Reply(reply)));
            conn.session.set_id_for_test(new);
            conn.attach();
        } else {
            conn.seat();
            conn.hold();
        }
    });
    let mut app = connect(&daemon, StartupSessionMode::New).unwrap();

    app.store.submit("/clear".into(), SubmissionSource::Picker);

    assert_eq!(reopened(&daemon, app), serde_json::json!(cwd()));
}
