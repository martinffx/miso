//! One lock for the child processes that can outlive a moment: Shell Calls, MCP servers, Claude
//! and the login shell. Short commands, such as git, do not take it.

use std::sync::{Mutex, MutexGuard, PoisonError};

/// Held while a child that may outlive a moment is spawned. macOS has no `pipe2`, so std marks a
/// new child's pipes close-on-exec only after making them. A child forked in between keeps them
/// open for as long as it lives, and the Shell Call they belong to never sees its output end.
/// Pass this to a crate that cannot depend on this one; otherwise call [`spawn_lock`].
pub static SPAWN_LOCK: Mutex<()> = Mutex::new(());

/// Takes [`SPAWN_LOCK`]. It guards no data, so poison is ignored.
pub fn spawn_lock() -> MutexGuard<'static, ()> {
    SPAWN_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}
