use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use miso_core::project::SessionOrigin;
use miso_core::types::Session;
use uuid::Uuid;

use super::*;
use crate::protocol::{
    ClientCall, ClientMessage, HelloResult, Incoming, OpenStart, Opened, RpcError, ServerError,
    ServerMessage, ServerResult, Snapshot,
};
use crate::{Launcher, test_build_id};

const WAIT: Duration = Duration::from_secs(10);

/// What the fake Daemon does with one connection.
#[derive(Clone)]
enum Serve {
    CloseBeforeHello,
    CloseAfterHello,
    /// The user stops the Daemon: it says so to a connection it has not greeted yet.
    StopBeforeHello,
    /// As `StopBeforeHello`, to one that waits for its Session.
    StopAfterHello,
    Silent,
    RefuseOpen(RpcError),
    TooNew,
    Seat,
    /// Answers the `attach`, and drops the connection when asked for the turns.
    CloseDuringTurns,
    /// As `CloseDuringTurns`, but the user stops it there.
    StopDuringTurns,
}

struct NoLaunch;

impl Launcher for NoLaunch {
    fn launch(&self) -> io::Result<()> {
        Ok(())
    }
}

fn answer(stream: &mut UnixStream, message: ServerMessage) {
    let line = serde_json::to_string(&message).unwrap();
    let _ = writeln!(stream, "{line}");
}

fn serve(mut stream: UnixStream, how: Serve) {
    let mut lines = BufReader::new(stream.try_clone().unwrap());
    let mut next = move || {
        let mut line = String::new();
        let read = lines.read_line(&mut line).unwrap_or(0);
        (read > 0).then(|| ClientMessage::parse(&line).unwrap())
    };
    if matches!(how, Serve::CloseBeforeHello) {
        return;
    }
    let Some(hello) = next() else { return };
    if matches!(how, Serve::StopBeforeHello) {
        return answer(&mut stream, ServerMessage::DaemonStopped);
    }
    if matches!(how, Serve::Silent) {
        next();
        return;
    }
    let mut ours = HelloResult::ours(test_build_id());
    if matches!(how, Serve::TooNew) {
        ours.min_supported = semver::Version::new(999, 0, 0);
    }
    answer(
        &mut stream,
        ServerMessage::ok(hello.id, ServerResult::Hello(ours)),
    );
    let Some(open) = next() else { return };
    let session = Session::new();
    match how {
        Serve::RefuseOpen(error) => {
            answer(&mut stream, ServerMessage::error(Some(open.id), error));
            next();
            return;
        }
        Serve::StopAfterHello => return answer(&mut stream, ServerMessage::DaemonStopped),
        Serve::Seat | Serve::CloseDuringTurns | Serve::StopDuringTurns => {}
        _ => return,
    }
    let project = PathBuf::from("/project");
    let opened = Opened {
        session_id: session.id(),
        origin: SessionOrigin::new(project.clone(), project).unwrap(),
        catalogs: Box::default(),
    };
    answer(
        &mut stream,
        ServerMessage::ok(open.id, ServerResult::Opened(opened)),
    );
    let attach = next().unwrap();
    assert!(matches!(attach.call, ClientCall::Attach(_)));
    let snapshot = Snapshot::of(0, session.clone(), Vec::new());
    answer(
        &mut stream,
        ServerMessage::ok(attach.id, ServerResult::Snapshot(Box::new(snapshot))),
    );
    let turns = next().unwrap();
    match how {
        Serve::CloseDuringTurns => return,
        Serve::StopDuringTurns => return answer(&mut stream, ServerMessage::DaemonStopped),
        _ => {}
    }
    let ClientCall::Turns(params) = turns.call else {
        panic!("not a turns call: {:?}", turns.call);
    };
    answer(
        &mut stream,
        crate::test_support::turns_reply(turns.id, &params, 0, &session),
    );
    next();
}

/// A Daemon that serves its connections as `script` says, the last entry for good.
struct Daemon {
    _dir: tempfile::TempDir,
    target: Arc<Target>,
    connections: Arc<AtomicUsize>,
}

fn daemon(script: Vec<Serve>) -> Daemon {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("daemon.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let connections = Arc::new(AtomicUsize::new(0));
    let counted = connections.clone();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let at = counted.fetch_add(1, Ordering::SeqCst);
            let how = script[at.min(script.len() - 1)].clone();
            thread::spawn(move || serve(stream.unwrap(), how));
        }
    });
    Daemon {
        target: Arc::new(Target {
            socket,
            launcher: Arc::new(NoLaunch),
            patience: WAIT,
            version: test_build_id(),
        }),
        _dir: dir,
        connections,
    }
}

fn open() -> OpenParams {
    OpenParams {
        start: OpenStart::Resume { id: Uuid::new_v4() },
        cwd: "/project".into(),
        env: Default::default(),
    }
}

fn quick(within: Duration) -> Patience {
    Patience {
        within,
        pause: Duration::from_millis(5),
    }
}

fn reopened(target: Arc<Target>, patience: Patience) -> Result<Seated, ConnectError> {
    let (done, result) = mpsc::channel();
    let _reopening = reopen(target, open(), patience, move |seated| {
        let _ = done.send(seated);
    })
    .unwrap();
    result.recv_timeout(WAIT).expect("the wait ended")
}

#[test]
fn a_drop_before_hello_and_a_drop_after_hello_are_both_retried() {
    let daemon = daemon(vec![
        Serve::CloseBeforeHello,
        Serve::CloseAfterHello,
        Serve::Seat,
    ]);

    reopened(daemon.target.clone(), quick(WAIT)).unwrap();

    assert!(daemon.connections.load(Ordering::SeqCst) >= 3);
}

#[test]
fn a_drop_while_the_turns_are_on_the_way_is_retried() {
    let daemon = daemon(vec![Serve::CloseDuringTurns, Serve::Seat]);

    reopened(daemon.target.clone(), quick(WAIT)).unwrap();

    assert_eq!(daemon.connections.load(Ordering::SeqCst), 2);
}

#[test]
fn a_refusal_ends_the_wait_at_once() {
    let refusals = [
        Serve::RefuseOpen(RpcError::InvalidParams("no".into())),
        Serve::RefuseOpen(RpcError::Server(ServerError::NotFound {
            message: "gone".into(),
        })),
        Serve::TooNew,
    ];
    for refusal in refusals {
        let daemon = daemon(vec![refusal, Serve::Seat]);

        let error = reopened(daemon.target.clone(), quick(WAIT)).err().unwrap();

        assert!(
            matches!(
                error,
                ConnectError::Open(_) | ConnectError::NotFound(_) | ConnectError::ClientTooOld
            ),
            "{error:?}"
        );
        assert_eq!(daemon.connections.load(Ordering::SeqCst), 1);
    }
}

/// Connecting once more would start the Daemon the user just stopped (`miso stop`).
#[test]
fn a_daemon_the_user_stops_as_this_connects_ends_the_wait_at_once() {
    for stop in [
        Serve::StopBeforeHello,
        Serve::StopAfterHello,
        Serve::StopDuringTurns,
    ] {
        let daemon = daemon(vec![stop, Serve::Seat]);

        let error = reopened(daemon.target.clone(), quick(WAIT)).err().unwrap();

        assert!(matches!(error, ConnectError::Stopped), "{error:?}");
        assert_eq!(daemon.connections.load(Ordering::SeqCst), 1);
    }
}

/// The same for a Client that attaches for a Window, whose owner connects again on a loss.
#[test]
fn a_window_attach_tells_a_drop_during_the_turns_from_a_stop() {
    for (how, stopped) in [
        (Serve::CloseDuringTurns, false),
        (Serve::StopDuringTurns, true),
    ] {
        let daemon = daemon(vec![how]);

        let error = Client::open_window(&daemon.target, &open()).err().unwrap();

        assert_eq!(matches!(error, ConnectError::Stopped), stopped, "{error:?}");
        assert_eq!(
            matches!(error, ConnectError::Lost(_)),
            !stopped,
            "{error:?}"
        );
    }
}

#[test]
fn a_daemon_that_never_comes_back_is_given_up_on_attempt_in_progress_included() {
    // The silent one would hold its attempt far longer than the wait.
    for how in [Serve::CloseBeforeHello, Serve::Silent] {
        let daemon = daemon(vec![how]);
        let started = Instant::now();

        let within = Duration::from_millis(200);
        let error = reopened(daemon.target.clone(), quick(within))
            .err()
            .unwrap();

        assert!(started.elapsed() >= within);
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(matches!(error, ConnectError::Lost(_)), "{error:?}");
    }
}

#[test]
fn the_wait_is_60_seconds() {
    assert_eq!(Patience::default().within, Duration::from_secs(60));
}

#[test]
fn a_cancelled_wait_retries_no_more() {
    let mut daemon = daemon(vec![Serve::CloseBeforeHello]);
    // One attempt must be short: the cancel is seen after it.
    let target = Arc::get_mut(&mut daemon.target).unwrap();
    target.patience = Duration::from_millis(50);
    let (done, result) = mpsc::channel::<()>();
    let reopening = reopen(daemon.target.clone(), open(), quick(WAIT), move |_| {
        let _ = done.send(());
    })
    .unwrap();

    drop(reopening);

    // The callback is dropped unused once the thread has stopped.
    assert_eq!(
        result.recv_timeout(WAIT),
        Err(mpsc::RecvTimeoutError::Disconnected)
    );
}

/// It does not know the start that reopens an empty Session, and refuses it as unreadable.
#[test]
fn a_daemon_that_predates_the_empty_start_is_told_apart() {
    let daemon = daemon(vec![Serve::RefuseOpen(RpcError::InvalidParams(
        "no such start".into(),
    ))]);
    let empty = OpenParams {
        start: OpenStart::Empty { id: Uuid::new_v4() },
        ..open()
    };

    let error = Client::open_session(&daemon.target, &empty).err().unwrap();

    assert!(matches!(error, ConnectError::EmptyUnsupported), "{error:?}");
}
