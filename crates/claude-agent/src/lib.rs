//! Speaks Claude Code's stream-json protocol. Knows nothing about Miso.

mod process;
mod running;
mod tools;
mod wire;

pub use process::{ClaudeProcess, Error, StartOptions, SystemPrompt, find_claude};
pub use running::stop_all_claude_processes;
pub use tools::{ToolDef, tool_prefix};
pub use wire::{BlockStart, Delta, Message, ParseError, StreamEvent, TurnResult, Usage};
