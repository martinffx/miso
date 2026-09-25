mod catalog;
pub mod context;
mod edit;
pub mod protocol;
mod read;
mod scheduler;
mod workspace;
mod write;

pub(crate) use catalog::{
    EditArguments, ToolArguments, ToolCatalog, ToolEffect, ToolFailure, WriteArguments,
};
pub use catalog::{ToolRegistry, ToolRegistryError};
pub use context::{GateRequest, ToolApproval, ToolContext};
pub(crate) use edit::edit_file_with_cancellation;
pub use protocol::{
    Tool, ToolDefinition, ToolEligibility, ToolError, ToolOutput, ToolResult, ToolStatus,
};
pub use read::ReadTool;
pub(crate) use read::{ReadArguments, read_file_with_metadata};
pub(crate) use scheduler::{
    CompletionOutcome, Scheduler, SchedulerEvent, ToolCancellation, ToolInvocation,
};
pub(crate) use workspace::{ResolvedPath, WorkspaceResolver};
pub(crate) use write::write_file_with_cancellation;

#[cfg(test)]
pub(crate) use scheduler::SchedulerWork;
