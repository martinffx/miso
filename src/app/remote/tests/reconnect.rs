//! A connection that drops and `/restart`: the Client connects again once and follows the
//! Session it resumes, from the folder that Session is in.

use super::*;
use miso_core::protocol::{Outcome, Reply};

/// Gives `session` a user turn: a root with turns has a Session Log, so a reconnect resumes it.
fn with_a_turn(session: &mut Session) {
    session
        .turns_mut_for_test()
        .push(miso_core::types::Turn::User(
            miso_core::types::UserTurn::for_test(
                uuid::Uuid::new_v4(),
                chrono::Utc::now(),
                &["hi"],
                miso_core::types::UserTurnStatus::Done,
            ),
        ));
}

#[test]
fn a_daemon_that_goes_away_is_reconnected_once_and_its_resumed_session_shows() {
    let daemon = FakeDaemon::start(|index, conn| match index {
        // The first Daemon seats the Client on a Session with a turn (so it has a log) and is
        // then killed.
        0 => {
            with_a_turn(&mut conn.session);
            conn.seat();
        }
        // The next one has the Session back from its log, with what happened since.
        _ => {
            let later = SessionEvent::SessionSet(SessionField::Todos(
                [TodoItem {
                    content: "after the restart".into(),
                    status: TodoStatus::Todo,
                }]
                .into_iter()
                .collect(),
            ));
            conn.session = conn.session.fold(&later).unwrap();
            conn.seat();
            conn.hold();
        }
    });
    let mut app = connect(&daemon, StartupSessionMode::New).unwrap();

    let deadline = Instant::now() + PATIENCE;
    let shown = |app: &mut ClientApp| {
        app.store.drain_inbound();
        app.store.pin_root();
        app.store
            .select(|session| session.todos().len())
            .unwrap_or_default()
    };
    while shown(&mut app) == 0 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }

    assert_eq!(shown(&mut app), 1, "the new Daemon's Session is shown");
    assert!(!app.store.is_closed());
    let calls = daemon.calls();
    let methods: Vec<_> = calls.iter().map(|(method, _)| method.as_str()).collect();
    assert_eq!(
        methods,
        [
            "hello", "open", "attach", "turns", "hello", "open", "attach", "turns"
        ]
    );
    assert_eq!(
        calls[5].1["start"],
        serde_json::json!({ "Resume": { "id": daemon.session.id() } }),
        "it resumes the Session it was on"
    );
    assert_eq!(app.ended.reason(), None);
}

#[test]
fn restart_shuts_the_daemon_down_then_connects_to_a_new_one_and_resumes_the_session() {
    let daemon = FakeDaemon::start(|index, conn| match index {
        // The first Daemon seats the Client, answers `shutdown` and exits.
        0 => {
            with_a_turn(&mut conn.session);
            conn.seat();
            let shutdown = conn.read();
            conn.send(&ServerMessage::ok(shutdown.id, ServerResult::Shutdown));
        }
        // The one started from this binary has the Session back, with what the old one left.
        _ => {
            let later = SessionEvent::SessionSet(SessionField::Todos(
                [TodoItem {
                    content: "after the restart".into(),
                    status: TodoStatus::Todo,
                }]
                .into_iter()
                .collect(),
            ));
            conn.session = conn.session.fold(&later).unwrap();
            conn.seat();
            conn.hold();
        }
    });
    let mut app = connect(&daemon, StartupSessionMode::New).unwrap();

    app.store.restart();

    let deadline = Instant::now() + PATIENCE;
    let shown = |app: &mut ClientApp| {
        app.store.drain_inbound();
        app.store.pin_root();
        app.store
            .select(|session| session.todos().len())
            .unwrap_or_default()
    };
    while shown(&mut app) == 0 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }

    assert_eq!(shown(&mut app), 1, "the new Daemon's Session is shown");
    assert!(!app.store.is_closed());
    let calls = daemon.calls();
    let methods: Vec<_> = calls.iter().map(|(method, _)| method.as_str()).collect();
    assert_eq!(
        methods,
        [
            "hello", "open", "attach", "turns", "shutdown", "hello", "open", "attach", "turns"
        ]
    );
    assert_eq!(
        calls[6].1["start"],
        serde_json::json!({ "Resume": { "id": daemon.session.id() } })
    );
    assert_eq!(app.ended.reason(), None);
}

#[test]
fn a_daemon_this_miso_is_too_old_for_after_a_drop_ends_the_store_and_says_why() {
    let daemon = FakeDaemon::start(|index, conn| match index {
        // The first connection seats the Client and then drops.
        0 => conn.seat(),
        _ => {
            conn.greet_as(HelloResult {
                version: "9.0.0".parse().unwrap(),
                min_supported: "9.0.0".parse().unwrap(),
            });
            conn.hold();
        }
    });
    let mut app = connect(&daemon, StartupSessionMode::New).unwrap();

    let deadline = Instant::now() + PATIENCE;
    let mut reached = None;
    while reached.is_none() && Instant::now() < deadline {
        app.store.drain_inbound();
        reached = app.store.take_reached();
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(reached, Some(Reached::Refused));

    app.store.give_up();

    assert!(app.store.is_closed());
    assert_eq!(
        app.ended.reason().as_deref(),
        Some("this miso is too old for the running daemon; update miso")
    );
}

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
    reopened(&daemon, app, 2).remove(1)
}

/// The folders the first `count` `open`s named, once `app` has lost its connections.
fn reopened(daemon: &FakeDaemon, mut app: ClientApp, count: usize) -> Vec<serde_json::Value> {
    let opens = || {
        let calls = daemon.calls().into_iter();
        let opens = calls.filter(|(method, _)| method == "open");
        opens
            .map(|(_, params)| params["cwd"].clone())
            .collect::<Vec<_>>()
    };

    let deadline = Instant::now() + PATIENCE;
    while opens().len() < count && Instant::now() < deadline {
        app.store.drain_inbound();
        thread::sleep(Duration::from_millis(5));
    }
    opens()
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

/// The Client is not told where the Session that `/clear` starts is, and it may be elsewhere. The
/// first reconnect tells it.
#[test]
fn a_session_that_clear_started_is_resumed_from_the_launch_folder_until_its_root_is_known() {
    let new = Uuid::new_v4();
    let daemon = FakeDaemon::start(move |index, conn| {
        with_a_turn(&mut conn.session);
        if index == 0 {
            conn.seat();
            let clear = conn.read();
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
            conn.session.set_id_for_test(new);
            conn.seat();
            if index > 1 {
                conn.hold();
            }
        }
    });
    let mut app = connect(&daemon, StartupSessionMode::New).unwrap();

    app.store.submit("/clear".into(), SubmissionSource::Picker);

    let root = miso_session::test_origin().workspace_root().to_path_buf();
    assert_eq!(
        reopened(&daemon, app, 3)[1..],
        [serde_json::json!(cwd()), serde_json::json!(root)]
    );
}
