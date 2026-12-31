use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use tokio::net::UnixStream;
use tokio::task::JoinHandle;

use super::*;
use crate::test_support::{Fixture, eventually, instant};
use miso_client::OpenStart;
use miso_core::project::ClientEnv;

const GRACE: Duration = Duration::from_millis(200);

fn start(fixture: &Fixture, grace: Duration) -> JoinHandle<io::Result<Stop>> {
    let (dir, registry) = (fixture.tmp.path().join("run"), fixture.registry.clone());
    tokio::spawn(async move {
        let lock = InstanceLock::take(&dir)?;
        run(
            &lock,
            &dir,
            grace,
            registry,
            miso_client::test_build_id(),
            ClientEnv::default(),
        )
        .await
    })
}

fn socket(fixture: &Fixture) -> PathBuf {
    fixture.tmp.path().join("run").join(SOCKET_FILE)
}

async fn connect(fixture: &Fixture) -> UnixStream {
    let path = socket(fixture);
    eventually("the socket accepts", || {
        std::os::unix::net::UnixStream::connect(&path).is_ok()
    })
    .await;
    UnixStream::connect(&path).await.unwrap()
}

async fn stopped(daemon: JoinHandle<io::Result<Stop>>) -> Stop {
    tokio::time::timeout(Duration::from_secs(10), daemon)
        .await
        .expect("the daemon stops")
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn a_second_daemon_fails_on_the_lock_and_the_first_keeps_serving() {
    let fixture = Fixture::new(instant("hi")).await;
    let first = start(&fixture, Duration::from_secs(60));
    let _client = connect(&fixture).await;

    let error = InstanceLock::take(&fixture.tmp.path().join("run")).unwrap_err();

    assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
    assert!(!first.is_finished());
    UnixStream::connect(socket(&fixture)).await.unwrap();
    first.abort();
}

#[tokio::test]
async fn the_lock_is_free_once_the_daemon_has_stopped() {
    let fixture = Fixture::new(instant("hi")).await;
    assert_eq!(stopped(start(&fixture, GRACE)).await, Stop::Idle);

    assert_eq!(stopped(start(&fixture, GRACE)).await, Stop::Idle);
}

#[tokio::test]
async fn a_shutdown_request_is_answered_and_stops_the_daemon_as_a_signal_does() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let fixture = Fixture::new(instant("hi")).await;
    let daemon = start(&fixture, Duration::from_secs(60));
    let (read, mut write) = connect(&fixture).await.into_split();
    let mut read = BufReader::new(read);
    let id = uuid::Uuid::new_v4();
    let hello = serde_json::json!({"jsonrpc": "2.0", "id": id, "method": "hello",
        "params": {"version": "0.0.0"}});
    let shutdown = serde_json::json!({"jsonrpc": "2.0", "id": id, "method": "shutdown",
        "params": {}});
    let mut line = String::new();

    write
        .write_all(format!("{hello}\n{shutdown}\n").as_bytes())
        .await
        .unwrap();
    read.read_line(&mut line).await.unwrap();
    line.clear();
    read.read_line(&mut line).await.unwrap();

    let answer: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(answer["result"], "Shutdown");
    assert_eq!(stopped(daemon).await, Stop::Signal(libc::SIGTERM));
}

/// A stop is a crash: a root that saw its Clients leave would close, which a crash does not do.
#[tokio::test]
async fn a_stopped_daemon_keeps_its_clients_until_the_process_ends() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let fixture = Fixture::new(instant("hi")).await;
    let daemon = start(&fixture, Duration::from_secs(60));
    let (read, mut write) = connect(&fixture).await.into_split();
    let mut lines = BufReader::new(read).lines();
    let id = uuid::Uuid::new_v4();
    for (method, params) in [
        ("hello", serde_json::json!({"version": "0.0.0"})),
        (
            "open",
            serde_json::json!({"start": "New", "cwd": fixture.launch(), "env": {"SHELL": "/bin/sh"}}),
        ),
        ("shutdown", serde_json::json!({})),
    ] {
        let request =
            serde_json::json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        write
            .write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();
        let answer = lines.next_line().await.unwrap().unwrap();
        assert!(answer.contains("result"), "{answer}");
    }

    assert_eq!(stopped(daemon).await, Stop::Signal(libc::SIGTERM));

    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(fixture.registry.live_roots().len(), 1);
}

#[tokio::test]
async fn the_runtime_directory_and_lock_are_private() {
    let fixture = Fixture::new(instant("hi")).await;
    let daemon = start(&fixture, Duration::from_secs(60));
    let _client = connect(&fixture).await;

    let dir = fixture.tmp.path().join("run");
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o7777;
    assert_eq!(mode(&dir), 0o700);
    assert_eq!(mode(&dir.join(LOCK_FILE)), 0o600);
    daemon.abort();
}

#[tokio::test]
async fn a_stale_socket_is_replaced() {
    let fixture = Fixture::new(instant("hi")).await;
    let dir = fixture.tmp.path().join("run");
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

    let daemon = start(&fixture, GRACE);

    let _client = connect(&fixture).await;
    drop(_client);
    assert_eq!(stopped(daemon).await, Stop::Idle);
}

#[tokio::test]
async fn an_idle_daemon_exits_after_the_grace_and_removes_its_socket() {
    let fixture = Fixture::new(instant("hi")).await;
    let started = Instant::now();

    assert_eq!(stopped(start(&fixture, GRACE)).await, Stop::Idle);

    assert!(started.elapsed() >= GRACE);
    assert!(!socket(&fixture).exists());
}

#[tokio::test]
async fn a_connected_client_keeps_the_daemon_alive_until_it_leaves() {
    let fixture = Fixture::new(instant("hi")).await;
    let daemon = start(&fixture, GRACE);
    let client = connect(&fixture).await;

    tokio::time::sleep(GRACE * 3).await;
    assert!(!daemon.is_finished());

    drop(client);
    assert_eq!(stopped(daemon).await, Stop::Idle);
}

#[tokio::test]
async fn a_live_root_keeps_the_daemon_alive_until_it_stops() {
    let fixture = Fixture::new(instant("hi")).await;
    let env = ClientEnv::from_vars([("SHELL", "/bin/sh")]);
    let attached = fixture
        .registry
        .open(OpenStart::New, fixture.launch(), env)
        .await
        .unwrap();
    // Started once the root is live: a slow open must not use up the grace.
    let daemon = start(&fixture, GRACE);

    tokio::time::sleep(GRACE * 3).await;
    assert!(!daemon.is_finished());

    drop(attached);
    assert_eq!(stopped(daemon).await, Stop::Idle);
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
