//! What the Runtime is told at startup: the catalogs, names and Permission Rules the panels show.

use std::sync::Arc;

pub use crate::agent::shell_permissions::PermissionsOverview;
use crate::prompt::ModeCatalogEntry;

#[derive(Debug, Clone)]
pub struct StartupSelectionMetadata {
    pub skills: Arc<crate::skills::SkillCatalog>,
    pub provider_profile: String,
    pub current_model: String,
    pub current_theme: String,
    pub current_working_directory: String,
    pub modes: Vec<ModeCatalogEntry>,
    pub current_mode: String,
    pub file_reference_git_timeout_ms: u64,
    pub permissions: PermissionsOverview,
    /// Prompt files and agent definitions skipped at startup, shown in the banner.
    pub load_warnings: Vec<LoadWarning>,
}

/// A prompt file or agent definition that was skipped at startup, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadWarning {
    /// What kind of file it was, as the banner names it: `Mode prompt` or `Agent`.
    pub kind: &'static str,
    pub path: std::path::PathBuf,
    pub message: String,
}

impl LoadWarning {
    /// The warnings for skipped prompt files, then skipped agent definitions.
    pub fn collect(
        prompts: &[crate::prompt::PromptDiagnostic],
        agents: &crate::agent::definitions::AgentCatalog,
    ) -> Vec<Self> {
        let prompts = prompts.iter().map(|d| Self {
            kind: "Mode prompt",
            path: d.path.clone(),
            message: d.message.clone(),
        });
        let agents = agents.diagnostics().iter().map(|d| Self {
            kind: "Agent",
            path: d.path.clone(),
            message: d.message.clone(),
        });
        prompts.chain(agents).collect()
    }
}

impl Default for StartupSelectionMetadata {
    fn default() -> Self {
        Self {
            skills: Arc::default(),
            provider_profile: crate::config::OPENAI_OAUTH_PROVIDER.to_string(),
            current_model: "openai/gpt-5.5".to_string(),
            current_theme: "default".to_string(),
            current_working_directory: ".".to_string(),
            modes: vec![
                ModeCatalogEntry::new("code", "Code"),
                ModeCatalogEntry::new("plan", "Plan"),
            ],
            current_mode: "code".to_string(),
            file_reference_git_timeout_ms: crate::config::DEFAULT_FILE_REFERENCE_GIT_TIMEOUT_MS,
            permissions: PermissionsOverview::default(),
            load_warnings: Vec::new(),
        }
    }
}
