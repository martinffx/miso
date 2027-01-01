//! What a Subagent is launched with: a definition's settings over the parent's. It builds the
//! child's Tool Registry, so it stays above the definitions.

use miso_core::config::{ModelId, ModelSetting};
use miso_core::definitions::AgentDefinition;
use miso_core::instructions::InstructionSet;
use miso_core::prompt::PromptMode;
use miso_core::types::CallSettings;
use miso_tools::ToolRegistry;

/// Owned launch snapshot. Conversation history is deliberately not part of resolution.
pub(crate) struct ChildSettings {
    pub call_settings: CallSettings,
    pub mode: PromptMode,
    pub instructions: InstructionSet,
    pub tools: ToolRegistry,
}

impl ChildSettings {
    /// External agents keep their own instructions and execute their own tools.
    pub(crate) fn external_prompt(
        &self,
        definition: &AgentDefinition,
        assignment: &str,
    ) -> Result<String, miso_core::protocol::AgentError> {
        if definition.tools.is_some() || self.mode.id() != miso_core::prompt::CODE_MODE_ID {
            return Err(miso_core::protocol::AgentError::Config(
                "An ACP Subagent cannot enforce Miso's tool list or Mode restrictions".into(),
            ));
        }
        Ok(match &definition.prompt {
            Some(instructions) => format!("{instructions}\n\nAssignment:\n{assignment}"),
            None => assignment.to_owned(),
        })
    }
}

/// Resolve inheritance without IO, preserving the parent's execution ceiling.
pub(crate) fn resolve_definition(
    definition: &AgentDefinition,
    settings: &CallSettings,
    mode: &PromptMode,
    instructions: &InstructionSet,
    tools: &ToolRegistry,
) -> ChildSettings {
    let model = match &definition.model {
        Some(ModelSetting::Pinned(id)) => id.clone(),
        Some(ModelSetting::Bare(model)) => ModelId::from_legacy(settings.model.provider(), model),
        None => settings.model.clone(),
    };
    ChildSettings {
        call_settings: CallSettings {
            model,
            reasoning_effort: definition.reasoning_effort.or(settings.reasoning_effort),
        },
        mode: mode.for_child(definition.prompt.as_deref()),
        instructions: instructions.clone(),
        tools: tools.for_child(mode.id(), definition.tools.as_deref()),
    }
}

#[cfg(test)]
mod tests;
