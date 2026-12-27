//! The Agent daemon's process-wide side: the Host, the Session Registry and the server.

pub(crate) mod host;
pub mod log_tag;
mod process;
pub(crate) mod server;
pub(crate) mod sessions;
pub use process::{DaemonInputs, InstanceLock, Stop, acquire_lock, end_runtime, run_foreground};
pub(crate) use process::{LOCK_FILE, SOCKET_FILE};
#[cfg(test)]
mod test_support;

/// Shuts down the running Daemon, if any, so the next Client starts one that resolves the
/// credentials afresh. True when one was running. Never starts a Daemon.
pub fn shutdown_if_running(version: semver::Version) -> std::io::Result<bool> {
    if !is_running()? {
        return Ok(false);
    }
    crate::client::shutdown_daemon(version).map_err(std::io::Error::other)?;
    Ok(true)
}

/// Whether a Daemon holds the Instance Lock of the Runtime Directory. It never connects, so it is
/// not a Client and does not restart the Idle Grace, and it never starts a Daemon. The lock is
/// taken only to test it and let go at once.
pub fn is_running() -> std::io::Result<bool> {
    use std::io::ErrorKind;
    let lock = crate::fs_private::runtime_dir().join(LOCK_FILE);
    match std::fs::File::open(lock) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
        // Dropping the file frees the lock again.
        Ok(file) => match crate::fs_private::flock_exclusive(&file) {
            Ok(()) => Ok(false),
            Err(error) if error.kind() == ErrorKind::WouldBlock => Ok(true),
            Err(error) => Err(error),
        },
    }
}
