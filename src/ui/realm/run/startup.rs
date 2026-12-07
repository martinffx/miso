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
        }
    }
}
