//! Speaks Claude Code's stream-json protocol. Knows nothing about Miso.

mod wire;

pub use wire::{
    BlockStart, ControlBody, ControlRequest, ControlResponse, Delta, Initialized, Login, Message,
    ParseError, StreamEvent, TurnResult, Unknown, Usage,
};
