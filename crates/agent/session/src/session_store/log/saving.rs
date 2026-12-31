//! Whether this process still saves Session Logs. A stop of the Daemon is a crash (ADR-0015), so
//! the logs must not record what the stop itself ends: a killed command, a dropped stream.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// How long `stop_saving` waits for the commits already queued.
pub const SAVE_GRACE: Duration = Duration::from_secs(1);

/// The sender is cloned into every queued commit, so the receiver sees when the last is written.
type Gate = Option<(Sender<()>, Receiver<()>)>;

/// `None` once the process has stopped saving.
static GATE: LazyLock<Mutex<Gate>> = LazyLock::new(|| Mutex::new(Some(channel())));

fn gate() -> MutexGuard<'static, Gate> {
    GATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Lets a change to a log through; the token is held until it is written. Never returns once the
/// process has stopped saving: whoever is changing a log goes no further, as if killed there.
pub(super) fn enter() -> Sender<()> {
    loop {
        if let Some((token, _)) = &*gate() {
            return token.clone();
        }
        std::thread::park();
    }
}

/// Stops saving, for good, in the whole process, which must exit next: a thread that then commits
/// to any Session blocks for ever. What was committed before is still written, and this waits up
/// to `SAVE_GRACE` for it. Returns whether all of it was.
pub fn stop_saving() -> bool {
    let Some((token, written)) = gate().take() else {
        return true;
    };
    drop(token);
    written.recv_timeout(SAVE_GRACE) == Err(RecvTimeoutError::Disconnected)
}

#[cfg(test)]
#[path = "saving_tests.rs"]
mod tests;
