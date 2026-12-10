use super::*;
use crate::agent::protocol::Command;

/// Signals are process-wide, so the tests that raise them must not overlap.
#[cfg(unix)]
static SIGNAL_TESTS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[test]
fn hard_exit_leaves_within_the_timeout_when_restoring_the_terminal_blocks() {
    let (exited, exit_seen) = std::sync::mpsc::channel();
    let started = std::time::Instant::now();
    hard_exit_with(
        || std::thread::sleep(std::time::Duration::from_secs(30)),
        std::time::Duration::from_millis(50),
        move || exited.send(()).unwrap(),
    );
    exit_seen.try_recv().expect("exit was called");
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
}

#[test]
fn hard_exit_restores_the_terminal_before_leaving() {
    let (order, seen) = std::sync::mpsc::channel();
    let restored = order.clone();
    hard_exit_with(
        move || restored.send("restore").unwrap(),
        std::time::Duration::from_secs(5),
        move || order.send("exit").unwrap(),
    );
    assert_eq!(seen.try_iter().collect::<Vec<_>>(), ["restore", "exit"]);
}

#[cfg(unix)]
#[tokio::test]
async fn signals_shut_the_agent_down_quit_the_ui_and_a_second_one_exits_hard() {
    let _serial = SIGNAL_TESTS.lock().await;
    for signal in [libc::SIGTERM, libc::SIGHUP] {
        let (commands, mut received) = tokio::sync::mpsc::unbounded_channel();
        let quit = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (hard, hard_exited) = tokio::sync::oneshot::channel();
        let forwarder = shutdown_on_signals(commands, quit.clone(), move || {
            let _ = hard.send(());
        })
        .unwrap();
        // The handlers are registered, so the signal is caught instead of ending the test.
        // SAFETY: raising a signal in this process has no memory-safety preconditions.
        assert_eq!(unsafe { libc::raise(signal) }, 0);
        let command = tokio::time::timeout(std::time::Duration::from_secs(2), received.recv())
            .await
            .expect("the signal reaches the agent as a command");
        assert!(matches!(command, Some(Command::Shutdown)), "{command:?}");
        assert!(quit.load(std::sync::atomic::Ordering::SeqCst));

        assert_eq!(unsafe { libc::raise(signal) }, 0);
        tokio::time::timeout(std::time::Duration::from_secs(2), hard_exited)
            .await
            .expect("a second signal exits hard")
            .unwrap();
        forwarder.await.unwrap();
    }
}
