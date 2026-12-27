//! The Host: what every root shares, built once, and the one place a root is started from a
//! Project Context.
//!
//! Process-wide: the config owner, auth, the Provider pool and the Mode registry. Per Session:
//! the Project Context, store, shell permissions, tool registry and subagents, all made in
//! `Host::start_root` from the Session's own Client Environment. Credentials stay process-wide
//! and are read from the host process's environment.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use crate::agent::config_owner::ConfigOwner;
use crate::agent::mcp_permissions::McpRules;
use crate::agent::root::{self, RootSpec};
use crate::agent::tools::sandbox::launch::ShellSandbox;
use crate::agent::tools::sandbox::plan::Backend;
use crate::agent::types::CallSettings;
use crate::agent::workspace_scope::ReadRoot;
use crate::config::{Config, ConfigState, LoadedConfig, McpConfig, ModelNames, ProviderId};
use crate::model_catalog::ModelCatalog;
use crate::project::ProjectContext;
use crate::prompt::PromptModeRegistry;
use crate::protocol::{SandboxBackend, SandboxStatus};
use crate::provider::factory::{ActiveProvider, ProviderPool};
use crate::startup::Startup;
#[cfg(test)]
use crate::{agent::command::Command, agent::tools::sandbox::probe};

/// What the process was launched with.
pub(crate) struct HostInputs<'a> {
    pub config: &'a Config,
    pub prompt_modes: PromptModeRegistry,
    pub auth_path: PathBuf,
    /// The Saved Defaults and Env Locks every root publishes.
    pub config_state: ConfigState,
    /// The Providers every root shares.
    pub providers: ProviderPool,
    /// The models.dev model names read at startup, passed to config saves.
    pub model_names: ModelNames,
    /// The Model Catalog every root's Agent loops read.
    pub models: ModelCatalog,
    /// Replaces the process's tracing filter after `/reload`.
    pub reload_log_filter: fn(&str),
}

/// What a Client is told about the Sandbox a root runs under.
pub(super) fn sandbox_status(sandbox: &ShellSandbox) -> SandboxStatus {
    match sandbox {
        ShellSandbox::Off => SandboxStatus::Off,
        ShellSandbox::Unavailable(reason) => SandboxStatus::Unavailable(reason.clone()),
        ShellSandbox::Active { backend, .. } => SandboxStatus::On(match backend {
            Backend::Seatbelt => SandboxBackend::Seatbelt,
            Backend::Bubblewrap(_) => SandboxBackend::Bubblewrap,
        }),
    }
}

/// What `/reload` read and validated, ready to commit.
pub(crate) struct LoadedReload {
    pub(crate) loaded: LoadedConfig,
    pub(crate) modes: PromptModeRegistry,
    pub(super) model_names: ModelNames,
}

/// The process-wide state every root shares.
pub(crate) struct Host {
    prompt_modes: Arc<RwLock<PromptModeRegistry>>,
    providers: ProviderPool,
    auth_path: PathBuf,
    config_owner: ConfigOwner,
    models: ModelCatalog,
    reload_log_filter: fn(&str),
    #[cfg(test)]
    folder: Option<Arc<tempfile::TempDir>>,
    /// `[permissions] mcp`, parsed once. It applies from the start of the process, so a change to
    /// `miso.toml` takes effect after `/restart`.
    config_mcp_rules: McpRules,
    /// The `[mcp.servers]` of `miso.toml` as loaded, and what was wrong with the rest.
    mcp: McpConfig,
}

impl Host {
    pub(crate) fn new(inputs: HostInputs<'_>) -> Self {
        let HostInputs {
            config,
            prompt_modes,
            auth_path,
            config_state,
            providers,
            model_names,
            models,
            reload_log_filter,
        } = inputs;
        let _ = config;
        Self {
            providers,
            prompt_modes: Arc::new(RwLock::new(prompt_modes)),
            auth_path,
            config_owner: ConfigOwner::new(config_state, config.providers.clone(), model_names),
            models,
            reload_log_filter,
            #[cfg(test)]
            folder: None,
            config_mcp_rules: McpRules::lenient(config.permissions.mcp.clone()),
            mcp: config.mcp.clone(),
        }
    }

    /// Test support: keeps `folder` alive until the last root is gone. A root replays its Session
    /// Log when it closes, which can be after the test has ended.
    #[cfg(test)]
    pub(crate) fn keeping(self, folder: &Arc<tempfile::TempDir>) -> Self {
        Self {
            folder: Some(folder.clone()),
            ..self
        }
    }

    /// The Saved Defaults and Env Locks as of now: what a new root starts from.
    pub(crate) fn config_state(&self) -> Arc<ConfigState> {
        self.config_owner.follow().current()
    }

    /// The prompt Modes the process currently serves.
    pub(crate) fn prompt_modes(&self) -> PromptModeRegistry {
        self.prompt_modes
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }

    pub(crate) fn config_mcp_rules(&self) -> &McpRules {
        &self.config_mcp_rules
    }

    pub(crate) fn auth_path(&self) -> &Path {
        &self.auth_path
    }

    /// Re-reads and validates `miso.toml`, the models.dev names in the cache and the configured
    /// Mode prompts without publishing them, so a caller can prepare every root before
    /// committing. A failure changes nothing.
    pub(crate) async fn load_reload(self: &Arc<Self>) -> Result<LoadedReload, String> {
        let host = Arc::clone(self);
        tokio::task::spawn_blocking(move || host.load_reload_blocking())
            .await
            .map_err(|error| error.to_string())?
    }

    fn load_reload_blocking(&self) -> Result<LoadedReload, String> {
        let path = self.config_state().path.to_path_buf();
        let model_names = crate::model_catalog::fetch::read_model_names();
        let loaded =
            Config::load_with_state_from(&path, &model_names).map_err(|error| error.to_string())?;
        for warning in &loaded.warnings {
            tracing::warn!("{warning}");
        }
        let modes = loaded
            .config
            .load_prompt_mode_registry(&path)
            .map_err(|error| error.to_string())?;
        Ok(LoadedReload {
            loaded,
            modes,
            model_names,
        })
    }

    /// Publishes a reloaded config, Provider Table and Mode registry to every root and future
    /// root, and says which providers' definitions changed.
    pub(crate) fn commit_reload(
        &self,
        reload: LoadedReload,
    ) -> (Arc<ConfigState>, Vec<ProviderId>) {
        let LoadedReload {
            loaded,
            modes,
            model_names,
        } = reload;
        let path = self.config_state().path.to_path_buf();
        let log_filter = crate::config::effective_log_filter(&loaded.config.log_level, |key| {
            std::env::var(key).ok()
        })
        .0;
        let changed = self.providers.reload(&loaded.config);
        self.models
            .replace_providers(loaded.config.providers.clone());
        self.config_owner
            .publish_loaded(&path, &loaded, model_names);
        *self
            .prompt_modes
            .write()
            .unwrap_or_else(|poison| poison.into_inner()) = modes;
        (self.reload_log_filter)(&log_filter);
        (self.config_state(), changed)
    }

    /// The catalogs of the Session `context` was resolved for: its skills and agents, the Modes,
    /// the Saved Defaults' permission rules with the read roots expanded from the Session's own
    /// Client Environment, the Model a Session starts with when it stores none, and the Sandbox
    /// its root runs under.
    pub(crate) fn catalogs(
        &self,
        context: &ProjectContext,
        sandbox: &ShellSandbox,
    ) -> crate::protocol::Catalogs {
        let state = self.config_state();
        let read_roots = ReadRoot::resolve_all(&state.saved.read_roots, &context.env)
            .iter()
            .map(|root| root.path().to_path_buf())
            .collect();
        let modes = self.prompt_modes();
        crate::protocol::Catalogs {
            skills: (*context.skills).clone(),
            agents: (*context.agents).clone(),
            modes: modes.entries(),
            mode_diagnostics: modes.diagnostics().to_vec(),
            permissions: crate::agent::shell_permissions::PermissionsOverview::new(
                &state.saved.shell_rules,
                state.path.to_path_buf(),
                read_roots,
            )
            .with_config_mcp(&self.config_mcp_rules),
            model: state.effective_model(),
            sandbox: sandbox_status(sandbox),
        }
    }

    /// The config owner every root follows, for tests that save through it.
    #[cfg(test)]
    pub(crate) fn config_owner(&self) -> &ConfigOwner {
        &self.config_owner
    }

    /// The Providers every root shares; a root resolves its own by name.
    pub(crate) fn providers(&self) -> &ProviderPool {
        &self.providers
    }

    /// Starts a root in the Session `startup` resolved, publishing the shared config on its
    /// first Session. Read roots expand `~` from that Session's Client Environment.
    pub(crate) fn start_root(
        &self,
        startup: Startup,
        settings: CallSettings,
        provider: Arc<ActiveProvider>,
    ) -> io::Result<Root> {
        let (session_store, target, context) = startup.into_parts();
        #[cfg(test)]
        let session_store = match &self.folder {
            Some(folder) => session_store.keeping(folder),
            None => session_store,
        };
        root::start_root(RootSpec {
            session_store,
            session: target.session,
            context,
            settings,
            provider,
            providers: Arc::new(self.providers.clone()),
            config: &self.config_owner,
            config_mcp_rules: self.config_mcp_rules.clone(),
            mcp: self.mcp.clone(),
            prompt_modes: self.prompt_modes(),
            models: self.models.clone(),
            auth_path: &self.auth_path,
        })
    }
}

/// One started root, over the shared Provider pool's providers.
pub(crate) type Root = root::Root<Arc<ActiveProvider>>;

#[cfg(test)]
mod mcp_control_tests;
#[cfg(test)]
mod mcp_follow_tests;
#[cfg(test)]
mod mcp_hold_tests;
#[cfg(test)]
mod mcp_repo_tests;
#[cfg(test)]
mod mcp_tests;
#[cfg(test)]
mod tests;
