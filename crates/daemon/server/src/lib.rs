//! The Agent daemon: the Host, the Session Registry, the server and the providers they use.
//! Among Miso crates it depends on `miso-core`, `miso-session`, `miso-tools`, `miso-agent`,
//! `miso-client` and the two provider crates.

// A root's types nest deeper than the default limit when a connection's `Send` bound is checked.
#![recursion_limit = "256"]

#[cfg(test)]
mod claude_history_tests;
mod factory;
mod host;
mod hosted;
mod log_tag;
mod login_env;
mod process;
mod server;
mod sessions;
#[cfg(test)]
mod test_support;
mod update;
#[cfg(test)]
mod wire_tests;

use process::LOCK_FILE;

pub use hosted::{FAST_WAIT, Hosted, NotSaved, SAVE_WAIT};
pub use log_tag::Tagged;
pub use process::{
    DaemonInputs, InstanceLock, Stop, acquire_lock, cut_off, end_runtime, exec_daemon,
    run_foreground,
};
pub use update::{RELEASES, ReleaseError, Releases};

/// Shuts down the running Daemon, if any, so the next Client starts one that resolves the
/// credentials afresh. True when one was running. Never starts a Daemon.
pub fn shutdown_if_running(version: semver::Version) -> std::io::Result<bool> {
    if !is_running()? {
        return Ok(false);
    }
    miso_client::shutdown_daemon(version).map_err(std::io::Error::other)?;
    Ok(true)
}

/// Whether a Daemon holds the Instance Lock of the Runtime Directory. It never connects, so it is
/// not a Client, and it never starts a Daemon. The lock is taken only to test it and let go at
/// once.
pub fn is_running() -> std::io::Result<bool> {
    use std::io::ErrorKind;
    let lock = miso_core::fs_private::runtime_dir().join(LOCK_FILE);
    match std::fs::File::open(lock) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
        // Dropping the file frees the lock again.
        Ok(file) => match miso_core::fs_private::flock_exclusive(&file) {
            Ok(()) => Ok(false),
            Err(error) if error.kind() == ErrorKind::WouldBlock => Ok(true),
            Err(error) => Err(error),
        },
    }
}
