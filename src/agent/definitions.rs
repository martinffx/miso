use crate::agent::types::{AgentColor, CallSettings, Effort};
use crate::config::{ModelId, ModelSetting, ProviderId, ProviderTable, parse_model_setting};
use crate::instructions::InstructionSet;
use crate::prompt::PromptMode;
use crate::skills::read_bounded_regular_file;
use crate::tool::ToolRegistry;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Definition source files are Markdown with YAML frontmatter; larger files are
/// almost certainly not agent definitions and would otherwise be read in full.
const MAX_DEFINITION_BYTES: usize = 64 * 1024;

/// Validated, startup-loaded configuration for a delegated agent.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AgentDefinition {
    pub name: String,
    pub color: Option<AgentColor>,
    pub description: String,
    /// None only for built-in general, which inherits the parent's Mode prompt.
    pub prompt: Option<String>,
    pub model: Option<ModelSetting>,
    pub reasoning_effort: Option<Effort>,
    pub tools: Option<Vec<String>>,
}

/// Owned launch snapshot. Conversation history is deliberately not part of resolution.
pub struct ChildSettings {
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

    pub fn parse(name: &str, contents: &str) -> Result<Self, String> {
        let (header, prompt) = crate::skills::split_frontmatter(contents)?;
        let fields: Frontmatter = serde_saphyr::from_str(header).map_err(|err| err.to_string())?;
        let name = fields.name.as_deref().unwrap_or(name);
        if !valid_agent_name(name) {
            return Err("agent name must be 1-64 ASCII letters, digits, '-', or '_'".into());
        }
        if fields.description.trim().is_empty() {
            return Err("description must not be empty".into());
        }
        if prompt.trim().is_empty() {
            return Err("prompt body must not be empty".into());
        }
        let model = parse_model(fields.provider.as_deref(), fields.model.as_deref())?;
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
            model,
            reasoning_effort: fields.reasoning_effort,
            tools: fields.tools,
        })
    }
}

/// Folds the `provider` and `model` keys into one model choice. `provider`
/// plus a bare model pins that provider; a `<provider>/<model>` model pins
/// itself; any other model leaves the provider to the parent.
fn parse_model(
    provider: Option<&str>,
    model: Option<&str>,
) -> Result<Option<ModelSetting>, String> {
    let provider = provider
        .map(|raw| {
            ProviderId::from_spelling(raw).map_err(|_| format!("unsupported provider '{raw}'"))
        })
        .transpose()?;
    let Some(model) = model else {
        return match provider {
            Some(_) => Err("model is required when overriding provider".into()),
            None => Ok(None),
        };
    };
    parse_model_setting(provider, model).map(Some)
}

/// Reserved so a definition's `@name` cannot capture unrelated `@path` file
/// mentions and cannot inject control or ANSI sequences into the TUI.
fn valid_agent_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DefinitionDiagnostic {
    pub path: PathBuf,
    pub message: String,
}

/// An immutable snapshot; changes on disk take effect on the next startup.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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
    pub fn load(config_path: &Path, workspace: &Path, providers: &ProviderTable) -> Self {
        let mut catalog = Self::default();
        // Personal definitions are the user's own files; symlinks (e.g. a
        // dotfiles-managed directory) are followed and overriding built-in
        // `general` is the expected way to customize it, so it's not diagnosed.
        catalog.load_directory(
            &config_path
                .parent()
                .unwrap_or(Path::new("."))
                .join("agents"),
            true,
            false,
            providers,
        );
        // Workspace definitions come from a cloned repository and are untrusted:
        // symlinks are refused, and overriding an existing definition (including
        // `general`) is diagnosed so a silent identity swap is visible.
        catalog.load_directory(&workspace.join(".miso/agents"), false, true, providers);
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

    /// `follow_symlinks` controls both directory-entry traversal and how the
    /// source file itself is opened. `warn_on_external_override` diagnoses a
    /// definition replacing one loaded by an earlier call (personal or
    /// built-in); a same-directory name collision is always diagnosed.
    fn load_directory(
        &mut self,
        directory: &Path,
        follow_symlinks: bool,
        warn_on_external_override: bool,
        providers: &ProviderTable,
    ) {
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
        let mut seen_in_directory: BTreeMap<String, PathBuf> = BTreeMap::new();
        for path in paths {
            if path.extension().is_none_or(|ext| ext != "md") {
                continue;
            }
            if follow_symlinks {
                if path.is_dir() {
                    continue;
                }
            } else {
                match fs::symlink_metadata(&path) {
                    Ok(meta) if meta.is_symlink() => {
                        self.diagnose(
                            path,
                            "workspace agent definitions must not be symlinks".into(),
                        );
                        continue;
                    }
                    Ok(meta) if meta.is_dir() => continue,
                    Ok(_) => {}
                    Err(err) => {
                        self.diagnose(path, err.to_string());
                        continue;
                    }
                }
            }
            let result = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .ok_or_else(|| "agent filename must be valid UTF-8".to_string())
                .and_then(|name| {
                    let contents =
                        read_bounded_regular_file(&path, MAX_DEFINITION_BYTES, follow_symlinks)
                            .map_err(|err| err.message)?;
                    AgentDefinition::parse(name, &contents)
                });
            match result {
                Ok(definition) => {
                    if let Some(ModelSetting::Pinned(model)) = &definition.model
                        && let Err(message) = crate::config::known_model_provider(model, providers)
                    {
                        self.diagnose(path, message);
                        continue;
                    }
                    let name = definition.name.clone();
                    if let Some(previous_path) = seen_in_directory.get(&name) {
                        self.diagnose(
                            path.clone(),
                            format!(
                                "agent '{name}' duplicates the definition in {}; this file wins",
                                previous_path.display()
                            ),
                        );
                    } else if warn_on_external_override && self.definitions.contains_key(&name) {
                        self.diagnose(
                            path.clone(),
                            format!("agent '{name}' overrides an existing definition"),
                        );
                    }
                    seen_in_directory.insert(name.clone(), path.clone());
                    self.definitions.insert(name, definition);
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
            model: "openai/parent-model".parse().unwrap(),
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
        let child =
            catalog
                .get("general")
                .unwrap()
                .resolve(&settings, &mode, &instructions, &registry);
        assert_eq!(child.call_settings.model.provider().as_str(), "openai");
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
                .resolve(&settings, &mode, &instructions, &registry)
                .tools
                .definitions()
                .count(),
            0
        );
        settings.model = "openai/changed".parse().unwrap();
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
            model: "openai/parent-model".parse().unwrap(),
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
        let child = definition.resolve(&settings, &mode, &instructions, &ToolRegistry::default());
        assert_eq!(child.call_settings.model.provider().as_str(), "openai");
        assert_eq!(
            child.call_settings.model,
            "openai/child-model".parse().unwrap()
        );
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
        let child = definition.resolve(&settings, &mode, &instructions, &ToolRegistry::default());
        assert_eq!(child.call_settings.model.provider().as_str(), "openrouter");
        assert_eq!(
            child.call_settings.model,
            "openrouter/some/model".parse().unwrap()
        );
        assert_eq!(child.call_settings.reasoning_effort, Some(Effort::Low));
    }

    #[test]
    fn model_resolves_from_combined_or_provider_plus_bare_forms() {
        let combined = AgentDefinition::parse(
            "review",
            "---\ndescription: d\nmodel: openrouter/some/model\n---\nbody",
        )
        .unwrap();
        let paired = AgentDefinition::parse("review", YAML).unwrap();
        assert_eq!(combined.model, paired.model);
        let child = combined.resolve(
            &CallSettings {
                model: "openai/parent-model".parse().unwrap(),
                reasoning_effort: None,
            },
            &PromptMode::new("code", "Code", "p").unwrap(),
            &InstructionSet::default(),
            &ToolRegistry::default(),
        );
        assert_eq!(
            child.call_settings.model,
            "openrouter/some/model".parse().unwrap()
        );
    }

    #[test]
    fn bare_model_inherits_the_parent_provider() {
        let definition = AgentDefinition::parse(
            "review",
            "---\ndescription: d\nmodel: child-model\n---\nbody",
        )
        .unwrap();
        for parent in [
            ProviderId::new("openai").unwrap(),
            ProviderId::new("openrouter").unwrap(),
        ] {
            let child = definition.resolve(
                &CallSettings {
                    model: ModelId::from_legacy(parent.clone(), "parent-model"),
                    reasoning_effort: None,
                },
                &PromptMode::new("code", "Code", "p").unwrap(),
                &InstructionSet::default(),
                &ToolRegistry::default(),
            );
            assert_eq!(
                child.call_settings.model,
                ModelId::from_legacy(parent, "child-model")
            );
        }
    }

    #[test]
    fn combined_model_pins_its_provider_under_an_openrouter_parent() {
        // Deliberate: a combined `<provider>/<model>` ID pins its provider,
        // while a bare slashless model inherits the parent's.
        let resolve = |model: &str| {
            AgentDefinition::parse(
                "review",
                &format!("---\ndescription: d\nmodel: {model}\n---\nbody"),
            )
            .unwrap()
            .resolve(
                &CallSettings {
                    model: "openrouter/parent-model".parse().unwrap(),
                    reasoning_effort: None,
                },
                &PromptMode::new("code", "Code", "p").unwrap(),
                &InstructionSet::default(),
                &ToolRegistry::default(),
            )
        };

        let pinned = resolve("openai/x");
        assert_eq!(pinned.call_settings.model.provider().as_str(), "openai");
        assert_eq!(pinned.call_settings.model.model(), "x");

        let inherited = resolve("x");
        assert_eq!(
            inherited.call_settings.model.provider().as_str(),
            "openrouter"
        );
        assert_eq!(inherited.call_settings.model.model(), "x");
    }

    #[test]
    fn claude_agent_provider_with_its_own_prefixed_model_is_not_doubled() {
        let definition = AgentDefinition::parse(
            "review",
            "---\ndescription: d\nprovider: claude-agent\nmodel: claude-agent/opus\n---\nbody",
        )
        .unwrap();
        let child = definition.resolve(
            &CallSettings {
                model: "openai/parent-model".parse().unwrap(),
                reasoning_effort: None,
            },
            &PromptMode::new("code", "Code", "p").unwrap(),
            &InstructionSet::default(),
            &ToolRegistry::default(),
        );
        assert_eq!(child.call_settings.model.to_string(), "claude-agent/opus");
    }

    #[test]
    fn openrouter_model_named_openrouter_auto_is_kept_whole() {
        let definition = AgentDefinition::parse(
            "review",
            "---\ndescription: d\nprovider: openrouter\nmodel: openrouter/auto\n---\nbody",
        )
        .unwrap();
        let child = definition.resolve(
            &CallSettings {
                model: "openai/parent-model".parse().unwrap(),
                reasoning_effort: None,
            },
            &PromptMode::new("code", "Code", "p").unwrap(),
            &InstructionSet::default(),
            &ToolRegistry::default(),
        );
        assert_eq!(child.call_settings.model.model(), "openrouter/auto");
        assert_eq!(
            child.call_settings.model,
            "openrouter/openrouter/auto".parse().unwrap()
        );
    }

    #[test]
    fn provider_without_model_is_rejected() {
        let err = AgentDefinition::parse(
            "review",
            "---\ndescription: d\nprovider: openrouter\n---\nbody",
        )
        .unwrap_err();
        assert_eq!(err, "model is required when overriding provider");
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
            "---\ndescription: valid\nprovider: bad/name\nmodel: model\n---\nbody",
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
        let catalog = AgentCatalog::load(
            &dir.path().join("miso.toml"),
            dir.path(),
            &ProviderTable::built_in(),
        );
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
        let catalog = AgentCatalog::load(
            &dir.path().join("miso.toml"),
            dir.path(),
            &ProviderTable::built_in(),
        );
        assert_eq!(
            catalog.get("Reviewer").unwrap().color,
            Some(AgentColor::Purple)
        );
        assert_eq!(catalog.diagnostics().len(), 1);
    }

    #[test]
    fn missing_directories_preserve_general() {
        let dir = tempfile::tempdir().unwrap();
        let catalog = AgentCatalog::load(
            &dir.path().join("miso.toml"),
            dir.path(),
            &ProviderTable::built_in(),
        );
        assert_eq!(catalog.definitions().count(), 1);
        let general = catalog.get("general").unwrap();
        assert!(!general.description.is_empty());
        assert_eq!(general.prompt, None);
        assert_eq!(general.model, None);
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
        let catalog = AgentCatalog::load(
            &dir.path().join("miso.toml"),
            dir.path(),
            &ProviderTable::built_in(),
        );
        assert_eq!(catalog.get("general").unwrap().description, "Workspace");
        assert_eq!(catalog.get("review").unwrap().description, "Reviews code");
        assert_eq!(catalog.definitions().count(), 2);
        // workspace/general.md overrides personal's general (diagnosed, still loaded);
        // workspace/review.md fails to parse (diagnosed, previous value kept).
        assert_eq!(catalog.diagnostics().len(), 2);
        assert_eq!(catalog.diagnostics()[0].path, workspace.join("general.md"));
        assert!(catalog.diagnostics()[0].message.contains("overrides"));
        assert_eq!(catalog.diagnostics()[1].path, workspace.join("review.md"));
        fs::write(workspace.join("general.md"), "invalid").unwrap();
        assert_eq!(catalog.get("general").unwrap().description, "Workspace");
        let catalog = AgentCatalog::load(
            &dir.path().join("miso.toml"),
            dir.path(),
            &ProviderTable::built_in(),
        );
        assert_eq!(catalog.get("general").unwrap().description, "Reviews code");
        fs::write(personal.join("general.md"), "invalid").unwrap();
        let catalog = AgentCatalog::load(
            &dir.path().join("miso.toml"),
            dir.path(),
            &ProviderTable::built_in(),
        );
        assert!(catalog.get("general").is_some());
    }

    #[test]
    fn invalid_names_are_rejected_and_valid_names_preserve_case() {
        for name in ["Reviewer", "agent-1", "agent_2", &"a".repeat(64)] {
            assert!(
                AgentDefinition::parse(
                    "review",
                    &format!("---\nname: {name}\ndescription: valid\n---\nbody")
                )
                .is_ok(),
                "{name}"
            );
        }
        for name in [
            "with space",
            "with/slash",
            "with.dot",
            "with@sign",
            &"a".repeat(65),
        ] {
            assert!(
                AgentDefinition::parse(
                    "review",
                    &format!("---\nname: {name}\ndescription: valid\n---\nbody")
                )
                .is_err(),
                "{name}"
            );
        }
    }

    #[test]
    fn oversized_definition_file_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let personal = dir.path().join("agents");
        fs::create_dir_all(&personal).unwrap();
        let padding = "a".repeat(MAX_DEFINITION_BYTES);
        fs::write(
            personal.join("huge.md"),
            format!("---\ndescription: {padding}\n---\nbody"),
        )
        .unwrap();
        let catalog = AgentCatalog::load(
            &dir.path().join("miso.toml"),
            dir.path(),
            &ProviderTable::built_in(),
        );
        assert!(catalog.get("huge").is_none());
        assert_eq!(catalog.diagnostics().len(), 1);
        assert!(catalog.diagnostics()[0].message.contains("exceeds"));
    }

    #[test]
    fn fifo_definition_file_does_not_block_loading() {
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join(".miso/agents");
        fs::create_dir_all(&workspace).unwrap();
        let fifo = workspace.join("block.md");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        let config_path = dir.path().join("miso.toml");
        let workspace_root = dir.path().to_path_buf();
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            tx.send(AgentCatalog::load(
                &config_path,
                &workspace_root,
                &ProviderTable::built_in(),
            ))
            .unwrap()
        });
        let result = rx.recv_timeout(std::time::Duration::from_secs(1));
        if result.is_err() {
            // Release a regressed blocking open so a failing test leaves no worker behind.
            let _release = fs::OpenOptions::new().write(true).open(&fifo).unwrap();
        }
        worker.join().unwrap();
        let catalog = result.expect("a FIFO source must not block loading");
        assert!(catalog.get("block").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn workspace_symlink_definitions_are_refused_and_diagnosed() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside.md");
        fs::write(&outside, YAML).unwrap();
        let workspace = dir.path().join(".miso/agents");
        fs::create_dir_all(&workspace).unwrap();
        std::os::unix::fs::symlink(&outside, workspace.join("linked.md")).unwrap();
        let catalog = AgentCatalog::load(
            &dir.path().join("miso.toml"),
            dir.path(),
            &ProviderTable::built_in(),
        );
        assert!(catalog.get("linked").is_none());
        assert_eq!(catalog.diagnostics().len(), 1);
        assert!(catalog.diagnostics()[0].message.contains("symlink"));
    }

    #[cfg(unix)]
    #[test]
    fn personal_symlink_definitions_are_followed() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside.md");
        fs::write(&outside, YAML).unwrap();
        let personal = dir.path().join("agents");
        fs::create_dir_all(&personal).unwrap();
        std::os::unix::fs::symlink(&outside, personal.join("linked.md")).unwrap();
        let catalog = AgentCatalog::load(
            &dir.path().join("miso.toml"),
            dir.path(),
            &ProviderTable::built_in(),
        );
        assert!(catalog.get("linked").is_some());
        assert!(catalog.diagnostics().is_empty());
    }

    #[test]
    fn a_pinned_provider_not_in_the_table_is_rejected_and_diagnosed() {
        let dir = tempfile::tempdir().unwrap();
        let personal = dir.path().join("agents");
        fs::create_dir_all(&personal).unwrap();
        fs::write(
            personal.join("openrai.md"),
            "---\ndescription: Uses OpenRAI\nprovider: openrai\nmodel: llama-1\n---\nbody",
        )
        .unwrap();

        let catalog = AgentCatalog::load(
            &dir.path().join("miso.toml"),
            dir.path(),
            &ProviderTable::built_in(),
        );

        assert!(catalog.get("openrai").is_none());
        assert_eq!(catalog.diagnostics().len(), 1);
        assert_eq!(catalog.diagnostics()[0].path, personal.join("openrai.md"));
        assert_eq!(
            catalog.diagnostics()[0].message,
            "unsupported provider 'openrai'; supported providers: openai, openrouter, claude-agent; add a Provider Profile with `[providers.<name>]` in miso.toml"
        );
    }

    #[test]
    fn a_pinned_configured_provider_in_the_table_is_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let personal = dir.path().join("agents");
        fs::create_dir_all(&personal).unwrap();
        fs::write(
            personal.join("review.md"),
            "---\ndescription: Reviews code\nprovider: cf\nmodel: llama-1\n---\nbody",
        )
        .unwrap();
        let raw: toml::Table = toml::from_str(
            "[cf]\nurl = \"https://gateway.example.com/v1\"\nendpoint = \"responses\"\ncredential = \"CF_TOKEN\"\n",
        )
        .unwrap();
        let providers = ProviderTable::parse(Some(&raw)).unwrap();

        let catalog = AgentCatalog::load(&dir.path().join("miso.toml"), dir.path(), &providers);

        assert!(catalog.get("review").is_some());
        assert!(catalog.diagnostics().is_empty());
    }

    #[test]
    fn duplicate_name_within_one_directory_is_diagnosed() {
        let dir = tempfile::tempdir().unwrap();
        let personal = dir.path().join("agents");
        fs::create_dir_all(&personal).unwrap();
        fs::write(
            personal.join("a-first.md"),
            "---\nname: shared\ndescription: First\n---\nbody",
        )
        .unwrap();
        fs::write(
            personal.join("z-second.md"),
            "---\nname: shared\ndescription: Second\n---\nbody",
        )
        .unwrap();
        let catalog = AgentCatalog::load(
            &dir.path().join("miso.toml"),
            dir.path(),
            &ProviderTable::built_in(),
        );
        assert_eq!(catalog.get("shared").unwrap().description, "Second");
        assert_eq!(catalog.diagnostics().len(), 1);
        assert_eq!(catalog.diagnostics()[0].path, personal.join("z-second.md"));
        assert!(catalog.diagnostics()[0].message.contains("duplicates"));
    }
}
