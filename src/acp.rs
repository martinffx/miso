//! `miso acp`: Miso as an ACP agent. SDK types stay inside this module.

use std::sync::Arc;

use crate::client::DetachedDaemon;
use crate::client::hello::Target;
use convert::Models;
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
pub async fn run_stdio(
    providers: crate::config::ProviderTable,
    model_names: crate::config::ModelNames,
    version: semver::Version,
) -> std::io::Result<()> {
    let target = Target::current(version, Arc::new(DetachedDaemon));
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
