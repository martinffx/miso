use crate::ui::state::{CallId, Decision, ToolCall, ToolOutput};
use ratatui::crossterm::event::KeyEvent;

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    // Input
    Submit,
    ComposerNewline,
    ComposerKey(KeyEvent),
    Paste(String),
    Interrupt,
    Resize(u16, u16),

    // Agent
    TokenDelta(String),
    ToolCallProposed(ToolCall, CallId),
    ToolResult(CallId, ToolOutput),
    TurnComplete,
    LlmError(String),

    // Approval
    ApprovalAnswered(CallId, Decision),

    // Lifecycle
    Tick,
    Quit,
}
