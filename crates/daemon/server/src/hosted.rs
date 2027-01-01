//! The Server inside the calling process, for one Client and with no Daemon: `miso -p` when none
//! is running (ADR-0015). It takes no Instance Lock and opens no socket, so nothing else can
//! attach, and it owns its runtime, so the caller stays blocking.
//!
//! The Daemon's work outlives its Clients; this must leave nothing behind. `Hosted::stop` is that
//! way out, in an order that matters: roots stop and save while the runtime still runs, ending the
//! runtime drops, and so ends, any shell command or `claude` a root still held, and the sweep of
//! MCP servers and shell commands goes last, when no task is left that could start one. When the
//! wait for the roots runs out, the rest is `cut_off`, as in the Daemon.

use std::io;
use std::os::unix::net::UnixStream;
use std::time::Duration;

use tokio::runtime::Runtime;
use tokio::task::JoinHandle;

use super::process::{DaemonInputs, cut_off, end_runtime_within, registry, serve_one_connection};
use super::server::Server;
use super::sessions::{Serving, SessionRegistry};

/// How long a normal exit waits for the Session to close and save.
pub const SAVE_WAIT: Duration = Duration::from_secs(5);
/// How long a fast exit does.
pub const FAST_WAIT: Duration = Duration::from_millis(250);
/// How long the ended runtime gets to drop its tasks, which kills the processes they hold. Only a
/// stuck blocking task uses all of it.
const DROP_GRACE: Duration = Duration::from_secs(1);

/// The Session's last changes are not on the disk: the wait ran out before
/// it closed, or a root's final save failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("Miso stopped before the Session's last changes were saved, so they may be lost")]
pub struct NotSaved;

/// A Server for one Client in this process. End it with `stop`.
#[must_use = "`stop` saves the Session and ends the processes it started"]
pub struct Hosted {
    runtime: Runtime,
    registry: SessionRegistry,
    connection: JoinHandle<()>,
}

impl Hosted {
    /// Starts serving, and hands back the Client's end of the stream. Call it, and `stop`, outside
    /// any tokio runtime.
    pub fn start(inputs: DaemonInputs) -> io::Result<(UnixStream, Self)> {
        let (client, stream) = UnixStream::pair()?;
        stream.set_nonblocking(true)?;
        let (models, version) = (inputs.models.clone(), inputs.version.clone());
        let registry = registry(inputs, Serving::OneRun)?;
        let server = Server::new(registry.clone(), version);
        let runtime = Runtime::new()?;
        let connection = runtime.block_on(async {
            miso_core::model_catalog::fetch::spawn_refresh(models);
            let stream = tokio::net::UnixStream::from_std(stream)?;
            io::Result::Ok(tokio::spawn(serve_one_connection(server, stream)))
        })?;
        let hosted = Self {
            runtime,
            registry,
            connection,
        };
        Ok((client, hosted))
    }

    /// Disconnects the Client, stops all work and ends the processes it started. It waits up to
    /// `wait` (`SAVE_WAIT` or `FAST_WAIT`) for the Session to close and save, and reports
    /// `NotSaved` when its last changes are not on the disk: the wait ran out, or a root's save
    /// failed.
    pub fn stop(self, wait: Duration) -> Result<(), NotSaved> {
        let Self {
            runtime,
            registry,
            connection,
        } = self;
        let closed = runtime.block_on(async {
            connection.abort();
            let _ = connection.await;
            tokio::time::timeout(wait, registry.stop_roots()).await
        });
        let Ok(saved) = closed else {
            // Roots still run, so the rest is a crash.
            cut_off();
            runtime.shutdown_background();
            return Err(NotSaved);
        };
        end_runtime_within(runtime, DROP_GRACE);
        miso_tools::stop_all_process_groups();
        if saved { Ok(()) } else { Err(NotSaved) }
    }
}

#[cfg(test)]
mod tests;
