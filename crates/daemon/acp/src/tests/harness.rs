//! What the tests share: an `Editor` against the agent, and a scripted `Daemon` it connects to.
//! Every wait has a timeout, and nothing touches the real home, socket or Daemon.
//!
//! One file per role: the `editor`, the scripted `daemon` and the `script` of what its root writes.

use std::future::Future;
use std::time::Duration;

mod daemon;
mod editor;
mod script;

pub(crate) use daemon::{Conn, Daemon, HeldChild, Silent, Stored};
pub(crate) use editor::{
    Asked, Editor, Form, Opening, Prompted, Seen, chunk_text, with_forms, with_subagents,
    with_toggles,
};
pub(crate) use script::{Script, submitted, take_up};

/// How long any wait lasts before the test fails.
pub(super) const WAIT: Duration = Duration::from_secs(5);

/// Awaits `future`, failing the test when it takes longer than `WAIT`.
pub(super) async fn within<T>(what: &str, future: impl Future<Output = T>) -> T {
    tokio::time::timeout(WAIT, future)
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
}

/// Waits until `check` holds, polling.
pub(super) async fn eventually(what: &str, mut check: impl FnMut() -> bool) {
    within(what, async {
        while !check() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
}
