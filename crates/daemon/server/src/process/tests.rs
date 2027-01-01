use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use tokio::task::JoinHandle;

use super::*;
use crate::test_support::{Exchange, Fixture, dial, eventually, instant, stopped};
use miso_client::{ClientCall, OpenParams, OpenStart, ServerResult};
use miso_core::project::ClientEnv;
use uuid::Uuid;

mod stop;

/// The Idle Grace the Daemon used to exit after, long since gone: a Daemon alive that long after
/// its last Client left is one nothing ends but a `shutdown`, a signal or a crash.
const FORMER_IDLE_GRACE: Duration = Duration::from_secs(5 * 60);

fn start(fixture: &Fixture) -> JoinHandle<io::Result<Stop>> {
    let (dir, registry) = (fixture.tmp.path().join("run"), fixture.registry.clone());
    tokio::spawn(async move {
        let lock = InstanceLock::take(&dir)?;
        run(
            &lock,
            &dir,
            registry,
            miso_client::test_build_id(),
            ClientEnv::default(),
            None,
        )
        .await
    })
}

/// The Daemon's runtime directory, which holds its lock and its socket.
fn run_dir(fixture: &Fixture) -> PathBuf {
    fixture.tmp.path().join("run")
}

fn socket(fixture: &Fixture) -> PathBuf {
    run_dir(fixture).join(SOCKET_FILE)
}

/// Connects to the Daemon and greets it: a Daemon answers `hello` only while it serves.
async fn connect(fixture: &Fixture) -> Exchange {
    let mut client = dial(&run_dir(fixture)).await;
    client.hello().await;
    client
}

/// Moves the test clock past the Idle Grace the Daemon used to exit after, without waiting it out,
/// then lets time run again. The clock is paused only here: a paused clock advances itself to the
/// next timer whenever the runtime has no work to do, which would fire a test's own deadlines
/// early.
async fn pass_the_former_grace() {
    // A timer a call leaves behind starts when it first runs.
    tokio::task::yield_now().await;
    tokio::time::pause();
    // A second at a step, for twice the grace: whatever watches the clock, whatever its period,
    // sees the whole of the grace go by.
    for _ in 0..(FORMER_IDLE_GRACE.as_secs() * 2) {
        tokio::time::advance(Duration::from_secs(1)).await;
        // A timer re-arms from when it fires: let the Daemon run before the next step.
        for _ in 0..4 {
            tokio::task::yield_now().await;
        }
    }
    tokio::time::resume();
}

/// Stops a Daemon the test has finished with, the one way a Daemon stops in these tests.
async fn shut_down(fixture: &Fixture, daemon: JoinHandle<io::Result<Stop>>) -> Stop {
    let mut client = connect(fixture).await;
    client.shut_down().await;
    stopped(daemon).await
}

#[tokio::test]
async fn a_second_daemon_fails_on_the_lock_and_the_first_keeps_serving() {
    let fixture = Fixture::new(instant("hi")).await;
    let first = start(&fixture);
    let _client = connect(&fixture).await;

    let error = InstanceLock::take(&run_dir(&fixture)).unwrap_err();

    assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
    assert!(!first.is_finished());
    connect(&fixture).await;
    first.abort();
}

#[tokio::test]
async fn the_lock_is_free_once_the_daemon_has_stopped() {
    let fixture = Fixture::new(instant("hi")).await;
    assert_eq!(
        shut_down(&fixture, start(&fixture)).await,
        Stop::Signal(libc::SIGTERM)
    );

    assert_eq!(
        shut_down(&fixture, start(&fixture)).await,
        Stop::Signal(libc::SIGTERM)
    );
}

/// The Daemon has no idle exit: with no Client and no live root it keeps serving, long after the
/// Idle Grace it used to exit on, and it answers a Client once that time has passed.
#[tokio::test]
async fn a_daemon_with_no_client_and_no_live_root_keeps_serving() {
    let fixture = Fixture::new(instant("hi")).await;
    let daemon = start(&fixture);
    eventually("the socket is bound", || socket(&fixture).exists()).await;

    // Nobody has connected at all.
    pass_the_former_grace().await;
    assert!(!daemon.is_finished(), "no exit with no Client");

    // One Client greets the Daemon and leaves: no Client holds it and no root is live.
    drop(connect(&fixture).await);
    // The Daemon reaps the connection before the clock jumps again.
    tokio::time::sleep(Duration::from_millis(50)).await;
    pass_the_former_grace().await;
    assert!(!daemon.is_finished(), "no exit after its last Client left");

    // And it still answers, as only a Daemon that serves does.
    let mut client = connect(&fixture).await;
    client.shut_down().await;
    assert_eq!(stopped(daemon).await, Stop::Signal(libc::SIGTERM));
}

#[tokio::test]
async fn a_shutdown_request_is_answered_and_stops_the_daemon_as_a_signal_does() {
    let fixture = Fixture::new(instant("hi")).await;
    let daemon = start(&fixture);
    let mut client = connect(&fixture).await;
    client.shut_down().await;

    assert_eq!(stopped(daemon).await, Stop::Signal(libc::SIGTERM));
}

/// A stop is a crash: a root that saw its Clients leave would close, which a crash does not do.
#[tokio::test]
async fn a_stopped_daemon_keeps_its_clients_until_the_process_ends() {
    let fixture = Fixture::new(instant("hi")).await;
    let daemon = start(&fixture);
    let mut client = connect(&fixture).await;
    let open = ClientCall::Open(OpenParams {
        start: OpenStart::New,
        cwd: fixture.launch(),
        env: BTreeMap::from([("SHELL".to_owned(), "/bin/sh".to_owned())]),
    });
    let opened = client.call(Uuid::new_v4(), open).await;
    assert!(matches!(opened, ServerResult::Opened(_)), "{opened:?}");
    client.shut_down().await;

    assert_eq!(stopped(daemon).await, Stop::Signal(libc::SIGTERM));

    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(fixture.registry.live_roots().len(), 1);
}

#[tokio::test]
async fn the_runtime_directory_and_lock_are_private() {
    let fixture = Fixture::new(instant("hi")).await;
    let daemon = start(&fixture);
    let _client = connect(&fixture).await;

    let dir = run_dir(&fixture);
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o7777;
    assert_eq!(mode(&dir), 0o700);
    assert_eq!(mode(&dir.join(LOCK_FILE)), 0o600);
    daemon.abort();
}

#[tokio::test]
async fn a_stale_socket_is_replaced() {
    let fixture = Fixture::new(instant("hi")).await;
    let dir = run_dir(&fixture);
    create_private_directory(&dir).unwrap();
    drop(std::os::unix::net::UnixListener::bind(socket(&fixture)).unwrap());
    assert!(socket(&fixture).exists());
    // A dropped listener can still accept for a moment (seen on macOS); start once it is stale.
    let path = socket(&fixture);
    eventually("the socket is stale", || {
        std::os::unix::net::UnixStream::connect(&path)
            .is_err_and(|error| error.kind() == io::ErrorKind::ConnectionRefused)
    })
    .await;

    let daemon = start(&fixture);

    assert_eq!(
        shut_down(&fixture, daemon).await,
        Stop::Signal(libc::SIGTERM)
    );
}

/// A root that closes leaves the Daemon serving: nothing but a stop ends it.
#[tokio::test]
async fn a_root_that_closes_leaves_the_daemon_serving() {
    let fixture = Fixture::new(instant("hi")).await;
    let env = ClientEnv::from_vars([("SHELL", "/bin/sh")]);
    let attached = fixture
        .registry
        .open(OpenStart::New, fixture.launch(), env)
        .await
        .unwrap();
    let daemon = start(&fixture);

    // The Daemon serves while the root is live, and holds no Client once this one leaves.
    connect(&fixture).await;
    drop(attached);
    eventually("the root closes", || {
        fixture.registry.live_roots().is_empty()
    })
    .await;
    // The Daemon let the root's slot go before the clock jumps.
    tokio::time::sleep(Duration::from_millis(50)).await;

    pass_the_former_grace().await;
    assert!(!daemon.is_finished(), "no exit once the last root closed");

    assert_eq!(
        shut_down(&fixture, daemon).await,
        Stop::Signal(libc::SIGTERM)
    );
    fixture.settle().await;
}

#[test]
fn a_stuck_blocking_task_does_not_keep_a_stopped_daemons_runtime() {
    let dir = tempfile::tempdir().unwrap();
    let lock = InstanceLock::take(dir.path()).unwrap();
    let runtime = Runtime::new().unwrap();
    let (release, parked) = std::sync::mpsc::channel::<()>();
    let (started, running) = std::sync::mpsc::channel();
    runtime.spawn_blocking(move || {
        started.send(()).unwrap();
        let _ = parked.recv();
    });
    running.recv().unwrap();

    drop(lock);
    let (ended, end) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        end_runtime_within(runtime, Duration::from_millis(100));
        ended.send(()).unwrap();
    });

    end.recv_timeout(Duration::from_secs(10))
        .expect("the runtime ends with the task still blocked");
    InstanceLock::take(dir.path()).unwrap();
    drop(release);
}

#[test]
fn a_lock_released_while_a_starting_daemon_waits_is_taken() {
    let dir = tempfile::tempdir().unwrap();
    let stopping = InstanceLock::take(dir.path()).unwrap();
    // Longer than the moment `flock_exclusive` itself retries for.
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        drop(stopping);
    });

    take_within(dir.path(), Duration::from_secs(10)).unwrap();
    release.join().unwrap();
}

#[test]
fn a_lock_that_stays_held_is_refused_once_the_wait_is_over() {
    let dir = tempfile::tempdir().unwrap();
    let _held = InstanceLock::take(dir.path()).unwrap();
    let started = std::time::Instant::now();

    let error = take_within(dir.path(), Duration::from_millis(400)).unwrap_err();

    assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
    assert!(started.elapsed() >= Duration::from_millis(400));
}
