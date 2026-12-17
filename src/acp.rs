//! `miso acp`: Miso as an ACP agent. SDK types stay inside this module.

use std::sync::Arc;

use crate::client::DetachedDaemon;
use crate::client::hello::Target;
use thread::Threads;

mod agent;
mod prompt;
mod replicas;

// Consumed by `sent`; the approval, question and option conversions land with their tasks.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "used by acp::sent and acp::thread in later tasks")
)]
mod convert;

// `Sent::primed` is for `session/resume`, which lands later.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "used by session/resume in a later task")
)]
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
