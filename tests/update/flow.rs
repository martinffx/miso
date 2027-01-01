//! The whole of a Self-Update on the real binary (US-1, US-2): a TUI with a draft in Plan Mode,
//! from the check to the relaunch, against the fake release server.
//!
//! The server is held while the test types, so that nothing moves on before the draft is there.

use super::relaunch::{draft, handovers, submit_with_a_mark_at_the_cursor};
use super::restart::{INSTALL_WAIT, Published};
use super::*;
use std::sync::PoisonError;
use std::time::{Duration, Instant};

const ARCHIVE: &str = "/download/v0.3.0/miso-test.tar.gz";

/// A TUI of the installed `miso` 0.2.0 in Plan Mode, with `settings` in its config.
fn start_in_plan_mode(published: &Published, settings: &str) -> Pty {
    let home = &published.home;
    // No Trust Prompt, here or after the relaunch.
    home.append_config(&format!(
        "{settings}[projects.\"{}\"]\ntrust = \"trusted\"",
        home.workspace.display()
    ));
    let mut command = published.command();
    command.env("TERM", "xterm-256color");
    let mut tui = Pty::spawn(command);
    tui.wait_for("code mode");
    tui.type_in("\x1b[Z");
    tui.wait_for("plan");
    tui
}

/// Waits for the release to be installed, then for the TUI to be on it with all it had.
fn moves_over(published: &Published, tui: &mut Pty) {
    let started = Instant::now();
    // The release is a short script, where `miso` was the binary.
    while std::fs::metadata(&published.path).expect("miso").len() > 4096 {
        assert!(started.elapsed() < INSTALL_WAIT, "never installed");
        std::thread::sleep(Duration::from_millis(20));
    }

    // The old image gives the terminal back, and the new one takes it.
    tui.wait_for("\x1b[?1049l");
    tui.wait_for("\x1b[?1049h");
    tui.wait_for_all(&["Updated", "0.3.0", "plan", "hello", "orld"]);
    submit_with_a_mark_at_the_cursor(tui);
    assert_eq!(handovers(&published.home), Vec::<PathBuf>::new());
    assert_eq!(published.reconnect().1, "0.3.0");
}

#[test]
fn with_auto_a_release_is_installed_and_the_tui_moves_over_with_its_draft_and_mode() {
    let published = Published::new();
    let _stop = StopDaemon(&published.home);
    let held = published
        .gate
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let mut tui = start_in_plan_mode(&published, "update = \"auto\"\n");
    draft(&mut tui);

    drop(held);

    moves_over(&published, &mut tui);
}

#[test]
fn with_ask_nothing_is_downloaded_until_update_is_chosen_and_then_the_tui_moves_over() {
    let published = asked_then("\r");

    assert!(!saved_auto(&published));
}

#[test]
fn always_saves_auto_which_installs_the_release_on_offer() {
    let published = asked_then("2");

    assert!(saved_auto(&published));
}

fn saved_auto(published: &Published) -> bool {
    let config =
        std::fs::read_to_string(published.home.config_dir().join("miso.toml")).expect("miso.toml");
    config.contains("update = \"auto\"")
}

/// Answers the Update Prompt with `choice` and waits for the TUI to move over.
fn asked_then(choice: &str) -> Published {
    let published = Published::new();
    let stop = StopDaemon(&published.home);
    let asked = || {
        let asked = published.asked.lock();
        asked.unwrap_or_else(PoisonError::into_inner).clone()
    };
    // Held until `/update` is sent, so that the prompt does not open under the keys before it.
    let held = published
        .gate
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let mut tui = start_in_plan_mode(&published, "");
    tui.type_in("/update\r");
    drop(held);
    tui.wait_for("Always");
    // The prompt ignores Enter for a second after it opens.
    std::thread::sleep(Duration::from_millis(1100));
    let before = asked();
    assert!(!before.is_empty(), "the release was looked for");
    assert!(before.iter().all(|path| path == "/latest"), "{before:?}");

    // Held again, so that the draft is typed before the release is there.
    let held = published
        .gate
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    tui.type_in(choice);
    harness::eventually("the archive is asked for", || {
        asked().iter().any(|path| path == ARCHIVE).then_some(())
    });
    draft(&mut tui);
    drop(held);

    moves_over(&published, &mut tui);
    drop(stop);
    published
}
