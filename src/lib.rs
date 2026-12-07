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
pub(crate) mod file_search;
pub(crate) mod fs_private;
pub(crate) mod git_command;
pub(crate) mod git_snapshot;
pub mod identity;
pub(crate) mod input_limits;
pub mod instructions;
pub mod project;
pub mod prompt;
#[cfg(feature = "daemon")]
pub(crate) mod protocol;
pub mod provider;
pub mod session_store;
pub mod skills;
pub mod startup;
pub mod tool;
pub mod ui;
