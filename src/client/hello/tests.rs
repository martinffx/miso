use super::*;
use crate::protocol::Incoming;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::sync::Mutex;

/// What the old Daemon calls itself and what the Daemon a Launcher starts reports.
const OLD_BUILD: &str = "0.0.1+old";
const OLD_PID: u32 = 4242;

/// Answers each connection's `hello` as a Daemon of `build` with `pid` would.
fn serve(listener: UnixListener, build: &'static str, pid: u32) {
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { return };
            thread::spawn(move || {
                let mut lines = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                lines.read_line(&mut line).unwrap();
                let Ok(ClientMessage {
                    id,
                    call: ClientCall::Hello(params),
                }) = ClientMessage::parse(&line)
                else {
                    panic!("expected a hello, got {line}");
                };
                let answer = if params.version == build {
                    ServerMessage::ok(
                        id,
                        ServerResult::Hello(HelloResult {
                            version: build.into(),
                            pid,
                        }),
                    )
                } else {
                    ServerMessage::error(
                        Some(id),
                        RpcError::Server(ServerError::VersionMismatch {
                            daemon_version: build.into(),
                            pid,
                        }),
                    )
                };
                let mut stream = stream;
                writeln!(stream, "{}", serde_json::to_string(&answer).unwrap()).unwrap();
                // Stay connected until the Client leaves.
                let _ = lines.read_line(&mut String::new());
            });
        }
    });
}

/// An old Daemon that holds the instance lock and listens, a fake process table that decides
/// which signal ends it, and a Launcher that starts the Daemon that replaces it.
struct World {
    _dir: tempfile::TempDir,
    socket: PathBuf,
    lock: PathBuf,
    /// The old Daemon's hold on the lock; the signal that ends it lets go a moment later, so the
    /// wait for the lock is observable.
    held: Mutex<Option<File>>,
    dies_on: Option<Signal>,
    /// The build the Daemon the Launcher starts reports.
    starts: &'static str,
    /// When set, a SIGTERM is answered by another Client having already replaced the old Daemon
    /// with one of this build, which holds the lock from then on.
    replaced_by: Option<&'static str>,
    signals: Mutex<Vec<(u32, Signal)>>,
    /// For each launch, whether the lock was free at that moment.
    launched_with_free_lock: Mutex<Vec<bool>>,
}

impl World {
    /// An old Daemon of `build`, which `dies_on` ends; `None` never lets go.
    fn new(build: &'static str, dies_on: Option<Signal>, starts: &'static str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (socket, lock) = (
            dir.path().join("daemon.sock"),
            dir.path().join("daemon.lock"),
        );
        let held = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock)
            .unwrap();
        flock_exclusive(&held).unwrap();
        serve(UnixListener::bind(&socket).unwrap(), build, OLD_PID);
        Self {
            _dir: dir,
            socket,
            lock,
            held: Mutex::new(Some(held)),
            dies_on,
            starts,
            replaced_by: None,
            signals: Mutex::default(),
            launched_with_free_lock: Mutex::default(),
        }
    }

    fn target(&self, kill_after: Duration, patience: Duration) -> Target<'_> {
        Target {
            socket: self.socket.clone(),
            lock: self.lock.clone(),
            launcher: self,
            signaller: self,
            patience,
            kill_after,
        }
    }

    fn signals(&self) -> Vec<(u32, Signal)> {
        self.signals.lock().unwrap().clone()
    }

    fn launches(&self) -> Vec<bool> {
        self.launched_with_free_lock.lock().unwrap().clone()
    }
}

impl Signaller for World {
    fn signal(&self, pid: u32, signal: Signal) -> io::Result<()> {
        self.signals.lock().unwrap().push((pid, signal));
        if let (Signal::Term, Some(build)) = (signal, self.replaced_by) {
            let _ = std::fs::remove_file(&self.socket);
            serve(UnixListener::bind(&self.socket)?, build, 9);
        }
        if self.dies_on == Some(signal) {
            let _ = std::fs::remove_file(&self.socket);
            let held = self.held.lock().unwrap().take();
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(100));
                drop(held);
            });
        }
        Ok(())
    }
}

impl Launcher for World {
    fn launch(&self) -> io::Result<()> {
        let free = File::open(&self.lock).is_ok_and(|file| flock_exclusive(&file).is_ok());
        self.launched_with_free_lock.lock().unwrap().push(free);
        serve(UnixListener::bind(&self.socket)?, self.starts, 7);
        Ok(())
    }
}

const SOON: Duration = Duration::from_secs(5);

#[test]
fn a_matching_daemon_is_greeted_and_left_alone() {
    let world = World::new(BUILD_ID, Some(Signal::Term), BUILD_ID);

    for kind in [Connecting::First, Connecting::Reconnect] {
        Client::connect_greeted(&world.target(SOON, SOON), kind).unwrap();
    }

    assert!(world.signals().is_empty());
    assert!(world.launches().is_empty());
}

#[test]
fn a_first_connect_stops_an_old_daemon_waits_for_its_lock_and_starts_its_own() {
    let world = World::new(OLD_BUILD, Some(Signal::Term), BUILD_ID);

    Client::connect_greeted(&world.target(SOON, SOON), Connecting::First).unwrap();

    assert_eq!(world.signals(), [(OLD_PID, Signal::Term)]);
    assert_eq!(
        world.launches(),
        [true],
        "one daemon was started, after the old one let go of the lock"
    );
}

#[test]
fn a_daemon_that_ignores_sigterm_is_killed_after_the_grace() {
    let world = World::new(OLD_BUILD, Some(Signal::Kill), BUILD_ID);

    Client::connect_greeted(
        &world.target(Duration::from_millis(150), SOON),
        Connecting::First,
    )
    .unwrap();

    assert_eq!(
        world.signals(),
        [(OLD_PID, Signal::Term), (OLD_PID, Signal::Kill)]
    );
    assert_eq!(world.launches(), [true]);
}

#[test]
fn a_daemon_that_survives_sigkill_is_reported_and_nothing_is_started() {
    let world = World::new(OLD_BUILD, None, BUILD_ID);

    let error = Client::connect_greeted(
        &world.target(Duration::from_millis(100), Duration::from_millis(100)),
        Connecting::First,
    )
    .err()
    .expect("the old daemon never lets go");

    assert!(
        matches!(error, ConnectError::NotStopped { pid: OLD_PID }),
        "{error}"
    );
    assert_eq!(
        world.signals(),
        [(OLD_PID, Signal::Term), (OLD_PID, Signal::Kill)]
    );
    assert!(world.launches().is_empty());
}

#[test]
fn a_reconnect_to_another_build_stops_with_the_upgrade_message() {
    let world = World::new(OLD_BUILD, Some(Signal::Term), BUILD_ID);

    let error = Client::connect_greeted(&world.target(SOON, SOON), Connecting::Reconnect)
        .err()
        .expect("a mismatch on a reconnect");

    assert!(matches!(error, ConnectError::Upgraded), "{error}");
    assert_eq!(error.to_string(), "Miso was upgraded; restart");
    assert_eq!(
        world.signals(),
        [],
        "the other build's daemon is left alone"
    );
    assert!(world.launches().is_empty());
}

#[test]
fn a_replacement_that_is_still_another_build_is_an_error_not_a_loop() {
    let world = World::new(OLD_BUILD, Some(Signal::Term), OLD_BUILD);

    let error = Client::connect_greeted(&world.target(SOON, SOON), Connecting::First)
        .err()
        .expect("the new daemon is still old");

    assert!(
        matches!(&error, ConnectError::StillMismatched { daemon_build } if daemon_build == OLD_BUILD),
        "{error}"
    );
    assert_eq!(world.signals().len(), 1, "it stopped one daemon, once");
}

#[test]
fn a_daemon_another_client_already_replaced_is_not_killed() {
    let mut world = World::new(OLD_BUILD, None, BUILD_ID);
    world.replaced_by = Some(BUILD_ID);

    Client::connect_greeted(
        &world.target(Duration::from_millis(150), SOON),
        Connecting::First,
    )
    .unwrap();

    assert_eq!(world.signals(), [(OLD_PID, Signal::Term)]);
    assert!(world.launches().is_empty());
}

#[test]
fn a_replacement_of_another_old_build_is_an_error_and_is_not_killed() {
    let mut world = World::new(OLD_BUILD, None, BUILD_ID);
    world.replaced_by = Some("0.0.2+other");

    let error = Client::connect_greeted(
        &world.target(Duration::from_millis(150), SOON),
        Connecting::First,
    )
    .err()
    .expect("the replacement is another old build");

    assert!(
        matches!(&error, ConnectError::StillMismatched { daemon_build } if daemon_build == "0.0.2+other"),
        "{error}"
    );
    assert_eq!(world.signals(), [(OLD_PID, Signal::Term)]);
}

/// A Daemon that accepts and closes `closes` connections without answering, as one does that
/// drops its listener while a Client sits in its backlog, then answers as this build.
fn closes_then_serves(socket: &Path, closes: usize) {
    let listener = UnixListener::bind(socket).unwrap();
    thread::spawn(move || {
        for _ in 0..closes {
            drop(listener.accept());
        }
        serve(listener, BUILD_ID, 7);
    });
}

/// A Target whose Launcher and Signaller must never be used.
struct Untouched;

impl Launcher for Untouched {
    fn launch(&self) -> io::Result<()> {
        panic!("no daemon should be started");
    }
}

impl Signaller for Untouched {
    fn signal(&self, _: u32, _: Signal) -> io::Result<()> {
        panic!("no daemon should be signalled");
    }
}

fn target_at(socket: PathBuf) -> Target<'static> {
    Target {
        lock: socket.with_file_name("daemon.lock"),
        socket,
        launcher: &Untouched,
        signaller: &Untouched,
        patience: SOON,
        kill_after: SOON,
    }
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
fn pids_that_would_signal_a_group_or_init_are_refused() {
    for pid in [0, 1, u32::MAX] {
        let error = OsSignals.signal(pid, Signal::Term).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "pid {pid}");
    }
}

#[test]
fn an_old_daemon_whose_lock_file_is_gone_is_replaced_without_a_kill() {
    let world = World::new(OLD_BUILD, Some(Signal::Term), BUILD_ID);
    std::fs::remove_file(&world.lock).unwrap();

    Client::connect_greeted(&world.target(SOON, SOON), Connecting::First).unwrap();

    assert_eq!(world.signals(), [(OLD_PID, Signal::Term)]);
    assert_eq!(world.launches().len(), 1, "one daemon was started");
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
