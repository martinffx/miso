use crate::config::ModelId;
use crate::skills::SkillSource;
use crate::types::ContextFill;
use serde::{Deserialize, Serialize};

/// One reported Context Fill, with its estimates in projection order. Each item
/// belongs to one category, so summing the leaves gives the reported use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextBreakdown {
    pub model: ModelId,
    pub fill: ContextFill,
    pub items: Vec<ContextItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextItem {
    pub kind: ContextKind,
    pub tokens: u64,
}

/// Only display labels travel with the estimate. A message carries its role alone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ContextKind {
    SystemPrompt,
    Builtin(String),
    Mcp { server: String, tool: String },
    Agent(String),
    Instruction(String),
    Skill { name: String, source: SkillSource },
    Message(MessageKind),
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MessageKind {
    User,
    Assistant,
    Reasoning,
    ToolCall,
    ToolOutput,
    Stopped,
    Checklist,
    Output,
}
