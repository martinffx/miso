use crate::agent::protocol::Command as AgentCommand;
use ratatui::text::Line;

/// Commands dispatched by the UI update function.
#[derive(Debug, Clone, PartialEq)]
pub enum Cmd {
    /// Insert lines into terminal scrollback.
    InsertHistory(Vec<Line<'static>>),
    /// Send a command to the agent task.
    SendAgentCommand(AgentCommand),
    /// Quit the application.
    Quit,
}
