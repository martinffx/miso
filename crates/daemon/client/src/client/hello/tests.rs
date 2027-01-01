use super::*;
use crate::protocol::{
    Incoming, MIN_SUPPORTED, OpenParams, OpenStart, ShutdownParams, TEST_BUILD_ID, test_build_id,
};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

const SOON: Duration = Duration::from_secs(5);

/// What a Daemon calls itself and the oldest it supports.
#[derive(Debug, Clone, Copy)]
struct Build {
    version: &'static str,
    min_supported: &'static str,
}

/// This build's own version, as another build of the same release would carry it.
const THIS_RELEASE: Build = Build {
    version: concat!(env!("CARGO_PKG_VERSION"), "+other-commit"),
    min_supported: MIN_SUPPORTED,
};
/// A newer release this build still supports.
const NEWER: Build = Build {
    version: "99.0.0+newer",
    min_supported: MIN_SUPPORTED,
};
/// The v0.1.0 release, which is older than this build's minimum.
const TOO_OLD: Build = Build {
    version: "0.1.0+old",
    min_supported: "0.1.0",
};
/// A release whose minimum is above this build.
const TOO_NEW: Build = Build {
    version: "99.0.0+newer",
    min_supported: "99.0.0",
};

/// Answers each connection's `hello` as a Daemon of `build` would.
fn serve(listener: UnixListener, build: Build) {
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { return };
            thread::spawn(move || {
                let mut lines = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                lines.read_line(&mut line).unwrap();
                let Ok(ClientMessage {
                    id,
                    call: ClientCall::Hello(_),
                }) = ClientMessage::parse(&line)
                else {
                    panic!("expected a hello, got {line}");
                };
                let answer = ServerMessage::ok(
                    id,
                    ServerResult::Hello(HelloResult {
                        version: build.version.parse().unwrap(),
                        min_supported: build.min_supported.parse().unwrap(),
                    }),
                );
                let mut stream = stream;
                writeln!(stream, "{}", serde_json::to_string(&answer).unwrap()).unwrap();
                // Stay connected until the Client leaves.
                let _ = lines.read_line(&mut String::new());
            });
        }
    });
}

/// A Launcher that must never be used.
struct Untouched;

impl Launcher for Untouched {
    fn launch(&self) -> io::Result<()> {
        panic!("no daemon should be started");
    }
}

fn target_at(socket: PathBuf) -> Target {
    Target {
        socket,
        launcher: Arc::new(Untouched),
        patience: SOON,
        version: test_build_id(),
    }
}

/// A Daemon of `build` listening in a fresh directory, and the Target that reaches it.
fn daemon_of(build: Build) -> (tempfile::TempDir, Target) {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("daemon.sock");
    serve(UnixListener::bind(&socket).unwrap(), build);
    (dir, target_at(socket))
}

#[test]
fn a_daemon_of_this_version_is_served_whatever_its_commit() {
    let (_dir, target) = daemon_of(THIS_RELEASE);

    let (_client, standing) = Client::connect_greeted(&target).unwrap();
    assert_eq!(standing, Standing::Same);
}

#[test]
fn a_daemon_of_another_supported_version_is_served_and_named() {
    let (_dir, target) = daemon_of(NEWER);

    let (_client, standing) = Client::connect_greeted(&target).unwrap();
    assert_eq!(standing, Standing::Other(NEWER.version.parse().unwrap()));
}

#[test]
fn a_daemon_below_this_builds_minimum_is_too_old() {
    let (_dir, target) = daemon_of(TOO_OLD);

    let error = Client::connect_greeted(&target)
        .err()
        .expect("the daemon is too old");

    assert!(matches!(error, ConnectError::DaemonTooOld), "{error}");
    assert_eq!(
        error.to_string(),
        "the daemon is too old for this miso; run miso in a terminal to restart it"
    );
}

#[test]
fn this_build_below_the_daemons_minimum_is_too_old() {
    let (_dir, target) = daemon_of(TOO_NEW);

    let error = Client::connect_greeted(&target)
        .err()
        .expect("this miso is too old");

    assert!(matches!(error, ConnectError::ClientTooOld), "{error}");
    assert_eq!(
        error.to_string(),
        "this miso is too old for the running daemon; update miso"
    );
}

#[test]
fn a_v0_1_0_miso_is_too_old_for_a_daemon_of_this_release() {
    let (_dir, target) = daemon_of(THIS_RELEASE);
    let target = Target {
        version: TOO_OLD.version.parse().unwrap(),
        ..target
    };

    let error = Client::connect_greeted(&target)
        .err()
        .expect("v0.1.0 cannot read this release");

    assert!(matches!(error, ConnectError::ClientTooOld), "{error}");
}

#[test]
fn a_daemon_that_says_nothing_of_a_minimum_is_served() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("daemon.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut lines = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        lines.read_line(&mut line).unwrap();
        let id = ClientMessage::parse(&line).unwrap().id;
        let answer = format!(
            r#"{{"jsonrpc":"2.0","id":"{id}","result":{{"Hello":{{"version":"{TEST_BUILD_ID}"}}}}}}"#
        );
        writeln!(&stream, "{answer}").unwrap();
        let _ = lines.read_line(&mut String::new());
    });

    let (_client, standing) = Client::connect_greeted(&target_at(socket)).unwrap();

    assert_eq!(standing, Standing::Same);
}

/// A Daemon that accepts and closes `closes` connections without answering, as one does that
/// drops its listener while a Client sits in its backlog, then answers as this build.
fn closes_then_serves(socket: &Path, closes: usize) {
    let listener = UnixListener::bind(socket).unwrap();
    thread::spawn(move || {
        for _ in 0..closes {
            drop(listener.accept());
        }
        serve(
            listener,
            Build {
                version: TEST_BUILD_ID,
                min_supported: MIN_SUPPORTED,
            },
        );
    });
}

#[test]
fn a_first_connect_closed_before_the_hello_answer_tries_again() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("daemon.sock");
    closes_then_serves(&socket, 1);

    Client::connect_greeted(&target_at(socket)).unwrap();
}

#[test]
fn a_daemon_that_only_ever_closes_is_given_up_on_at_the_patience() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("daemon.sock");
    closes_then_serves(&socket, usize::MAX);
    let target = Target {
        patience: Duration::from_millis(200),
        ..target_at(socket)
    };

    let error = Client::connect_greeted(&target)
        .err()
        .expect("never answered");

    assert!(matches!(error, ConnectError::Lost(_)), "{error}");
}

/// Each launch starts a Daemon that is gone, socket and all, when it closes its first
/// connection.
struct StartsVanishing {
    socket: PathBuf,
    launches: Arc<AtomicUsize>,
}

impl Launcher for StartsVanishing {
    fn launch(&self) -> io::Result<()> {
        self.launches.fetch_add(1, Ordering::SeqCst);
        let listener = UnixListener::bind(&self.socket)?;
        let socket = self.socket.clone();
        thread::spawn(move || {
            let accepted = listener.accept();
            drop(listener);
            std::fs::remove_file(socket).unwrap();
            drop(accepted);
        });
        Ok(())
    }
}

#[test]
fn one_connect_launches_at_most_one_daemon_however_often_it_retries() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("daemon.sock");
    let launches = Arc::new(AtomicUsize::new(0));
    let target = Target {
        launcher: Arc::new(StartsVanishing {
            socket: socket.clone(),
            launches: launches.clone(),
        }),
        patience: Duration::from_millis(300),
        ..target_at(socket)
    };

    let error = Client::connect_greeted(&target)
        .err()
        .expect("never answered");

    assert_eq!(launches.load(Ordering::SeqCst), 1);
    assert!(matches!(error, ConnectError::NotStarted { .. }), "{error}");
}

/// Runs `stop` against a Daemon of `build`, and gives the calls it was asked.
fn calls_to(
    build: Build,
    stop: impl FnOnce(&Target) -> Result<(), ConnectError>,
) -> Vec<ClientCall> {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("daemon.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let daemon = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut lines = BufReader::new(stream.try_clone().unwrap());
        let mut stream = stream;
        let mut calls = Vec::new();
        for _ in 0..2 {
            let mut line = String::new();
            // A Client that gave up after the hello asks nothing more.
            if lines.read_line(&mut line).unwrap() == 0 {
                break;
            }
            let message = ClientMessage::parse(&line).unwrap();
            let result = match message.call {
                ClientCall::Hello(_) => ServerResult::Hello(HelloResult {
                    version: build.version.parse().unwrap(),
                    min_supported: build.min_supported.parse().unwrap(),
                }),
                _ => ServerResult::Shutdown,
            };
            calls.push(message.call);
            let answer = ServerMessage::ok(message.id, result);
            writeln!(stream, "{}", serde_json::to_string(&answer).unwrap()).unwrap();
        }
        calls
    });

    stop(&target_at(socket.clone())).unwrap();
    // Ends the wait of a Daemon that `stop` never connected to.
    drop(UnixStream::connect(&socket));

    daemon.join().unwrap()
}

fn shut_down(build: Build) -> Vec<ClientCall> {
    calls_to(build, crate::client::shutdown_daemon_at)
}

fn assert_greeted_then_shut_down(calls: &[ClientCall]) {
    assert!(
        matches!(calls, [ClientCall::Hello(_), ClientCall::Shutdown(_)]),
        "{calls:?}"
    );
}

#[test]
fn shutdown_daemon_greets_then_asks_the_daemon_to_shut_down() {
    assert_greeted_then_shut_down(&shut_down(THIS_RELEASE));
}

#[test]
fn a_daemon_too_old_to_talk_to_can_still_be_shut_down() {
    assert_greeted_then_shut_down(&shut_down(TOO_OLD));
}

#[test]
fn a_daemon_too_new_to_talk_to_can_still_be_shut_down() {
    assert_greeted_then_shut_down(&shut_down(TOO_NEW));
}

#[test]
fn a_daemon_too_old_to_talk_to_is_stopped_when_asked() {
    assert_greeted_then_shut_down(&calls_to(TOO_OLD, Client::stop_if_too_old));
}

#[test]
fn a_daemon_this_build_can_talk_to_is_left_running() {
    let calls = calls_to(THIS_RELEASE, Client::stop_if_too_old);

    assert!(matches!(calls[..], [ClientCall::Hello(_)]), "{calls:?}");
}

#[test]
fn stopping_a_too_old_daemon_returns_once_it_has_closed_the_connection() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("daemon.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let closing = Arc::new(AtomicUsize::new(0));
    let closed = closing.clone();
    thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut lines = BufReader::new(stream.try_clone().unwrap());
        for result in [
            ServerResult::Hello(HelloResult {
                version: TOO_OLD.version.parse().unwrap(),
                min_supported: TOO_OLD.min_supported.parse().unwrap(),
            }),
            ServerResult::Shutdown,
        ] {
            let mut line = String::new();
            lines.read_line(&mut line).unwrap();
            let id = ClientMessage::parse(&line).unwrap().id;
            let answer = ServerMessage::ok(id, result);
            writeln!(&stream, "{}", serde_json::to_string(&answer).unwrap()).unwrap();
        }
        // A Daemon that takes a moment to go after its answer.
        thread::sleep(Duration::from_millis(200));
        closed.store(1, Ordering::SeqCst);
    });

    Client::stop_if_too_old(&target_at(socket)).unwrap();

    assert_eq!(closing.load(Ordering::SeqCst), 1);
}

#[test]
fn stopping_a_too_old_daemon_starts_nothing_when_none_is_listening() {
    let dir = tempfile::tempdir().unwrap();
    let target = target_at(dir.path().join("daemon.sock"));

    Client::stop_if_too_old(&target).unwrap();

    assert!(!target.socket.exists());
}

/// Answers `hello` on `id` with a result this build cannot read.
fn unreadable_hello(id: Uuid) -> String {
    format!(r#"{{"jsonrpc":"2.0","id":"{id}","result":{{"Hello":{{"version":5}}}}}}"#)
}

#[test]
fn a_hello_answer_that_cannot_be_read_fails_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("daemon.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut lines = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        lines.read_line(&mut line).unwrap();
        let id = ClientMessage::parse(&line).unwrap().id;
        writeln!(&stream, "{}", unreadable_hello(id)).unwrap();
        let _ = lines.read_line(&mut String::new());
    });
    let started = Instant::now();

    let error = Client::connect_greeted(&target_at(socket))
        .err()
        .expect("unreadable");

    assert!(started.elapsed() < SOON, "waited out the patience: {error}");
    assert!(
        matches!(&error, ConnectError::Hello(reason) if reason.contains("invalid type")),
        "{error:?}"
    );
}

#[test]
fn an_unreadable_line_that_is_not_the_hello_answer_is_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("daemon.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut lines = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        lines.read_line(&mut line).unwrap();
        let id = ClientMessage::parse(&line).unwrap().id;
        writeln!(&stream, "not json").unwrap();
        writeln!(&stream, "{}", unreadable_hello(Uuid::new_v4())).unwrap();
        let answer = ServerMessage::ok(id, ServerResult::Hello(HelloResult::ours(test_build_id())));
        writeln!(&stream, "{}", serde_json::to_string(&answer).unwrap()).unwrap();
        let _ = lines.read_line(&mut String::new());
    });

    Client::connect_greeted(&target_at(socket)).unwrap();
}

#[test]
fn shutdown_daemon_starts_nothing_when_no_daemon_is_listening() {
    let dir = tempfile::tempdir().unwrap();
    let target = Target {
        socket: dir.path().join("daemon.sock"),
        launcher: Arc::new(crate::client::NoLaunch),
        patience: SOON,
        version: test_build_id(),
    };

    let error = crate::client::shutdown_daemon_at(&target).unwrap_err();

    assert!(matches!(error, ConnectError::Launch(_)), "{error}");
    assert!(!target.socket.exists());
}

/// The Session `open_session_if_running` is asked to open.
fn new_session() -> OpenParams {
    OpenParams {
        start: OpenStart::New,
        cwd: "/work".into(),
        env: Default::default(),
    }
}

#[test]
fn a_missing_socket_reports_no_daemon_running() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("daemon.sock");

    let seated = Client::open_session_if_running(&target_at(socket), &new_session()).unwrap();

    assert!(seated.is_none());
}

#[test]
fn a_refused_connection_reports_no_daemon_running() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("daemon.sock");
    drop(UnixListener::bind(&socket).unwrap());
    // The kernel can still accept for a moment after the listener closes (seen on macOS under
    // load); the test starts once the socket really refuses.
    let deadline = Instant::now() + SOON;
    while UnixStream::connect(&socket).is_ok() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(5));
    }

    let seated = Client::open_session_if_running(&target_at(socket), &new_session()).unwrap();

    assert!(seated.is_none());
}

#[test]
fn a_daemon_that_closes_during_hello_and_is_then_gone_reports_no_daemon_running() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("daemon.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let path = socket.clone();
    thread::spawn(move || {
        drop(listener.accept());
        drop(listener);
        std::fs::remove_file(path).unwrap();
    });

    let seated = Client::open_session_if_running(&target_at(socket), &new_session()).unwrap();

    assert!(seated.is_none());
}

#[test]
fn a_daemon_that_closes_during_hello_and_is_replaced_is_running() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("daemon.sock");
    closes_then_serves(&socket, 1);

    let outcome = Client::open_session_if_running(&target_at(socket), &new_session());

    // The stand-in answers `hello` but no `open`, so reaching the new Daemon is an error here.
    assert!(outcome.is_err(), "the new daemon was not reached");
}

#[test]
fn a_daemon_below_this_builds_minimum_fails_the_open() {
    let (_dir, target) = daemon_of(TOO_OLD);

    let error = Client::open_session_if_running(&target, &new_session())
        .err()
        .expect("an unsupported daemon is an error");

    assert!(matches!(error, ConnectError::DaemonTooOld), "{error}");
}

#[test]
fn this_build_below_the_daemons_minimum_fails_the_open() {
    let (_dir, target) = daemon_of(TOO_NEW);

    let error = Client::open_session_if_running(&target, &new_session())
        .err()
        .expect("an unsupported daemon is an error");

    assert!(matches!(error, ConnectError::ClientTooOld), "{error}");
}

/// A Daemon of `build` on a fresh socket that greets its one Client, answers the next call with
/// `result`, and then leaves it to `then` (which drops the connection as it returns). The socket's
/// directory, a Target that starts nothing, and the calls the Daemon was asked.
fn answering_daemon(
    build: Build,
    result: ServerResult,
    then: impl FnOnce() + Send + 'static,
) -> (
    tempfile::TempDir,
    Target,
    thread::JoinHandle<Vec<ClientCall>>,
) {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("daemon.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let daemon = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut lines = BufReader::new(stream.try_clone().unwrap());
        let mut stream = stream;
        let mut calls = Vec::new();
        for answer in [
            ServerResult::Hello(HelloResult {
                version: build.version.parse().unwrap(),
                min_supported: build.min_supported.parse().unwrap(),
            }),
            result,
        ] {
            let mut line = String::new();
            if lines.read_line(&mut line).unwrap() == 0 {
                break;
            }
            let message = ClientMessage::parse(&line).unwrap();
            calls.push(message.call);
            let answer = ServerMessage::ok(message.id, answer);
            writeln!(stream, "{}", serde_json::to_string(&answer).unwrap()).unwrap();
        }
        then();
        calls
    });
    (dir, target_at(socket), daemon)
}

#[test]
fn stop_daemon_reports_nothing_running_and_starts_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let target = target_at(dir.path().join("daemon.sock"));

    let outcome = Client::stop_daemon(&target).unwrap();

    assert_eq!(outcome, StopOutcome::NotRunning);
    assert!(!target.socket.exists(), "no daemon was started");
}

#[test]
fn stop_daemon_asks_for_a_deliberate_stop_and_reports_the_count() {
    for (unfinished, expected) in [(0usize, 0usize), (3, 3)] {
        let (_dir, target, daemon) =
            answering_daemon(NEWER, ServerResult::Stopping { unfinished }, || {});

        let outcome = Client::stop_daemon(&target).unwrap();

        assert_eq!(
            outcome,
            StopOutcome::Stopped {
                unfinished: Some(expected)
            }
        );
        let calls = daemon.join().unwrap();
        assert!(
            matches!(
                calls.as_slice(),
                [
                    ClientCall::Hello(_),
                    ClientCall::Shutdown(ShutdownParams { deliberate: true }),
                ]
            ),
            "{calls:?}"
        );
    }
}

#[test]
fn stop_daemon_against_an_older_daemon_reports_no_count() {
    let (_dir, target, daemon) = answering_daemon(TOO_OLD, ServerResult::Shutdown, || {});

    let outcome = Client::stop_daemon(&target).unwrap();

    assert_eq!(outcome, StopOutcome::Stopped { unfinished: None });
    assert!(matches!(
        daemon.join().unwrap().as_slice(),
        [ClientCall::Hello(_), ClientCall::Shutdown(_)]
    ));
}

#[test]
fn stop_daemon_judges_no_version() {
    for build in [TOO_OLD, TOO_NEW] {
        let (_dir, target, _daemon) =
            answering_daemon(build, ServerResult::Stopping { unfinished: 0 }, || {});

        let outcome = Client::stop_daemon(&target).unwrap();

        assert_eq!(
            outcome,
            StopOutcome::Stopped {
                unfinished: Some(0)
            },
            "{build:?}"
        );
    }
}

#[test]
fn stop_daemon_returns_only_once_the_daemon_has_closed_the_connection() {
    let (closed_tx, closed) = std::sync::mpsc::channel();
    let (_dir, target, daemon) = answering_daemon(
        THIS_RELEASE,
        ServerResult::Stopping { unfinished: 0 },
        move || {
            // A Daemon that takes a moment to go after its answer.
            thread::sleep(Duration::from_millis(200));
            closed_tx.send(()).unwrap();
        },
    );

    Client::stop_daemon(&target).unwrap();

    assert!(
        closed.try_recv().is_ok(),
        "the Daemon had gone by the time the stop returned"
    );
    daemon.join().unwrap();
}

#[test]
fn stop_daemon_gives_up_when_the_daemon_never_closes() {
    let (release_tx, release) = std::sync::mpsc::channel::<()>();
    let (_dir, target, daemon) = answering_daemon(
        THIS_RELEASE,
        ServerResult::Stopping { unfinished: 0 },
        move || {
            let _ = release.recv();
        },
    );

    let error = Client::stop_daemon_within(&target, Duration::from_millis(200))
        .expect_err("the daemon never closed");

    assert!(
        matches!(&error, ConnectError::Open(reason) if reason.contains("did not stop")),
        "{error:?}"
    );
    release_tx.send(()).unwrap();
    daemon.join().unwrap();
}

/// The Daemon sends the notice, then closes: the Client waits for the close, reading past the
/// notice to find it.
#[test]
fn a_notice_before_the_close_does_not_end_the_wait_before_the_close() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("daemon.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let (closed_tx, closed) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut lines = BufReader::new(stream.try_clone().unwrap());
        let mut stream = stream;
        for answer in [
            ServerResult::Hello(HelloResult::ours(test_build_id())),
            ServerResult::Stopping { unfinished: 0 },
        ] {
            let mut line = String::new();
            let _ = lines.read_line(&mut line).unwrap();
            let id = ClientMessage::parse(&line).unwrap().id;
            let answer = ServerMessage::ok(id, answer);
            writeln!(stream, "{}", serde_json::to_string(&answer).unwrap()).unwrap();
        }
        // The notice, then a held connection, then the close.
        let notice = ServerMessage::DaemonStopped;
        writeln!(stream, "{}", serde_json::to_string(&notice).unwrap()).unwrap();
        let _ = stream.flush();
        thread::sleep(Duration::from_millis(50));
        closed_tx.send(()).unwrap();
    });
    let target = Target {
        socket,
        launcher: Arc::new(Untouched),
        patience: SOON,
        version: test_build_id(),
    };

    let outcome = Client::stop_daemon(&target).unwrap();

    assert_eq!(
        outcome,
        StopOutcome::Stopped {
            unfinished: Some(0)
        }
    );
    assert!(closed.try_recv().is_ok(), "the connection had closed");
}

#[test]
fn hello_if_running_answers_none_when_no_daemon_is_listening() {
    let dir = tempfile::tempdir().unwrap();
    let target = target_at(dir.path().join("daemon.sock"));

    let greeted = Client::hello_if_running(&target).unwrap();

    assert_eq!(greeted, None);
    assert!(!target.socket.exists(), "no daemon was started");
}

/// A Daemon that holds the Instance Lock and is still starting has bound no socket yet: it counts
/// as not running, because nothing answers there.
#[test]
fn hello_if_running_answers_none_for_a_daemon_that_holds_the_lock_but_has_no_socket_yet() {
    let dir = tempfile::tempdir().unwrap();
    let lock = dir.path().join("daemon.lock");
    let _held = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock)
        .unwrap();
    let target = target_at(dir.path().join("daemon.sock"));

    let greeted = Client::hello_if_running(&target).unwrap();

    assert_eq!(greeted, None);
}

#[test]
fn hello_if_running_greets_a_daemon_of_any_version() {
    for build in [THIS_RELEASE, TOO_OLD, TOO_NEW] {
        let (_dir, target) = daemon_of(build);

        let greeted = Client::hello_if_running(&target)
            .unwrap()
            .expect("a daemon");

        assert_eq!(greeted.version, build.version.parse().unwrap());
    }
}

#[test]
fn hello_if_running_answers_none_when_a_daemon_closes_during_hello_and_is_then_gone() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("daemon.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let path = socket.clone();
    thread::spawn(move || {
        drop(listener.accept());
        drop(listener);
        std::fs::remove_file(path).unwrap();
    });

    let greeted = Client::hello_if_running(&target_at(socket)).unwrap();

    assert_eq!(greeted, None);
}

#[test]
fn hello_if_running_answers_none_when_the_daemon_says_the_user_stopped_it() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("daemon.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let path = socket.clone();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        drop(listener);
        std::fs::remove_file(path).unwrap();
        let mut hello = String::new();
        BufReader::new(stream.try_clone().unwrap())
            .read_line(&mut hello)
            .unwrap();
        let notice = ServerMessage::DaemonStopped;
        writeln!(stream, "{}", serde_json::to_string(&notice).unwrap()).unwrap();
    });

    let greeted = Client::hello_if_running(&target_at(socket)).unwrap();

    assert_eq!(greeted, None);
}

/// "Starts the Daemon" by binding the socket and serving `build` on it, counting the launches.
struct Launches {
    socket: PathBuf,
    build: Build,
    launches: Arc<AtomicUsize>,
}

impl Launcher for Launches {
    fn launch(&self) -> io::Result<()> {
        self.launches.fetch_add(1, Ordering::SeqCst);
        serve(UnixListener::bind(&self.socket)?, self.build);
        Ok(())
    }
}

#[test]
fn start_daemon_launches_one_when_none_is_listening() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("daemon.sock");
    let launches = Arc::new(AtomicUsize::new(0));
    let target = Target {
        socket: socket.clone(),
        launcher: Arc::new(Launches {
            socket,
            build: THIS_RELEASE,
            launches: launches.clone(),
        }),
        patience: SOON,
        version: test_build_id(),
    };

    let (started, greeted) = Client::start_daemon(&target).unwrap();

    assert_eq!(started, Started::Launched);
    assert_eq!(greeted.version, THIS_RELEASE.version.parse().unwrap());
    assert_eq!(launches.load(Ordering::SeqCst), 1, "launched once");
}

#[test]
fn start_daemon_leaves_a_running_daemon_alone_and_judges_no_version() {
    for build in [THIS_RELEASE, TOO_OLD, TOO_NEW] {
        let (_dir, target) = daemon_of(build);

        let (started, greeted) = Client::start_daemon(&target).unwrap();

        assert_eq!(started, Started::AlreadyRunning, "{build:?}");
        assert_eq!(greeted.version, build.version.parse().unwrap());
    }
}
