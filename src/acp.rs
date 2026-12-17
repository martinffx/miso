//! `miso acp`: Miso as an ACP agent. SDK types stay inside this module.

use std::sync::Arc;

use crate::client::DetachedDaemon;
use crate::client::hello::Target;
use thread::Threads;

mod agent;
mod prompt;
mod replicas;

mod convert;
mod sent;
#[cfg(test)]
mod tests;
mod thread;

/// Runs the ACP agent on stdin and stdout. Returns when stdin closes.
pub async fn run_stdio() -> std::io::Result<()> {
    let target = Target::current(Arc::new(DetachedDaemon));
    agent::serve(agent_client_protocol::Stdio::new(), Threads::new(target))
        .await
        .map_err(std::io::Error::other)
}
