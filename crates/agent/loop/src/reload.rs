//! Inputs re-read from disk for a live root loop by `/reload`.

use miso_core::config::{ConfigState, ProviderId, ToolLimits};
use miso_core::mcp_permissions::McpRules;
use miso_core::project::ProjectContext;
use miso_core::prompt::PromptModeRegistry;
use miso_core::shell_permissions::ShellRules;
use miso_core::workspace_scope::ReadRoot;
use miso_tools::ShellSandbox;
use std::sync::Arc;

/// Everything a root loop swaps in for future turns and tool calls on `/reload`. The daemon
/// re-reads `miso.toml`, the project context and the sandbox before sending it; work already
/// running keeps the values it started with.
#[derive(Debug, Clone)]
pub struct RootReload {
    pub config: Arc<ConfigState>,
    pub prompt_modes: PromptModeRegistry,
    pub context: Arc<ProjectContext>,
    pub tool_limits: ToolLimits,
    pub shell_rules: ShellRules,
    /// `[permissions] mcp` as the process started with it: a change to it needs `/restart`.
    pub config_mcp_rules: McpRules,
    pub read_roots: Vec<ReadRoot>,
    pub sandbox: Arc<ShellSandbox>,
    pub max_children: usize,
    /// The providers whose definition changed, were added or were removed. A root on one of
    /// them rebuilds its provider when it can; a running turn keeps the one it started with.
    pub changed_providers: Vec<ProviderId>,
}
