//! What the Runtime is told at startup: the catalogs, names and Permission Rules the panels show.

use std::sync::Arc;

pub use crate::agent::shell_permissions::PermissionsOverview;
use crate::config::{ModelNames, ProviderTable};
use crate::prompt::ModeCatalogEntry;
use crate::protocol::SandboxStatus;
use crate::ui::store::ui::DisplayMode;

#[derive(Debug, Clone)]
pub struct StartupSelectionMetadata {
    /// Chosen at launch; `/reload` keeps it.
    pub display_mode: DisplayMode,
    pub skills: Arc<crate::skills::SkillCatalog>,
    /// The built-in and configured Provider Profiles: each profile's mapping and extra models.
    pub provider_table: ProviderTable,
    /// The model names of each models.dev provider, read from the cache at startup.
    pub model_names: ModelNames,
    pub provider_profile: String,
    pub current_model: String,
    pub current_theme: String,
    pub current_working_directory: String,
    pub modes: Vec<ModeCatalogEntry>,
    pub current_mode: String,
    pub permissions: PermissionsOverview,
    /// Prompt files and agent definitions skipped at startup, shown in the banner.
    pub load_warnings: Vec<LoadWarning>,
    /// Whether Shell Calls are sandboxed, as the banner tells it.
    pub sandbox: SandboxStatus,
    /// What the Activity Row says for a working turn.
    pub spinner_verbs: crate::config::SpinnerVerbs,
    /// The user's key bindings.
    pub keymap: Arc<crate::keymap::Keymap>,
    /// The canonical Workspace Root, the key Directory Trust is saved under.
    pub workspace_root: std::path::PathBuf,
    /// The canonical HOME, which is never trusted along with its parents.
    pub home: Option<std::path::PathBuf>,
}

impl StartupSelectionMetadata {
    /// The Workspace Root is HOME or a parent of it, and a Sandbox is active, so Shell Calls run
    /// read-only whatever the user would say.
    pub(crate) fn root_is_untrustable(&self) -> bool {
        use crate::config::{Projects, TrustStanding};
        crate::ui::realm::components::trust_prompt::sandbox_active(&self.sandbox)
            && TrustStanding::of(&self.workspace_root, self.home.as_deref(), &Projects::new())
                == TrustStanding::Untrustable
    }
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
        let provider_table = ProviderTable::built_in();
        let model_names = ModelNames::new(std::collections::BTreeMap::from([(
            "openai".to_string(),
            vec!["gpt-5.5".to_string(), "gpt-6-luna".to_string()],
        )]));
        Self {
            display_mode: DisplayMode::default(),
            skills: Arc::default(),
            provider_table,
            model_names,
            provider_profile: crate::config::OPENAI_OAUTH_PROVIDER.to_string(),
            current_model: "openai/gpt-5.5".to_string(),
            current_theme: "default".to_string(),
            current_working_directory: ".".to_string(),
            modes: vec![
                ModeCatalogEntry::new("code", "Code"),
                ModeCatalogEntry::new("plan", "Plan"),
            ],
            current_mode: "code".to_string(),
            permissions: PermissionsOverview::default(),
            load_warnings: Vec::new(),
            sandbox: SandboxStatus::Off,
            // Only config defaults to verbs on, so a bare startup says `working...`.
            spinner_verbs: crate::config::SpinnerVerbs::Off,
            keymap: Arc::new(crate::keymap::Keymap::default()),
            workspace_root: std::path::PathBuf::from("/work/app"),
            home: None,
        }
    }
}
