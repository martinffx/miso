use crate::agent::types::Effort;
use crate::config::SUPPORTED_PROVIDERS;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Validated, startup-loaded configuration for a delegated agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentDefinition {
    pub name: String,
    pub description: String,
    /// None only for built-in general, which inherits the parent's Mode prompt.
    pub prompt: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub reasoning_effort: Option<Effort>,
    pub tools: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Frontmatter {
    description: String,
    provider: Option<String>,
    model: Option<String>,
    reasoning_effort: Option<Effort>,
    tools: Option<Vec<String>>,
}

impl AgentDefinition {
    pub fn parse(name: &str, contents: &str) -> Result<Self, String> {
        let mut lines = contents.lines();
        let delimiter = lines.next().unwrap_or_default();
        if delimiter != "+++" && delimiter != "---" {
            return Err("expected TOML +++ or YAML --- frontmatter".into());
        }
        let mut header = String::new();
        let mut closed = false;
        for line in lines.by_ref() {
            if line == delimiter {
                closed = true;
                break;
            }
            header.push_str(line);
            header.push('\n');
        }
        if !closed {
            return Err("missing closing frontmatter delimiter".into());
        }
        let fields: Frontmatter = if delimiter == "+++" {
            toml::from_str(&header).map_err(|err| err.to_string())?
        } else {
            serde_saphyr::from_str(&header).map_err(|err| err.to_string())?
        };
        if name.trim().is_empty() {
            return Err("agent name must not be empty".into());
        }
        if fields.description.trim().is_empty() {
            return Err("description must not be empty".into());
        }
        let prompt = lines.collect::<Vec<_>>().join("\n");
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
            description: fields.description,
            prompt: Some(crate::prompt::canonicalize_prompt_body(&prompt)),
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
    fn both_formats_produce_identical_definitions() {
        let toml = AgentDefinition::parse("review", TOML).unwrap();
        assert_eq!(toml, AgentDefinition::parse("review", YAML).unwrap());
        assert_eq!(toml.name, "review");
        assert_eq!(toml.tools, Some(vec!["read_file".into()]));
        assert_eq!(
            toml.reasoning_effort,
            Some(crate::agent::types::Effort::High)
        );
    }

    #[test]
    fn invalid_definitions_are_rejected_in_both_formats() {
        for contents in [
            "+++\n+++\nbody",
            "---\n{}\n---\nbody",
            "+++\ndescription = ' '\n+++\nbody",
            "---\ndescription: ' '\n---\nbody",
            "+++\ndescription = 'valid'\n+++\n  ",
            "---\ndescription: valid\n---\n  ",
            "+++\ndescription = 'valid'\nprovider = 'openrouter'\n+++\nbody",
            "---\ndescription: valid\nprovider: openrouter\n---\nbody",
            "+++\ndescription = 'valid'\nprovider = 'bad'\nmodel = 'model'\n+++\nbody",
            "---\ndescription: valid\nprovider: bad\nmodel: model\n---\nbody",
            "+++\ndescription = 'valid'\nmodel = ''\n+++\nbody",
            "---\ndescription: valid\nmodel: ''\n---\nbody",
            "+++\ndescription = 'valid'\nreasoning_effort = 'bad'\n+++\nbody",
            "---\ndescription: valid\nreasoning_effort: bad\n---\nbody",
            "+++\ndescription = 'valid'\nunknown = true\n+++\nbody",
            "---\ndescription: valid\nunknown: true\n---\nbody",
            "no frontmatter",
            "+++\ndescription = 'valid'\nbody",
        ] {
            assert!(
                AgentDefinition::parse("review", contents).is_err(),
                "{contents}"
            );
        }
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
        fs::write(personal.join("general.md"), TOML).unwrap();
        fs::write(personal.join("review.md"), TOML).unwrap();
        fs::write(
            workspace.join("general.md"),
            YAML.replace("Reviews code", "Workspace"),
        )
        .unwrap();
        fs::write(workspace.join("review.md"), "invalid").unwrap();
        fs::write(workspace.join("other.txt"), TOML).unwrap();
        fs::write(workspace.join("nested/hidden.md"), TOML).unwrap();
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
