//! What the Runtime is told at startup: the catalogs, names and Permission Rules the panels show.

use std::sync::Arc;

use miso_client::SandboxStatus;
use miso_core::config::{ModelNames, ProviderTable};
use miso_core::frecency::Frecency;
use miso_core::prompt::ModeCatalogEntry;
use miso_core::recent_models::RecentModels;
pub use miso_core::shell_permissions::PermissionsOverview;
use miso_core::view_state::CursorStyle;
use miso_core::view_state::Verbosity;

/// Where the Picks of each Composer Picker are remembered.
#[derive(Debug, Clone)]
pub struct PickStores {
    pub commands: Frecency,
    pub files: Frecency,
}

#[derive(Debug, Clone)]
pub struct StartupSelectionMetadata {
    /// Applied once, before the first frame.
    pub verbosity: Verbosity,
    pub cursor: CursorStyle,
    pub skills: Arc<miso_core::skills::SkillCatalog>,
    /// The built-in and configured Provider Profiles: each profile's mapping and extra models.
    pub provider_table: ProviderTable,
    /// The model names of each models.dev provider, read from the cache at startup.
    pub model_names: ModelNames,
    /// Where `/model` picks are remembered; `None` remembers none.
    pub recent_models: Option<RecentModels>,
    /// Where Picks are remembered; `None` remembers none.
    pub picks: Option<PickStores>,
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
    pub spinner_verbs: miso_core::config::SpinnerVerbs,
    /// The user's key bindings.
    pub keymap: Arc<miso_core::keymap::Keymap>,
    /// The canonical Workspace Root, the key Directory Trust is saved under.
    pub workspace_root: std::path::PathBuf,
    /// The canonical HOME, which is never trusted along with its parents.
    pub home: Option<std::path::PathBuf>,
}

impl StartupSelectionMetadata {
    /// The Workspace Root is HOME or a parent of it, and a Sandbox is active, so Shell Calls run
    /// read-only whatever the user would say.
    pub fn root_is_untrustable(&self) -> bool {
        use miso_core::config::{Projects, TrustStanding};
        crate::trust_prompt::sandbox_active(&self.sandbox)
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
        prompts: &[miso_core::prompt::PromptDiagnostic],
        agents: &miso_core::definitions::AgentCatalog,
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
            verbosity: Verbosity::default(),
            cursor: CursorStyle::default(),
            skills: Arc::default(),
            provider_table,
            model_names,
            recent_models: None,
            picks: None,
            provider_profile: miso_core::config::OPENAI_OAUTH_PROVIDER.to_string(),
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
            spinner_verbs: miso_core::config::SpinnerVerbs::Off,
            keymap: Arc::new(miso_core::keymap::Keymap::default()),
            workspace_root: std::path::PathBuf::from("/work/app"),
            home: None,
        }
    }
}
