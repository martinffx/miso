//! The Agent: the loop that drives a Session, its Subagents, and the one way to start a root.
//! Among Miso crates it depends only on `miso-core`, `miso-session` and `miso-tools`.

// Without `test-support` the items it exports are public but unreachable; the lint still runs on
// the `test-support` build.
#![cfg_attr(not(feature = "test-support"), allow(unreachable_pub))]

mod agent_loop;
mod child_settings;
mod command;
mod config_owner;
#[cfg(any(test, feature = "test-support"))]
mod fake_providers;
mod file_reference;
mod materialization;
mod reload;
mod root;
mod subagents;
mod tools;

#[cfg(any(test, feature = "test-support"))]
pub use agent_loop::{
    Follower, HoldTool, LoopConfig, LoopFeed, LoopHarness, LoopWiring, McpServers, Scenario,
    agent_task_with_subagents, inert_child, model, run_agent_loop, run_turn, switch_to,
};
#[cfg(any(test, feature = "test-support"))]
pub use fake_providers::FakeProviders;
#[cfg(any(test, feature = "test-support"))]
pub use file_reference::{
    FileReference, FileReferenceFailure, FileReferenceFailureKind, ParsedFileReference,
    parse_file_references, parse_file_references_with_catalog,
};

pub use agent_loop::RootClose;
pub use command::submission::{ResolvedSubmission, resolve_submission};
pub use command::{Command, Followed, LinesReply, Read, ReadError, ReadReply};
pub use config_owner::ConfigOwner;
pub use reload::RootReload;
pub use root::{Root, RootSpec, start_root};
pub use tools::subagent::delegation_definition;
