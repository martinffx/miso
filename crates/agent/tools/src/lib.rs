//! What the Agent runs for a model: the Tool Registry and Scheduler, the file and Shell tools and
//! their OS sandbox, MCP servers and Auto Approval reviews. Among Miso crates it depends only on
//! `miso-core`.

mod auto_approval;
mod mcp;
mod plan;
pub use plan::PlanAction;
mod tool;
mod tools;

pub use auto_approval::{
    DENIED_BY_USER, MAX_TEXT_CHARS, ResolveProviderFuture, ReviewResolver, ReviewTicket, Reviews,
    Ruling,
};
pub use mcp::delegation::{listen as listen_for_delegation, relay as relay_delegation};
pub use mcp::{
    BinaryKind, CallFailure, CallResult, GroupGuard, ListedTool, McpConnection, McpContent,
    McpFailure, ProcessSlot, stop_all_process_groups, without_library_logs,
};
pub use tool::{
    Scheduler, SchedulerEvent, SharedAdmission, SkillTool, ToolInvocation, ToolRegistry,
    ToolRegistryError,
};
pub use tools::mcp::{AdaptedTools, McpCaller, McpTool, ServerTools, adapt_tools};
pub use tools::question::QuestionTool;
pub use tools::sandbox::launch::ShellSandbox;
pub use tools::sandbox::plan::{Availability, Backend};
pub use tools::sandbox::policy::{SandboxPolicy, SecretKind};
pub use tools::sandbox::probe::{availability, shell_sandbox};
pub use tools::shell::ShellTool;
pub use tools::todo::TodoTool;
pub use tools::{ShellGate, runtime_tools};

#[cfg(any(test, feature = "test-support"))]
pub use tool::{SchedulerWork, file_tools};
#[cfg(any(test, feature = "test-support"))]
pub use tools::shell_input::shell_tool_definition;
#[cfg(any(test, feature = "test-support"))]
pub use tools::{shell_tools, test_registry, test_registry_at, workspace_tools};
