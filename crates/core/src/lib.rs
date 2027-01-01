//! The vocabulary every Miso crate shares: Session types and rules, permission rules, Prompt
//! Projection, config and project discovery. It depends on no other Miso crate.

pub mod command;
pub mod config;
pub mod credentials;
pub mod definitions;
pub mod file_path;
pub mod file_search;
pub mod find;
pub mod frecency;
pub mod fs_private;
pub mod git_command;
pub mod git_snapshot;
pub mod hash;
pub mod identity;
pub mod input_limits;
pub mod instructions;
pub mod keymap;
pub mod mcp_permissions;
pub mod model_catalog;
pub mod project;
pub mod projection;
pub mod prompt;
pub mod protected_paths;
pub mod protocol;
pub mod provider;
pub mod providers;
pub mod question;
pub mod recent_models;
pub mod replica;
pub mod session_cache;
pub mod session_log;
pub mod shell;
pub mod shell_permissions;
pub mod shell_segments;
pub mod skills;
pub mod spawn_lock;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod text;
pub mod todo;
pub mod tool;
pub mod turn;
pub mod types;
pub mod view_state;
pub mod workspace;
pub mod workspace_scope;
