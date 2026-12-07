use super::*;
use crate::protocol::{BUILD_ID, Incoming, MIN_SUPPORTED};
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::path::Path;

const SOON: Duration = Duration::from_secs(5);

/// What a Daemon calls itself and the oldest it supports.
#[derive(Clone, Copy)]
struct Build {
    version: &'static str,
    min_supported: &'static str,
}

/// This build's own version, as another build of the same release would carry it.
const THIS_RELEASE: Build = Build {
    version: "0.1.0+other-commit",
    min_supported: MIN_SUPPORTED,
};
/// A newer release this build still supports.
const NEWER: Build = Build {
    version: "0.2.0+newer",
    min_supported: MIN_SUPPORTED,
};
/// A release older than this build's minimum.
const TOO_OLD: Build = Build {
    version: "0.0.9+old",
    min_supported: "0.0.1",
};
/// A release whose minimum is above this build.
const TOO_NEW: Build = Build {
    version: "0.2.0+newer",
    min_supported: "0.2.0",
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
                        pid: 7,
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

fn target_at(socket: PathBuf) -> Target<'static> {
    Target {
        socket,
        launcher: &Untouched,
        patience: SOON,
    }
}

/// A Daemon of `build` listening in a fresh directory, and the Target that reaches it.
fn daemon_of(build: Build) -> (tempfile::TempDir, Target<'static>) {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("daemon.sock");
    serve(UnixListener::bind(&socket).unwrap(), build);
    (dir, target_at(socket))
}

#[test]
fn a_daemon_of_this_version_is_served_whatever_its_commit() {
    let (_dir, target) = daemon_of(THIS_RELEASE);

    for kind in [Connecting::First, Connecting::Reconnect] {
        let (_client, standing) = Client::connect_greeted(&target, kind).unwrap();
        assert_eq!(standing, Standing::Same);
    }
}

#[test]
fn a_daemon_of_another_supported_version_is_served_and_named() {
    let (_dir, target) = daemon_of(NEWER);

    for kind in [Connecting::First, Connecting::Reconnect] {
        let (_client, standing) = Client::connect_greeted(&target, kind).unwrap();
        assert_eq!(standing, Standing::Other(NEWER.version.parse().unwrap()));
    }
}

#[test]
fn a_daemon_below_this_builds_minimum_is_too_old() {
    let (_dir, target) = daemon_of(TOO_OLD);

    let error = Client::connect_greeted(&target, Connecting::First)
        .err()
        .expect("the daemon is too old");

    assert!(matches!(error, ConnectError::DaemonTooOld), "{error}");
    assert!(
        error
            .to_string()
            .starts_with("the daemon is too old for this miso")
    );
}

#[test]
fn this_build_below_the_daemons_minimum_is_too_old() {
    let (_dir, target) = daemon_of(TOO_NEW);

    let error = Client::connect_greeted(&target, Connecting::First)
        .err()
        .expect("this miso is too old");

    assert!(matches!(error, ConnectError::ClientTooOld), "{error}");
    assert_eq!(
        error.to_string(),
        "this miso is too old for the running daemon; update miso"
    );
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
            r#"{{"jsonrpc":"2.0","id":"{id}","result":{{"Hello":{{"version":"{BUILD_ID}","pid":7}}}}}}"#
        );
        writeln!(&stream, "{answer}").unwrap();
        let _ = lines.read_line(&mut String::new());
    });

    let (_client, standing) =
        Client::connect_greeted(&target_at(socket), Connecting::First).unwrap();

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
                version: BUILD_ID,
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

    Client::connect_greeted(&target_at(socket), Connecting::First).unwrap();
}

#[test]
fn a_reconnect_closed_before_the_hello_answer_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("daemon.sock");
    closes_then_serves(&socket, 1);

    let error = Client::connect_greeted(&target_at(socket), Connecting::Reconnect)
        .err()
        .expect("a reconnect does not start over");

    assert!(matches!(error, ConnectError::Hello(_)), "{error}");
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

    let error = Client::connect_greeted(&target, Connecting::First)
        .err()
        .expect("never answered");

    assert!(matches!(error, ConnectError::Hello(_)), "{error}");
}

#[test]
fn a_reconnect_with_no_daemon_listening_starts_none() {
    let dir = tempfile::tempdir().unwrap();

    let error = Client::connect_greeted(
        &target_at(dir.path().join("daemon.sock")),
        Connecting::Reconnect,
    )
    .err()
    .expect("nothing listens");

    assert!(
        matches!(&error, ConnectError::Io { source, .. } if source.kind() == io::ErrorKind::NotFound),
        "{error}"
    );
}
