//! The editor hanging up: every thread's connection closes, nothing is cancelled, and the process
//! can exit at once.

use std::sync::mpsc;
use std::thread;
use std::time::Instant;

use super::harness::{Daemon, Editor, WAIT};
use crate::acp::threads::Threads;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hanging_up_closes_every_threads_connection_and_cancels_nothing() {
    let daemon = Daemon::start();
    let threads = Threads::new(daemon.target());
    let editor = Editor::connect(&threads).await;
    let cwd = tempfile::tempdir().unwrap();
    let id = editor.new_session(cwd.path()).await;
    let mut first = daemon.seated();
    editor.new_session(cwd.path()).await;
    let mut second = daemon.seated();
    // A prompt is running when the editor goes: hanging up must not stop it.
    let _running = editor.prompt(&id, "keep going");
    first.next_prompt();

    editor.hang_up().await.expect("the agent ends cleanly");

    // The Daemon finishes the turns by itself: the Client sent it nothing on the way out.
    assert!(first.until_closed().is_empty());
    assert!(second.until_closed().is_empty());
}

/// A thread whose Daemon says nothing is blocked reading it. The runtime must still drop at once
/// after the editor hangs up, as it does when `miso acp` returns from `main`.
#[test]
fn the_runtime_drops_at_once_when_the_editor_hangs_up_on_a_silent_daemon() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let daemon = Daemon::start();
    let mut conn = runtime.block_on(async {
        let editor = Editor::connect(&Threads::new(daemon.target())).await;
        editor
            .new_session(tempfile::tempdir().unwrap().path())
            .await;
        let conn = daemon.seated();
        editor.hang_up().await.unwrap();
        conn
    });

    let (dropped, wait) = mpsc::channel();
    let started = Instant::now();
    thread::spawn(move || {
        drop(runtime);
        let _ = dropped.send(());
    });

    wait.recv_timeout(WAIT)
        .expect("the runtime drops without waiting for a read of the Daemon");
    assert!(started.elapsed() < WAIT);
    assert!(conn.until_closed().is_empty(), "the connection closed");
}
