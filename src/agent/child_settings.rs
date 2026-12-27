//! What a Subagent is launched with: a definition's settings over the parent's. It builds the
//! child's Tool Registry, so it stays above the definitions.

use crate::agent::definitions::AgentDefinition;
use crate::agent::types::CallSettings;
use crate::config::{ModelId, ModelSetting};
use crate::instructions::InstructionSet;
use crate::prompt::PromptMode;
use crate::tool::ToolRegistry;

/// Owned launch snapshot. Conversation history is deliberately not part of resolution.
pub struct ChildSettings {
    pub call_settings: CallSettings,
    pub mode: PromptMode,
    pub instructions: InstructionSet,
    pub tools: ToolRegistry,
}

pub trait ResolveDefinition {
    /// Resolve inheritance without IO, preserving the parent's execution ceiling.
    fn resolve(
        &self,
        settings: &CallSettings,
        mode: &PromptMode,
        instructions: &InstructionSet,
        tools: &ToolRegistry,
    ) -> ChildSettings;
}

impl ResolveDefinition for AgentDefinition {
    /// Resolve inheritance without IO, preserving the parent's execution ceiling.
    fn resolve(
        &self,
        settings: &CallSettings,
        mode: &PromptMode,
        instructions: &InstructionSet,
        tools: &ToolRegistry,
    ) -> ChildSettings {
        let model = match &self.model {
            Some(ModelSetting::Pinned(id)) => id.clone(),
            Some(ModelSetting::Bare(model)) => {
                ModelId::from_legacy(settings.model.provider(), model)
            }
            None => settings.model.clone(),
        };
        ChildSettings {
            call_settings: CallSettings {
                model,
                reasoning_effort: self.reasoning_effort.or(settings.reasoning_effort),
            },
            mode: mode.for_child(self.prompt.as_deref()),
            instructions: instructions.clone(),
            tools: tools.for_child(mode.id(), self.tools.as_deref()),
        }
    }
}

#[cfg(test)]
mod tests;
