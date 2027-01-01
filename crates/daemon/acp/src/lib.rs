//! `miso acp`: Miso as an ACP agent. SDK types stay inside this crate. Among Miso crates it depends
//! only on `miso-core` and `miso-client`.

// The SDK's handler chain nests deeper than the default limit when its `Send` bound is checked.
#![recursion_limit = "256"]

use std::path::PathBuf;
use std::sync::Arc;

use convert::Models;
use miso_client::DetachedDaemon;
use miso_client::Target;
use threads::Threads;

mod agent;
mod error;
mod requests;

mod convert;
mod sent;
#[cfg(test)]
mod tests;
mod thread;
mod threads;

/// Runs the ACP agent on stdin and stdout. Returns when stdin closes. `exe` is the `miso` a
/// Daemon is started from.
pub async fn run_stdio(
    providers: miso_core::config::ProviderTable,
    model_names: miso_core::config::ModelNames,
    version: semver::Version,
    exe: PathBuf,
) -> std::io::Result<()> {
    let target = Target::current(version, Arc::new(DetachedDaemon(exe)));
    agent::serve(
        agent_client_protocol::Stdio::new(),
        Threads::new(target).with_models(Models {
            table: Arc::new(providers),
            names: Arc::new(model_names),
        }),
    )
    .await
    .map_err(std::io::Error::other)
}
