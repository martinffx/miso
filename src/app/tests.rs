use super::*;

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
async fn a_signal_quits_the_ui_and_a_second_one_exits_hard() {
    let _serial = SIGNAL_TESTS.lock().await;
    for signal in [libc::SIGTERM, libc::SIGHUP] {
        let quit = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (hard, hard_exited) = tokio::sync::oneshot::channel();
        let forwarder = shutdown_on_signals(quit.clone(), move || {
            let _ = hard.send(());
        })
        .unwrap();
        // The handlers are registered, so the signal is caught instead of ending the test.
        // SAFETY: raising a signal in this process has no memory-safety preconditions.
        assert_eq!(unsafe { libc::raise(signal) }, 0);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while !quit.load(std::sync::atomic::Ordering::SeqCst) {
            assert!(std::time::Instant::now() < until, "the signal quits the UI");
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }

        assert_eq!(unsafe { libc::raise(signal) }, 0);
        tokio::time::timeout(std::time::Duration::from_secs(2), hard_exited)
            .await
            .expect("a second signal exits hard")
            .unwrap();
        forwarder.await.unwrap();
    }
}

#[test]
fn the_display_mode_and_cursor_are_chosen_from_the_config() {
    let cursor = miso_core::view_state::CursorStyle {
        shape: miso_core::view_state::CursorShape::Bar,
        blink: false,
    };
    for (fullscreen, mode) in [
        (false, DisplayMode::Scrollback),
        (true, DisplayMode::Fullscreen),
    ] {
        let config = Config {
            fullscreen,
            cursor,
            ..Config::default()
        };

        let metadata = selection_metadata(
            &config,
            Vec::new(),
            Arc::default(),
            &ModelNames::default(),
            Path::new("."),
            PermissionsOverview::default(),
            Vec::new(),
            SandboxStatus::Off,
        );

        assert_eq!(metadata.display_mode, mode);
        assert_eq!(metadata.cursor, cursor);
    }
}

#[tokio::test]
async fn a_panic_is_not_repeated_in_the_error_that_ends_fullscreen_mode() {
    let error = tokio::task::spawn_blocking::<_, ()>(|| panic!("boom"))
        .await
        .unwrap_err();

    let fullscreen = ui_stopped(&error, DisplayMode::Fullscreen).to_string();
    let scrollback = ui_stopped(&error, DisplayMode::Scrollback).to_string();

    assert_eq!(fullscreen, "the UI stopped on a panic");
    assert!(scrollback.contains("boom"), "{scrollback}");
}
