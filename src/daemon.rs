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
