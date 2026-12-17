//! `miso acp`: Miso as an ACP agent. SDK types stay inside this module.

use std::sync::Arc;

use crate::client::DetachedDaemon;
use crate::client::hello::Target;
use threads::Threads;

mod agent;
mod error;
mod prompt;
mod replicas;
mod requests;

mod convert;
mod sent;
#[cfg(test)]
mod tests;
mod thread;
mod threads;

/// Runs the ACP agent on stdin and stdout. Returns when stdin closes.
pub async fn run_stdio() -> std::io::Result<()> {
    let target = Target::current(Arc::new(DetachedDaemon));
    agent::serve(agent_client_protocol::Stdio::new(), Threads::new(target))
        .await
        .map_err(std::io::Error::other)
}
