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

use tokio::task::JoinHandle;

use crate::agent::agent_loop::RootClose;
use crate::agent::agent_loop::{
    LoopConfig, LoopWiring, agent_task_with_subagents, initial_auto_approval,
};
use crate::agent::config_owner::{ConfigFollow, ConfigOwner};
use crate::agent::live_session::{LiveSession, StartupSession};
use crate::agent::mcp_permissions::McpRules;
use crate::agent::protocol::{AgentError, Command};
use crate::agent::shell_permissions::{SessionRuleWriter, ShellPermissions, ShellRules};
use crate::agent::tools::sandbox::launch::ShellSandbox;
use crate::agent::tools::sandbox::plan::Availability;
use crate::agent::tools::sandbox::probe;
use crate::agent::types::{CallSettings, LiveChange};
use crate::agent::workspace_scope::{ReadRoot, WorkspaceScope};
use crate::config::{
    Config, ConfigState, DirectoryTrust, LoadedConfig, McpConfig, ModelNames,
    ProjectServersSummary, ProviderId, SandboxMode, ToolLimits, TrustStanding, home_of,
    load_project_servers,
};
use crate::model_catalog::ModelCatalog;
use crate::project::ProjectContext;
use crate::prompt::PromptModeRegistry;
use crate::protocol::{SandboxBackend, SandboxStatus};
use crate::provider::factory::{ActiveProvider, ProviderPool};
use crate::provider::trait_def::Provider;
use crate::provider::types::ProviderError;
use crate::startup::{Startup, map_live_session_error};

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
}

/// What a Client is told about the Sandbox of a daemon running `mode`. `availability` is what the
/// probe found so far, read only when the mode asks for a Sandbox. `None` means no root has
/// probed yet, so every live root runs as in `off`; `catalogs` runs on the async runtime and
/// must not probe.
fn sandbox_status(
    mode: SandboxMode,
    availability: impl FnOnce() -> Option<Availability>,
) -> SandboxStatus {
    if mode == SandboxMode::Off {
        return SandboxStatus::Off;
    }
    let backend = match availability() {
        None => return SandboxStatus::Off,
        Some(Availability::Seatbelt) => SandboxBackend::Seatbelt,
        Some(Availability::Bubblewrap(_)) => SandboxBackend::Bubblewrap,
        Some(Availability::Unavailable(reason)) => return SandboxStatus::Unavailable(reason),
    };
    match mode {
        SandboxMode::Prompt => SandboxStatus::Prompt(backend),
        SandboxMode::On | SandboxMode::Off => SandboxStatus::On(backend),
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
        } = inputs;
        let _ = config;
        Self {
            providers,
            prompt_modes: Arc::new(RwLock::new(prompt_modes)),
            auth_path,
            config_owner: ConfigOwner::new(config_state, config.providers.clone(), model_names),
            models,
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
        crate::logging::reload_filter(&log_filter);
        (self.config_state(), changed)
    }

    /// The catalogs of the Session `context` was resolved for: its skills and agents, the Modes,
    /// the Saved Defaults' permission rules with the read roots expanded from the Session's own
    /// Client Environment, and the Model a Session starts with when it stores none.
    pub(crate) fn catalogs(&self, context: &ProjectContext) -> crate::protocol::Catalogs {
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
            sandbox: sandbox_status(state.saved.sandbox_mode, probe::cached_availability),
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
        let mut live_session =
            LiveSession::start(session_store, target.session).map_err(map_live_session_error)?;
        let mut config = self.config_owner.follow();
        // The Session the loop starts from: its settings (the model is set before the log's
        // `Created`) and the shared config, committed once before the first Client can attach.
        let mut initial = live_session.draft();
        initial.replace_settings(settings.clone());
        let config_state = config.current();
        if target.session == StartupSession::New {
            let (auto_approval, error) =
                initial_auto_approval(&config_state.saved, &self.providers);
            if let Some(error) = error {
                initial.emit(LiveChange::Error(Some(error)));
            }
            let _ = initial.apply_decider(|s| s.set_auto_approval(auto_approval));
        }
        if let Some(reason) = provider.unavailable() {
            let reason = ProviderError::Credential(reason.into());
            initial.emit(LiveChange::Error(Some(reason.into())));
        }
        initial.emit(LiveChange::Config(config_state.clone()));
        live_session
            .commit(initial)
            .map_err(|error| map_live_session_error(error.into()))?;
        let saved = &config_state.saved;
        let read_roots = ReadRoot::resolve_all(&saved.read_roots, &context.env);
        let (shell_permissions, rule_writer) = ShellPermissions::new(
            ShellRules::lenient(saved.shell_rules.clone()),
            live_session.session().shell_rules().clone(),
            WorkspaceScope::new(context.origin.workspace_root().to_path_buf())
                .with_read_roots(&read_roots),
        );
        let shell_permissions = shell_permissions.with_config_mcp(self.config_mcp_rules.clone());
        let workspace_root = context.origin.workspace_root();
        let root_path = workspace_root
            .canonicalize()
            .unwrap_or_else(|_| workspace_root.to_path_buf());
        let standing = TrustStanding::of(
            &root_path,
            home_of(&context.env).as_deref(),
            &saved.projects,
        );
        let trust = standing.effective();
        let project_servers =
            load_project_servers(&root_path, &standing, &saved.project_servers, &self.mcp);
        let shell_sandbox = Arc::new(probe::shell_sandbox(
            saved.sandbox_mode,
            context.origin.workspace_root(),
            &context.env,
            &self.auth_path,
            &crate::fs_private::runtime_dir(),
            trust,
        )?);
        Ok(Root {
            provider,
            providers: self.providers.clone(),
            initial_settings: settings,
            live_session,
            prompt_modes: self.prompt_modes(),
            initial_mode_id: saved.mode.clone(),
            context,
            tool_limits: saved.tool_limits.clone(),
            shell_permissions,
            shell_sandbox,
            read_roots,
            rule_writer,
            auth_path: self.auth_path.clone(),
            max_children: saved.max_concurrent_agents.get(),
            config,
            models: self.models.clone(),
            mcp: project_servers.mcp,
            project_servers_summary: project_servers.summary,
            close: None,
        })
    }
}

/// One started root: its Live Session and everything its Agent loop needs, ready to `spawn`.
pub(crate) struct Root {
    provider: Arc<ActiveProvider>,
    providers: ProviderPool,
    initial_settings: CallSettings,
    pub(crate) live_session: LiveSession,
    prompt_modes: PromptModeRegistry,
    initial_mode_id: String,
    /// The Workspace Root, Instruction Set, Skill Catalog and Agent Catalog the Session runs in.
    pub(crate) context: Arc<ProjectContext>,
    tool_limits: ToolLimits,
    /// Read handle on Default, Config and Session shell rules; cloned into the shell tool.
    shell_permissions: ShellPermissions,
    /// The Sandbox every Shell Call of this Session (children included) runs under.
    shell_sandbox: Arc<ShellSandbox>,
    /// Read-only workspaces from config; the `read` tool may open files there.
    pub(crate) read_roots: Vec<ReadRoot>,
    /// The only write access to the Session rules; held by the root loop.
    rule_writer: SessionRuleWriter,
    auth_path: PathBuf,
    max_children: usize,
    config: ConfigFollow,
    models: ModelCatalog,
    /// The MCP servers to start before the loop does.
    mcp: McpConfig,
    /// What the user is to be asked about the root's `.mcp.json`, when the question applies.
    pub(crate) project_servers_summary: Option<ProjectServersSummary>,
    /// How the root's loop closes itself; the daemon's registry sets it; a root spawned
    /// outside the registry (host tests) has none.
    pub(crate) close: Option<RootClose>,
}

impl Root {
    /// The tools the Agent loop runs, scoped to the Session's Workspace Root and Client Environment.
    fn tool_registry(&self) -> Result<crate::tool::ToolRegistry, AgentError> {
        crate::agent::tools::runtime_tools(
            self.context.origin.workspace_root().to_path_buf(),
            self.context.env.shell(),
            self.context.env.clone(),
            &self.tool_limits,
            self.context.skills.clone(),
            &self.read_roots,
            crate::agent::tools::ShellGate {
                permissions: self.shell_permissions.clone(),
                sandbox: Arc::clone(&self.shell_sandbox),
            },
        )
    }

    /// Whether Miso may run its own `git` in this root: not while a Sandbox is active and the
    /// Workspace Root is not trusted, as a repo planted there could run its own hooks.
    pub(crate) fn git_allowed(&self) -> bool {
        !matches!(
            self.shell_sandbox.active_trust(),
            Some(DirectoryTrust::Untrusted)
        )
    }

    /// Starts the Agent loop and hands back its task. The task first connects the root's MCP
    /// servers: commands sent meanwhile wait in the channel, and the servers end with the task.
    pub(crate) fn spawn(
        mut self,
        command_rx: tokio::sync::mpsc::UnboundedReceiver<Command>,
    ) -> JoinHandle<Result<(), AgentError>> {
        let registry = self.tool_registry();
        if let Some(summary) = &self.project_servers_summary {
            tracing::info!(
                servers = summary.servers.len(),
                "a `.mcp.json` waits for the user's answer, so none of its servers start"
            );
        }
        tokio::spawn(async move {
            let mut registry = registry?;
            let live_session = &mut self.live_session;
            let _connections = mcp::start(
                &self.mcp,
                self.context.origin.workspace_root(),
                &self.context.env,
                &self.shell_permissions,
                &mut registry,
                |state| {
                    live_session.change(|draft| draft.emit(LiveChange::Mcp(Arc::new(state))));
                },
            )
            .await;
            let mut wiring = LoopWiring::default();
            wiring.config = Some(self.config);
            wiring.models = self.models;
            wiring.env = self.context.env.clone();
            {
                wiring.close = self.close;
            }
            let config = LoopConfig {
                settings: self.initial_settings,
                prompt_modes: self.prompt_modes,
                mode_id: self.initial_mode_id,
                instructions: self.context.instructions.clone(),
                limits: self.tool_limits,
                skills: self.context.skills.clone(),
                wiring,
                ..LoopConfig::new(
                    command_rx,
                    self.provider,
                    self.live_session,
                    Arc::new(registry),
                )
            };
            agent_task_with_subagents(
                config,
                self.providers,
                self.auth_path,
                self.context.agents.clone(),
                self.max_children,
                self.shell_permissions,
                self.rule_writer,
            )
            .await
        })
    }
}

mod mcp;
#[cfg(test)]
mod mcp_tests;
#[cfg(test)]
mod tests;
