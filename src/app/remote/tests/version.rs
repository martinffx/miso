//! The version handshake between this Client and the Daemon: the notice for another supported
//! build, the errors that end startup, and the offer to restart a too-old Daemon.

use super::*;

#[test]
fn a_daemon_of_another_supported_version_is_served_and_the_store_shows_the_notice() {
    let daemon = daemon_of("99.0.0+newer", "0.1.0");

    let app = connect(&daemon, StartupSessionMode::New).unwrap();

    assert_eq!(
        app.store
            .select(|session| session.live().error().map(ToString::to_string)),
        Some(Some(
            "the daemon is from another miso (99.0.0+newer); /restart to update".into()
        ))
    );
}

#[test]
fn a_daemon_of_this_version_shows_no_notice() {
    let daemon = FakeDaemon::start(|_, conn| {
        conn.seat();
        conn.hold();
    });

    let app = connect(&daemon, StartupSessionMode::New).unwrap();

    assert_eq!(
        app.store
            .select(|session| session.live().error().map(ToString::to_string)),
        Some(None)
    );
}

#[test]
fn a_daemon_below_the_minimum_supported_fails_startup_with_the_reason() {
    let daemon = daemon_of("0.0.9+old", "0.0.1");

    let error = connect(&daemon, StartupSessionMode::New)
        .err()
        .expect("the daemon is too old");

    assert!(
        error
            .to_string()
            .contains("the daemon is too old for this miso"),
        "{error}"
    );
    let methods: Vec<_> = daemon
        .calls()
        .into_iter()
        .map(|(method, _)| method)
        .collect();
    assert_eq!(methods, ["hello"], "nothing was opened");
}

/// The connections of a too-old Daemon that is restarted when asked: one finds it too old, one
/// stops it, and `then` is what every later one meets.
fn too_old_until_stopped(then: impl Fn(&mut Conn) + Send + Sync + 'static) -> FakeDaemon {
    FakeDaemon::start(move |index, conn| {
        let too_old = HelloResult {
            version: "0.0.9+old".parse().unwrap(),
            min_supported: "0.0.1".parse().unwrap(),
        };
        match index {
            0 => {
                conn.greet_as(too_old);
                conn.hold();
            }
            1 => {
                conn.greet_as(too_old);
                let shutdown = conn.read();
                conn.send(&ServerMessage::ok(shutdown.id, ServerResult::Shutdown));
            }
            _ => then(conn),
        }
    })
}

/// Starts on `daemon`, answering the offer with yes, and counts the times it was asked.
fn connect_agreeing(daemon: &FakeDaemon) -> (io::Result<ClientApp>, usize) {
    let asked = AtomicUsize::new(0);
    let app = connect_answering(
        daemon,
        StartupSessionMode::New,
        false,
        &ProviderTable::built_in(),
        &ModelNames::default(),
        || {
            asked.fetch_add(1, Ordering::SeqCst);
            true
        },
    );
    (app, asked.into_inner())
}

fn methods(daemon: &FakeDaemon) -> Vec<String> {
    daemon
        .calls()
        .into_iter()
        .map(|(method, _)| method)
        .collect()
}

#[test]
fn agreeing_restarts_a_too_old_daemon_and_opens_the_session() {
    let daemon = too_old_until_stopped(|conn| {
        conn.seat();
        conn.hold();
    });

    let (app, asked) = connect_agreeing(&daemon);

    let app = app.unwrap();
    assert_eq!(asked, 1);
    assert_eq!(
        methods(&daemon),
        [
            "hello", "hello", "shutdown", "hello", "open", "attach", "turns"
        ]
    );
    assert_eq!(
        app.store.select(miso_core::types::Excerpt::id),
        Some(daemon.session.id())
    );
}

#[test]
fn a_daemon_still_too_old_after_the_restart_fails_without_asking_again() {
    let daemon = too_old_until_stopped(|conn| {
        conn.greet_as(HelloResult {
            version: "0.0.9+old".parse().unwrap(),
            min_supported: "0.0.1".parse().unwrap(),
        });
        conn.hold();
    });

    let (app, asked) = connect_agreeing(&daemon);

    let error = app.err().expect("still too old").to_string();
    assert!(
        error.contains("the daemon is too old for this miso"),
        "{error}"
    );
    assert_eq!(asked, 1);
    assert_eq!(methods(&daemon), ["hello", "hello", "shutdown", "hello"]);
}

#[test]
fn only_y_or_yes_agrees_to_a_restart() {
    for answer in ["y\n", "Y\n", "yes\n", "YES\r\n", " Yes "] {
        assert!(says_yes(answer), "{answer:?}");
    }
    for answer in ["", "\n", "n\n", "no", "ye", "yess", "y es"] {
        assert!(!says_yes(answer), "{answer:?}");
    }
}

#[test]
fn a_miso_below_the_daemons_minimum_fails_startup_with_the_reason() {
    let daemon = daemon_of("9.0.0", "9.0.0");

    let error = connect(&daemon, StartupSessionMode::New)
        .err()
        .expect("this miso is too old");

    assert!(
        error
            .to_string()
            .contains("this miso is too old for the running daemon; update miso"),
        "{error}"
    );
}
