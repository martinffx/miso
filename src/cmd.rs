use crate::ui::state::{CallId, ToolCall};
use ratatui::text::Line;

#[derive(Debug, Clone, PartialEq)]
pub enum Cmd {
    CallLlm { user_text: String },
    RunTool(ToolCall, CallId),
    KillTool(CallId),
    KillLlm,
    InsertHistory(Vec<Line<'static>>),
    Quit,
}
