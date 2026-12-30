//! What core code and the tools share: the `Tool` trait, its results, the execution gate and the
//! `read` arguments. Tool implementations and the registry stay in `tool`.

pub mod context;
mod file_diff;
pub mod protocol;
mod text_edit;

use crate::config::ToolLimits;
use serde::{Deserialize, Serialize};

pub use context::{
    ApprovalRequest, ApprovalSubject, GateRequest, McpApproval, ShellApproval, ToolContext,
};
pub use file_diff::FileDiff;
pub use protocol::{
    Tool, ToolDefinition, ToolEligibility, ToolError, ToolOutput, ToolResult, ToolScope, ToolStatus,
};
pub use text_edit::{TextEdit, TextEditError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolFailure {
    InvalidArguments,
    OutsideWorkspace,
    NotFound,
    NotAFile,
    InvalidUtf8,
    TooLarge,
    NoMatch,
    AmbiguousMatch,
    StaleFile,
    Io,
    Cancelled,
}

impl ToolFailure {
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::InvalidArguments => "invalid_arguments",
            Self::OutsideWorkspace => "outside_workspace",
            Self::NotFound => "not_found",
            Self::NotAFile => "not_a_file",
            Self::InvalidUtf8 => "invalid_utf8",
            Self::TooLarge => "too_large",
            Self::NoMatch => "no_match",
            Self::AmbiguousMatch => "ambiguous_match",
            Self::StaleFile => "stale_file",
            Self::Io => "io",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ReadArguments {
    pub path: String,
    #[serde(default = "default_offset")]
    pub offset: u64,
    #[serde(default = "default_limit")]
    pub limit: u64,
}

impl ReadArguments {
    pub fn new(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            offset: default_offset(),
            limit: default_limit(),
        }
    }
}

fn default_offset() -> u64 {
    1
}

fn default_limit() -> u64 {
    ToolLimits::default().read_lines.get() as u64
}
