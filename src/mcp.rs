//! Aliases for MCP while its users wait in `src/`.

pub(crate) use miso_tools::{CallFailure, CallResult, McpConnection, McpFailure, ProcessSlot};
#[cfg(test)]
pub(crate) use miso_tools::{ListedTool, McpContent};
pub use miso_tools::{stop_all_servers, without_library_logs};
