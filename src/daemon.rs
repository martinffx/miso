//! The Agent daemon's process-wide side. The Host lives here for both builds; the in-process
//! build uses it too. The Session Registry is the daemon's alone, so it is behind the `daemon`
//! feature.

pub(crate) mod host;
#[cfg(feature = "daemon")]
pub mod log_tag;
#[cfg(feature = "daemon")]
mod process;
#[cfg(feature = "daemon")]
pub(crate) mod server;
#[cfg(feature = "daemon")]
pub(crate) mod sessions;
#[cfg(feature = "daemon")]
pub use process::{DaemonInputs, IDLE_GRACE, InstanceLock, Stop, acquire_lock, run_foreground};
#[cfg(feature = "daemon")]
pub(crate) use process::{LOCK_FILE, SOCKET_FILE};
#[cfg(all(test, feature = "daemon"))]
mod test_support;

/// Whether a Daemon is listening on the Runtime Directory's socket. It only connects: no lock is
/// taken and nothing is started, so it is safe to ask from any command.
#[cfg(feature = "daemon")]
pub fn is_running() -> bool {
    listening(&crate::client::socket_path())
}

#[cfg(feature = "daemon")]
fn listening(socket: &std::path::Path) -> bool {
    std::os::unix::net::UnixStream::connect(socket).is_ok()
}

#[cfg(all(test, feature = "daemon"))]
mod running_tests {
    use super::listening;
    use std::os::unix::net::UnixListener;
    use std::time::{Duration, Instant};

    #[test]
    fn a_bound_socket_counts_as_a_running_daemon() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("daemon.sock");
        let _listener = UnixListener::bind(&socket).unwrap();

        assert!(listening(&socket));
    }

    #[test]
    fn no_socket_counts_as_no_daemon() {
        let dir = tempfile::tempdir().unwrap();

        assert!(!listening(&dir.path().join("daemon.sock")));
    }

    #[test]
    fn a_socket_left_by_a_dead_daemon_counts_as_no_daemon() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("daemon.sock");
        drop(UnixListener::bind(&socket).unwrap());
        // The kernel can still accept for a moment after the listener closes; wait it out.
        let deadline = Instant::now() + Duration::from_secs(2);
        while listening(&socket) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }

        assert!(!listening(&socket));
    }
}
