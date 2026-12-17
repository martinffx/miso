//! `miso acp`: Miso as an ACP agent. SDK types stay inside this module.

mod agent;

// Consumed by `sent` and `thread`, which land next.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "used by acp::sent and acp::thread in later tasks")
)]
mod convert;

// Consumed by `thread`, which lands next.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "used by acp::thread in a later task")
)]
mod sent;

/// Runs the ACP agent on stdin and stdout. Returns when stdin closes.
pub async fn run_stdio() -> std::io::Result<()> {
    agent::serve(agent_client_protocol::Stdio::new())
        .await
        .map_err(std::io::Error::other)
}
