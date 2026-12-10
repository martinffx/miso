use crate::instructions::InstructionSet;
use std::collections::BTreeMap;

use thiserror::Error;

pub const CODE_MODE_ID: &str = "code";
pub const PLAN_MODE_ID: &str = "plan";

/// A Mode as the UI lists it: its id and label, without its Mode Prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "daemon", derive(serde::Serialize, serde::Deserialize))]
pub struct ModeCatalogEntry {
    pub id: String,
    pub label: String,
}

impl ModeCatalogEntry {
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptMode {
    id: String,
    label: String,
    prompt: String,
}

impl PromptMode {
    pub fn new(
        id: impl Into<String>,
        label: impl Into<String>,
        prompt: impl Into<String>,
    ) -> Result<Self, PromptModeError> {
        let id = id.into();
        if id.trim().is_empty() {
            return Err(PromptModeError::EmptyId);
        }

        Ok(Self {
            id,
            label: label.into(),
            prompt: canonicalize_prompt_body(&prompt.into()),
        })
    }

    /// Replace the role prompt without changing the inherited execution mode.
    pub fn for_child(&self, custom_prompt: Option<&str>) -> Self {
        let mut mode = self.clone();
        if let Some(prompt) = custom_prompt {
            mode.prompt = canonicalize_prompt_body(prompt);
            if self.id == PLAN_MODE_ID {
                // A custom role must not erase the built-in planning restriction.
                mode.prompt.push_str("\n## Inherited Planning-Only Mode\n\nYou are in **planning-only mode**. Do NOT write code, tests, or implementation. Produce a written plan and present it for approval.\n");
            }
        }
        mode
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    pub fn prompt(&self) -> &str {
        &self.prompt
    }
}

/// A prompt file that was skipped, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "daemon", derive(serde::Serialize, serde::Deserialize))]
pub struct PromptDiagnostic {
    pub path: std::path::PathBuf,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptModeRegistry {
    modes: Vec<PromptMode>,
    diagnostics: Vec<PromptDiagnostic>,
}

impl PromptModeRegistry {
    pub fn built_in() -> Self {
        Self {
            modes: built_in_modes(),
            diagnostics: Vec::new(),
        }
    }

    pub fn with_configured(configured: Vec<PromptMode>) -> Self {
        let mut code = built_in_code_mode();
        let mut plan = built_in_plan_mode();
        let mut configured_modes = BTreeMap::new();

        for mode in configured {
            match mode.id() {
                CODE_MODE_ID => code = mode,
                PLAN_MODE_ID => plan = mode,
                _ => {
                    configured_modes.insert(mode.id().to_string(), mode);
                }
            }
        }

        let mut modes = vec![code, plan];
        modes.extend(configured_modes.into_values());
        Self {
            modes,
            diagnostics: Vec::new(),
        }
    }

    /// The prompt files skipped while loading this registry.
    pub fn with_diagnostics(mut self, diagnostics: Vec<PromptDiagnostic>) -> Self {
        self.diagnostics = diagnostics;
        self
    }

    pub fn diagnostics(&self) -> &[PromptDiagnostic] {
        &self.diagnostics
    }

    pub fn modes(&self) -> &[PromptMode] {
        &self.modes
    }

    /// The Modes by id and label, as the UI lists them.
    pub fn entries(&self) -> Vec<ModeCatalogEntry> {
        self.modes
            .iter()
            .map(|mode| ModeCatalogEntry::new(mode.id(), mode.label()))
            .collect()
    }

    pub fn get(&self, id: &str) -> Option<&PromptMode> {
        self.modes.iter().find(|mode| mode.id() == id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemContext {
    rendered: String,
}

impl SystemContext {
    #[cfg(test)]
    pub fn from_prompt_body(prompt_body: &str) -> Self {
        Self {
            rendered: canonicalize_prompt_body(prompt_body),
        }
    }

    pub fn from_prompt_body_and_instructions(
        prompt_body: &str,
        instructions: &InstructionSet,
    ) -> Self {
        let prompt_body = canonicalize_prompt_body(prompt_body);
        let rendered_instructions = instructions.rendered();
        if rendered_instructions.is_empty() {
            return Self {
                rendered: prompt_body,
            };
        }

        Self {
            rendered: format!("{prompt_body}\n{rendered_instructions}"),
        }
    }

    pub fn rendered(&self) -> &str {
        &self.rendered
    }
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum PromptModeError {
    #[error("mode id cannot be empty")]
    EmptyId,
}

pub fn canonicalize_prompt_body(body: &str) -> String {
    let normalized = body.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines: Vec<&str> = normalized.split('\n').collect();
    while lines.last().is_some_and(|line| line.trim().is_empty()) {
        lines.pop();
    }

    let mut rendered = lines.join("\n");
    rendered.push('\n');
    rendered
}

pub fn label_from_prompt_body(body: &str) -> Option<String> {
    body.lines()
        .find_map(markdown_h1_label)
        .filter(|label| !label.is_empty())
}

fn markdown_h1_label(line: &str) -> Option<String> {
    let heading = line.trim_start().strip_prefix("# ")?.trim();
    let label = heading
        .rsplit_once(' ')
        .and_then(|(label, closing)| closing.chars().all(|ch| ch == '#').then_some(label))
        .unwrap_or(heading)
        .trim();

    (!label.is_empty()).then(|| label.to_string())
}

fn built_in_modes() -> Vec<PromptMode> {
    vec![built_in_code_mode(), built_in_plan_mode()]
}

fn built_in_code_mode() -> PromptMode {
    PromptMode::new(CODE_MODE_ID, "Code", include_str!("prompts/code.md"))
        .expect("built-in code mode is valid")
}

fn built_in_plan_mode() -> PromptMode {
    PromptMode::new(PLAN_MODE_ID, "Plan", include_str!("prompts/plan.md"))
        .expect("built-in plan mode is valid")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_ins_include_code_and_plan() {
        let registry = PromptModeRegistry::built_in();

        assert!(registry.get(CODE_MODE_ID).is_some());
        assert!(registry.get(PLAN_MODE_ID).is_some());
        assert!(
            registry
                .get(CODE_MODE_ID)
                .unwrap()
                .prompt()
                .contains("## Coding Mode")
        );
        assert!(
            registry
                .get(PLAN_MODE_ID)
                .unwrap()
                .prompt()
                .contains("## Planning-Only Mode")
        );
    }

    #[test]
    fn registry_ordering_keeps_built_ins_first_then_configured_sorted() {
        let registry = PromptModeRegistry::with_configured(vec![
            PromptMode::new("review", "Review", "review prompt").unwrap(),
            PromptMode::new("debug", "Debug", "debug prompt").unwrap(),
        ]);

        let ids: Vec<&str> = registry.modes().iter().map(PromptMode::id).collect();
        assert_eq!(ids, vec!["code", "plan", "debug", "review"]);
    }

    #[test]
    fn configured_code_and_plan_override_built_ins() {
        let registry = PromptModeRegistry::with_configured(vec![
            PromptMode::new("plan", "Plan Override", "plan override").unwrap(),
            PromptMode::new("code", "Code Override", "code override").unwrap(),
        ]);

        assert_eq!(registry.modes()[0].id(), "code");
        assert_eq!(registry.modes()[0].label(), "Code Override");
        assert_eq!(registry.modes()[0].prompt(), "code override\n");
        assert_eq!(registry.modes()[1].id(), "plan");
        assert_eq!(registry.modes()[1].label(), "Plan Override");
        assert_eq!(registry.modes()[1].prompt(), "plan override\n");
    }

    #[test]
    fn prompt_canonicalization_normalizes_crlf() {
        assert_eq!(canonicalize_prompt_body("one\r\ntwo\r\n"), "one\ntwo\n");
    }

    #[test]
    fn prompt_canonicalization_strips_trailing_whitespace_only_lines() {
        assert_eq!(canonicalize_prompt_body("one\n  \n\t\n"), "one\n");
    }

    #[test]
    fn rendered_system_context_ends_with_exactly_one_newline() {
        let context = SystemContext::from_prompt_body("one\n\n");

        assert_eq!(context.rendered(), "one\n");
    }

    #[test]
    fn composed_system_context_matches_mode_only_when_instruction_set_is_empty() {
        let context = SystemContext::from_prompt_body_and_instructions(
            "mode prompt\n\n",
            &InstructionSet::default(),
        );

        assert_eq!(context.rendered(), "mode prompt\n");
    }

    #[test]
    fn composed_system_context_appends_rendered_instructions_after_mode_prompt() {
        let instructions = InstructionSet::new(vec![
            crate::instructions::InstructionFile::new(
                crate::instructions::InstructionScope::Local,
                "src/AGENTS.md",
                "local",
            ),
            crate::instructions::InstructionFile::new(
                crate::instructions::InstructionScope::RepositoryRoot,
                "AGENTS.md",
                "repo",
            ),
            crate::instructions::InstructionFile::new(
                crate::instructions::InstructionScope::Global,
                "AGENTS.md",
                "global",
            ),
        ]);

        let context = SystemContext::from_prompt_body_and_instructions("mode", &instructions);

        assert_eq!(
            context.rendered(),
            concat!(
                "mode\n\n",
                "## Instruction File: global - AGENTS.md\n\n",
                "global\n",
                "## End Instruction File: global - AGENTS.md\n\n",
                "## Instruction File: repository root - AGENTS.md\n\n",
                "repo\n",
                "## End Instruction File: repository root - AGENTS.md\n\n",
                "## Instruction File: local - src/AGENTS.md\n\n",
                "local\n",
                "## End Instruction File: local - src/AGENTS.md\n"
            )
        );
    }

    #[test]
    fn composed_system_context_has_exactly_one_final_newline() {
        let instructions = InstructionSet::new(vec![crate::instructions::InstructionFile::new(
            crate::instructions::InstructionScope::Global,
            "AGENTS.md",
            "global\n\n",
        )]);

        let context = SystemContext::from_prompt_body_and_instructions("mode\n\n", &instructions);

        assert!(context.rendered().ends_with('\n'));
        assert!(!context.rendered().ends_with("\n\n"));
    }

    #[test]
    fn prompt_label_comes_from_first_markdown_h1() {
        assert_eq!(
            label_from_prompt_body("intro\n# Review Mode #\nbody"),
            Some("Review Mode".to_string())
        );
        assert_eq!(
            label_from_prompt_body("   # C# Review ###\nbody"),
            Some("C# Review".to_string())
        );
        assert_eq!(label_from_prompt_body("## Review\nbody"), None);
    }
}
