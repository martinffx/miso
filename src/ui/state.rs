use crate::agent::types::Session;
use crate::ui::composer::Composer;
use std::time::Instant;

/// The UI's mutable state.
///
/// The agent owns the canonical session. The UI holds `session`
/// as a render projection, updated on every `AgentEvent::SessionSnapshot`.
#[derive(Debug, Default)]
pub struct State {
    pub composer: Composer,
    pub status: StatusLine,
    /// The latest session snapshot from the agent.
    pub session: Option<Session>,
    /// How many entries have been committed to scrollback.
    pub committed_count: usize,
    /// Timestamp of the last interrupt for double-press quit detection.
    pub last_interrupt: Option<Instant>,
    /// Tick counter for animation/heartbeat.
    pub tick_count: usize,
    /// Whether keyboard enhancement flags are active.
    pub kbd_enhanced: bool,
}

#[derive(Debug, Default)]
pub struct StatusLine {
    pub mode: StatusMode,
    pub message: Option<String>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum StatusMode {
    #[default]
    Idle,
    InFlight,
    Error,
}

/// A tool call proposal awaiting approval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCall {
    pub name: String,
    pub arguments: String,
}

/// The output of a tool execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutput {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
}

/// Unique identifier for a tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct CallId(pub u64);

/// User decision on a proposed tool call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Deny,
}

impl State {
    pub fn is_in_flight(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(crate::agent::types::Session::is_in_flight)
            || self.status.mode == StatusMode::InFlight
    }
}
