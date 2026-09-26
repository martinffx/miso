use crate::agent::types::{AgentColor, CallSettings, Effort};
use crate::config::SUPPORTED_PROVIDERS;
use crate::instructions::InstructionSet;
use crate::prompt::PromptMode;
use crate::tool::ToolRegistry;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Validated, startup-loaded configuration for a delegated agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentDefinition {
    pub name: String,
    pub color: Option<AgentColor>,
    pub description: String,
    /// None only for built-in general, which inherits the parent's Mode prompt.
    pub prompt: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub reasoning_effort: Option<Effort>,
    pub tools: Option<Vec<String>>,
}

/// Owned launch snapshot. Conversation history is deliberately not part of resolution.
pub struct ChildSettings {
    pub provider: String,
    pub call_settings: CallSettings,
    pub mode: PromptMode,
    pub instructions: InstructionSet,
    pub tools: ToolRegistry,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Frontmatter {
    name: Option<String>,
    color: Option<AgentColor>,
    description: String,
    provider: Option<String>,
    model: Option<String>,
    reasoning_effort: Option<Effort>,
    tools: Option<Vec<String>>,
}

impl AgentDefinition {
    /// Resolve inheritance without IO, preserving the parent's execution ceiling.
    pub fn resolve(
        &self,
        provider: &str,
        settings: &CallSettings,
        mode: &PromptMode,
        instructions: &InstructionSet,
        tools: &ToolRegistry,
    ) -> ChildSettings {
        ChildSettings {
            provider: self.provider.as_deref().unwrap_or(provider).to_owned(),
            call_settings: CallSettings {
                model: self.model.as_ref().unwrap_or(&settings.model).clone(),
                reasoning_effort: self.reasoning_effort.or(settings.reasoning_effort),
            },
            mode: mode.for_child(self.prompt.as_deref()),
            instructions: instructions.clone(),
            tools: tools.for_child(mode.id(), self.tools.as_deref()),
        }
    }

    pub fn parse(name: &str, contents: &str) -> Result<Self, String> {
        let (header, prompt) = crate::skills::split_frontmatter(contents)?;
        let fields: Frontmatter = serde_saphyr::from_str(header).map_err(|err| err.to_string())?;
        let name = fields.name.as_deref().unwrap_or(name);
        if name.trim().is_empty() {
            return Err("agent name must not be empty".into());
        }
        if fields.description.trim().is_empty() {
            return Err("description must not be empty".into());
        }
        if prompt.trim().is_empty() {
            return Err("prompt body must not be empty".into());
        }
        if let Some(provider) = &fields.provider {
            if !SUPPORTED_PROVIDERS.contains(&provider.as_str()) {
                return Err(format!("unsupported provider '{provider}'"));
            }
            if fields.model.is_none() {
                return Err("model is required when overriding provider".into());
            }
        }
        if fields
            .model
            .as_ref()
            .is_some_and(|model| model.trim().is_empty())
        {
            return Err("model must not be empty".into());
        }
        if fields
            .tools
            .as_ref()
            .is_some_and(|tools| tools.iter().any(|tool| tool.trim().is_empty()))
        {
            return Err("tool names must not be empty".into());
        }
        Ok(Self {
            name: name.into(),
            color: fields.color,
            description: fields.description,
            prompt: Some(crate::prompt::canonicalize_prompt_body(prompt)),
            provider: fields.provider,
            model: fields.model,
            reasoning_effort: fields.reasoning_effort,
            tools: fields.tools,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefinitionDiagnostic {
    pub path: PathBuf,
    pub message: String,
}

/// An immutable snapshot; changes on disk take effect on the next startup.
#[derive(Debug, Clone)]
pub struct AgentCatalog {
    definitions: BTreeMap<String, AgentDefinition>,
    diagnostics: Vec<DefinitionDiagnostic>,
}

impl Default for AgentCatalog {
    fn default() -> Self {
        let general = AgentDefinition {
            name: "general".into(),
            color: None,
            description: "General-purpose agent for delegated work".into(),
            prompt: None,
            provider: None,
            model: None,
            reasoning_effort: None,
            tools: None,
        };
        Self {
            definitions: BTreeMap::from([(general.name.clone(), general)]),
            diagnostics: Vec::new(),
        }
    }
}

impl AgentCatalog {
    pub fn load(config_path: &Path, workspace: &Path) -> Self {
        let mut catalog = Self::default();
        catalog.load_directory(
            &config_path
                .parent()
                .unwrap_or(Path::new("."))
                .join("agents"),
        );
        catalog.load_directory(&workspace.join(".miso/agents"));
        catalog
    }

    pub fn get(&self, name: &str) -> Option<&AgentDefinition> {
        self.definitions.get(name)
    }

    pub fn definitions(&self) -> impl Iterator<Item = &AgentDefinition> {
        self.definitions.values()
    }

    pub fn diagnostics(&self) -> &[DefinitionDiagnostic] {
        &self.diagnostics
    }

    fn diagnose(&mut self, path: PathBuf, message: String) {
        self.diagnostics
            .push(DefinitionDiagnostic { path, message });
    }

    fn load_directory(&mut self, directory: &Path) {
        let entries = match fs::read_dir(directory) {
            Ok(entries) => entries,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return,
            Err(err) => {
                self.diagnose(directory.to_path_buf(), err.to_string());
                return;
            }
        };
        let mut paths = Vec::new();
        for entry in entries {
            match entry {
                Ok(entry) => paths.push(entry.path()),
                Err(err) => self.diagnose(directory.to_path_buf(), err.to_string()),
            }
        }
        paths.sort();
        for path in paths {
            if path.extension().is_none_or(|ext| ext != "md") || path.is_dir() {
                continue;
            }
            let result = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .ok_or_else(|| "agent filename must be valid UTF-8".to_string())
                .and_then(|name| {
                    let contents = fs::read_to_string(&path).map_err(|err| err.to_string())?;
                    AgentDefinition::parse(name, &contents)
                });
            match result {
                Ok(definition) => {
                    self.definitions.insert(definition.name.clone(), definition);
                }
                Err(err) => self.diagnose(path, err),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const TOML: &str = "+++\ndescription = 'Reviews code'\nprovider = 'openrouter'\nmodel = 'some/model'\nreasoning_effort = 'high'\ntools = ['read_file']\n+++\nReview carefully.\n";
    const YAML: &str = "---\ndescription: Reviews code\nprovider: openrouter\nmodel: some/model\nreasoning_effort: high\ntools: [read_file]\n---\nReview carefully.\n";

    #[test]
    fn child_settings_inherit_and_snapshot_without_parent_history() {
        use crate::agent::types::CallSettings;
        use crate::instructions::{InstructionFile, InstructionScope, InstructionSet};
        use crate::prompt::{PromptMode, SystemContext};
        use crate::tool::ToolRegistry;
        let catalog = AgentCatalog::default();
        let mut settings = CallSettings {
            model: "parent-model".into(),
            reasoning_effort: Some(Effort::High),
        };
        let mut mode = PromptMode::new("code", "Code", "parent prompt").unwrap();
        let mut instructions = InstructionSet::new(vec![InstructionFile::new(
            InstructionScope::Global,
            "AGENTS.md",
            "loaded instructions",
        )]);
        let workspace = tempfile::tempdir().unwrap();
        let mut registry = ToolRegistry::default();
        registry
            .register_all(
                crate::tool::file_tools(workspace.path(), &crate::config::ToolLimits::default())
                    .unwrap(),
            )
            .unwrap();
        let child = catalog.get("general").unwrap().resolve(
            "openai",
            &settings,
            &mode,
            &instructions,
            &registry,
        );
        assert_eq!(child.provider, "openai");
        assert_eq!(child.call_settings, settings);
        assert_eq!(child.mode, mode);
        assert_eq!(child.instructions, instructions);
        assert_eq!(
            child.tools.definitions().collect::<Vec<_>>(),
            registry.definitions().collect::<Vec<_>>()
        );
        let mut restricted = catalog.get("general").unwrap().clone();
        restricted.tools = Some(vec![]);
        assert_eq!(
            restricted
                .resolve("openai", &settings, &mode, &instructions, &registry)
                .tools
                .definitions()
                .count(),
            0
        );
        settings.model = "changed".into();
        settings.reasoning_effort = None;
        mode = PromptMode::new("plan", "Plan", "changed").unwrap();
        instructions = InstructionSet::default();
        assert_ne!(child.call_settings, settings);
        assert_ne!(child.mode, mode);
        assert_ne!(child.instructions, instructions);
        assert!(
            SystemContext::from_prompt_body_and_instructions(
                child.mode.prompt(),
                &child.instructions
            )
            .rendered()
            .contains("loaded instructions")
        );
    }

    #[test]
    fn custom_settings_override_only_supplied_values_and_keep_plan_ceiling() {
        use crate::agent::types::CallSettings;
        use crate::instructions::{InstructionFile, InstructionScope, InstructionSet};
        use crate::prompt::{PromptMode, SystemContext};
        use crate::tool::ToolRegistry;
        let settings = CallSettings {
            model: "parent-model".into(),
            reasoning_effort: Some(Effort::High),
        };
        let mode = PromptMode::new("plan", "Plan", "parent mode text").unwrap();
        let instructions = InstructionSet::new(vec![InstructionFile::new(
            InstructionScope::Global,
            "AGENTS.md",
            "loaded instructions",
        )]);
        let definition = AgentDefinition::parse(
            "review",
            "---\ndescription: review\nmodel: child-model\n---\ncustom prompt",
        )
        .unwrap();
        let child = definition.resolve(
            "openai",
            &settings,
            &mode,
            &instructions,
            &ToolRegistry::default(),
        );
        assert_eq!(child.provider, "openai");
        assert_eq!(child.call_settings.model, "child-model");
        assert_eq!(child.call_settings.reasoning_effort, Some(Effort::High));
        assert_eq!(child.mode.id(), "plan");
        let context = SystemContext::from_prompt_body_and_instructions(
            child.mode.prompt(),
            &child.instructions,
        );
        assert!(context.rendered().contains("custom prompt"));
        assert!(context.rendered().contains("loaded instructions"));
        assert!(context.rendered().contains("planning-only"));
        assert!(!context.rendered().contains("parent mode text"));
        let definition = AgentDefinition::parse("review", &YAML.replace("high", "low")).unwrap();
        let child = definition.resolve(
            "openai",
            &settings,
            &mode,
            &instructions,
            &ToolRegistry::default(),
        );
        assert_eq!(child.provider, "openrouter");
        assert_eq!(child.call_settings.model, "some/model");
        assert_eq!(child.call_settings.reasoning_effort, Some(Effort::Low));
    }

    #[test]
    fn yaml_names_colors_and_toml_rejection() {
        assert!(AgentDefinition::parse("review", TOML).is_err());
        let definition = AgentDefinition::parse(
            "filename",
            "---\nname: Reviewer\ncolor: purple\ndescription: Reviews code\n---\nReview carefully.",
        )
        .unwrap();
        assert_eq!(definition.name, "Reviewer");
        assert_eq!(definition.color, Some(AgentColor::Purple));
        let fallback = AgentDefinition::parse("review", YAML).unwrap();
        assert_eq!(fallback.name, "review");
        for field in [
            "name: ' '",
            "color: mauve",
            "colour: purple",
            "name: one\nname: two",
        ] {
            assert!(
                AgentDefinition::parse(
                    "review",
                    &format!("---\ndescription: valid\n{field}\n---\nbody")
                )
                .is_err()
            );
        }
    }

    #[test]
    fn invalid_definitions_are_rejected() {
        for contents in [
            "---\n{}\n---\nbody",
            "---\ndescription: ' '\n---\nbody",
            "---\ndescription: valid\n---\n  ",
            "---\ndescription: valid\nprovider: openrouter\n---\nbody",
            "---\ndescription: valid\nprovider: bad\nmodel: model\n---\nbody",
            "---\ndescription: valid\nmodel: ''\n---\nbody",
            "---\ndescription: valid\nreasoning_effort: bad\n---\nbody",
            "---\ndescription: valid\nunknown: true\n---\nbody",
            "no frontmatter",
            "---\ndescription: valid\nbody",
        ] {
            assert!(
                AgentDefinition::parse("review", contents).is_err(),
                "{contents}"
            );
        }
    }

    #[test]
    fn catalog_overrides_by_explicit_name_and_preserves_case() {
        let dir = tempfile::tempdir().unwrap();
        let personal = dir.path().join("agents");
        let workspace = dir.path().join(".miso/agents");
        fs::create_dir_all(&personal).unwrap();
        fs::create_dir_all(&workspace).unwrap();
        let source = "---\nname: Reviewer\ncolor: purple\ndescription: Personal\n---\nReview.";
        fs::write(personal.join("personal.md"), source).unwrap();
        fs::write(
            workspace.join("workspace.md"),
            source
                .replace("Personal", "Workspace")
                .replace("purple", "blue"),
        )
        .unwrap();
        let catalog = AgentCatalog::load(&dir.path().join("miso.toml"), dir.path());
        let reviewer = catalog.get("Reviewer").unwrap();
        assert_eq!(reviewer.description, "Workspace");
        assert_eq!(reviewer.color, Some(AgentColor::Blue));
        assert!(catalog.get("reviewer").is_none());
        assert!(catalog.get("workspace").is_none());
        fs::write(
            workspace.join("workspace.md"),
            source.replace("purple", "invalid"),
        )
        .unwrap();
        let catalog = AgentCatalog::load(&dir.path().join("miso.toml"), dir.path());
        assert_eq!(
            catalog.get("Reviewer").unwrap().color,
            Some(AgentColor::Purple)
        );
        assert_eq!(catalog.diagnostics().len(), 1);
    }

    #[test]
    fn missing_directories_preserve_general() {
        let dir = tempfile::tempdir().unwrap();
        let catalog = AgentCatalog::load(&dir.path().join("miso.toml"), dir.path());
        assert_eq!(catalog.definitions().count(), 1);
        let general = catalog.get("general").unwrap();
        assert!(!general.description.is_empty());
        assert_eq!(general.prompt, None);
        assert_eq!(general.provider, None);
        assert!(catalog.diagnostics().is_empty());
    }

    #[test]
    fn precedence_invalid_overrides_and_direct_files() {
        let dir = tempfile::tempdir().unwrap();
        let personal = dir.path().join("agents");
        let workspace = dir.path().join(".miso/agents");
        fs::create_dir_all(&personal).unwrap();
        fs::create_dir_all(workspace.join("nested")).unwrap();
        fs::write(personal.join("general.md"), YAML).unwrap();
        fs::write(personal.join("review.md"), YAML).unwrap();
        fs::write(
            workspace.join("general.md"),
            YAML.replace("Reviews code", "Workspace"),
        )
        .unwrap();
        fs::write(workspace.join("review.md"), "invalid").unwrap();
        fs::write(workspace.join("other.txt"), YAML).unwrap();
        fs::write(workspace.join("nested/hidden.md"), YAML).unwrap();
        let catalog = AgentCatalog::load(&dir.path().join("miso.toml"), dir.path());
        assert_eq!(catalog.get("general").unwrap().description, "Workspace");
        assert_eq!(catalog.get("review").unwrap().description, "Reviews code");
        assert_eq!(catalog.definitions().count(), 2);
        assert_eq!(catalog.diagnostics().len(), 1);
        assert_eq!(catalog.diagnostics()[0].path, workspace.join("review.md"));
        fs::write(workspace.join("general.md"), "invalid").unwrap();
        assert_eq!(catalog.get("general").unwrap().description, "Workspace");
        let catalog = AgentCatalog::load(&dir.path().join("miso.toml"), dir.path());
        assert_eq!(catalog.get("general").unwrap().description, "Reviews code");
        fs::write(personal.join("general.md"), "invalid").unwrap();
        let catalog = AgentCatalog::load(&dir.path().join("miso.toml"), dir.path());
        assert!(catalog.get("general").is_some());
    }
}
