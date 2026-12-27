//! Tool definitions for request tests: the shapes are stand-ins, the names the built-ins'.

use miso_core::tool::{ToolDefinition, ToolEligibility, ToolScope};

pub(crate) fn test_tools() -> Vec<ToolDefinition> {
    ["read", "write", "edit", "shell", "todo"]
        .map(|name| ToolDefinition {
            name: name.into(),
            description: format!("The {name} tool"),
            parameters: serde_json::json!({"type":"object","properties":{"path":{"type":"string"}}}),
            eligibility: ToolEligibility::AllModes,
            scope: ToolScope::AllSessions,
        })
        .into()
}
