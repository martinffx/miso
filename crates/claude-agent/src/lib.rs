//! Speaks Claude Code's stream-json protocol. Knows nothing about Miso.

mod process;
mod tools;
mod wire;

pub use process::{ClaudeProcess, Error, StartOptions, SystemPrompt, find_executable};
pub use tools::ToolDef;
pub use wire::{
    BlockStart, ControlBody, ControlRequest, ControlResponse, Delta, Initialized, Login, Message,
    ParseError, StreamEvent, TurnResult, Unknown, Usage,
};
