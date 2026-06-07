use crate::agent::protocol::AgentEvent;
use ratatui::crossterm::event::KeyEvent;

/// Messages received by the UI's update function.
#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    // Input
    Submit,
    ComposerNewline,
    ComposerKey(KeyEvent),
    Paste(String),
    Interrupt,
    Resize(u16, u16),

    // Agent events
    AgentEvent(AgentEvent),

    // Lifecycle
    Tick,
    Quit,
}
