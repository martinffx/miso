//! `stop_all_claude_processes` against a fake `claude`. It is final for its process, so this file
//! holds one test.

#[path = "support/fake_claude.rs"]
mod fake_claude;

use claude_agent::{Error, stop_all_claude_processes};
use fake_claude::Fake;
use std::time::Duration;

#[tokio::test]
async fn every_running_claude_gets_a_sigterm_and_no_new_one_starts() {
    let mut fake = Fake::new("term_saves");
    // Far longer than the test waits: a SIGKILL after the grace cannot be what stops it.
    fake.options.stop_grace = Duration::from_secs(60);
    let process = fake.start().await.expect("start");

    stop_all_claude_processes();

    // A trap wrote it, so the signal was a SIGTERM.
    wait_until("claude traps a SIGTERM", || {
        fake.record("termed").trim() == "term"
    })
    .await;
    assert!(matches!(fake.start().await, Err(Error::Spawn(_))));

    // Dropping it clears the helper it left in its group.
    let helper: i32 = fake.record("grandchild").trim().parse().expect("pid");
    drop(process);
    // SAFETY: signal 0 only checks that the process exists.
    wait_until(
        "the helper is gone",
        || unsafe { libc::kill(helper, 0) } != 0,
    )
    .await;
}

async fn wait_until(what: &str, done: impl Fn() -> bool) {
    for _ in 0..1000 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting until {what}");
}
