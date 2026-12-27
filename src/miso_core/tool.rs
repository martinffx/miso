//! What core code and the tools share: the `Tool` trait, its results, the execution gate and the
//! `read` arguments. Tool implementations and the registry stay in `tool`.

pub mod context;
pub mod protocol;

use crate::config::ToolLimits;
use serde::{Deserialize, Serialize};

pub use context::{
    ApprovalRequest, ApprovalSubject, GateRequest, McpApproval, ShellApproval, ToolContext,
};
pub use protocol::{
    Tool, ToolDefinition, ToolEligibility, ToolError, ToolOutput, ToolResult, ToolScope, ToolStatus,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolFailure {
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
pub(crate) struct ReadArguments {
    pub(crate) path: String,
    #[serde(default = "default_offset")]
    pub(crate) offset: u64,
    #[serde(default = "default_limit")]
    pub(crate) limit: u64,
}

impl ReadArguments {
    pub(crate) fn new(path: impl Into<String>) -> Self {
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
