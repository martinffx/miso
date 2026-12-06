#[cfg(not(unix))]
compile_error!("miso supports Unix targets only");

pub mod agent;
pub mod app;
pub mod auth;
pub mod cli;
#[cfg(feature = "daemon")]
pub(crate) mod client;
pub(crate) mod command;
pub mod config;
pub mod daemon;
pub(crate) mod fs_private;
pub mod identity;
pub(crate) mod input_limits;
pub mod instructions;
pub mod project;
pub mod prompt;
#[cfg(feature = "daemon")]
#[expect(
    dead_code,
    reason = "the daemon server and Client consume it, not yet wired"
)]
// The Client's tests now import every re-export, so only the non-test build leaves some unused.
#[cfg_attr(
    not(test),
    expect(
        unused_imports,
        reason = "the Client does not import every re-export yet"
    )
)]
pub(crate) mod protocol;
pub mod provider;
pub mod session_store;
pub mod skills;
pub mod startup;
pub mod tool;
pub mod ui;
