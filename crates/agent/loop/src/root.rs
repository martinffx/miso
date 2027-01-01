//! The one way to start a root: its spec in, a `Root` handle out, whose `spawn` runs the loop.

use std::io;
use std::path::Path;
use std::sync::Arc;

use miso_core::providers::{SessionDriver, SharedProviders};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::agent_loop::{
    LoopConfig, LoopWiring, RootClose, RootServers, agent_task_with_subagents,
    initial_auto_approval,
};
use crate::command::Command;
use crate::config_owner::{ConfigFollow, ConfigOwner};
use miso_core::config::{McpConfig, ToolLimits};
use miso_core::mcp_permissions::McpRules;
use miso_core::model_catalog::ModelCatalog;
use miso_core::project::ProjectContext;
use miso_core::prompt::PromptModeRegistry;
use miso_core::protocol::AgentError;
use miso_core::provider::trait_def::Provider;
use miso_core::provider::types::ProviderError;
use miso_core::shell_permissions::{SessionRuleWriter, ShellPermissions, ShellRules};
use miso_core::types::{CallSettings, LiveChange};
use miso_core::workspace_scope::{ReadRoot, WorkspaceScope};
use miso_session::SessionStore;
use miso_session::{LiveSession, StartupSession, map_live_session_error};
use miso_tools::ShellSandbox;

/// What a root is started from: the Session to open, the Project Context it runs in, and what
/// the process shares with every root.
pub struct RootSpec<'a, P> {
    pub session_store: SessionStore,
    pub session: StartupSession,
    /// The Workspace Root, Instruction Set, Skill Catalog and Agent Catalog the Session runs in.
    pub context: Arc<ProjectContext>,
    pub settings: CallSettings,
    pub driver: SessionDriver<P>,
    /// The Providers the root and its Subagents resolve theirs from.
    pub providers: SharedProviders<P>,
    /// The config owner the root saves through and follows.
    pub config: &'a ConfigOwner,
    /// `[permissions] mcp` as the process started with it.
    pub config_mcp_rules: McpRules,
    /// The `[mcp.servers]` of `miso.toml` as the process loaded them.
    pub mcp: McpConfig,
    pub prompt_modes: PromptModeRegistry,
    pub models: ModelCatalog,
    /// The auth store the Sandbox keeps Shell Calls out of.
    pub auth_path: &'a Path,
}

/// Starts a root's Live Session, publishing the shared config on its first Session. Read roots
/// expand `~` from the Session's Client Environment. It blocks.
pub fn start_root<P: Provider + Send + Sync + 'static>(
    spec: RootSpec<'_, P>,
) -> io::Result<Root<P>> {
    let RootSpec {
        session_store,
        session,
        context,
        settings,
        driver,
        providers,
        config,
        config_mcp_rules,
        mcp,
        prompt_modes,
        models,
        auth_path,
    } = spec;
    let mut live_session =
        LiveSession::start(session_store, session).map_err(map_live_session_error)?;
    let mut config = config.follow();
    // The Session the loop starts from: its settings (the model is set before the log's
    // `Created`) and the shared config, committed once before the first Client can attach.
    let mut initial = live_session.draft();
    if matches!(driver, SessionDriver::Acp(Err(_))) {
        // Preserve the stored Model ID while showing the transcript.
        *initial.settings_mut() = settings.clone();
    } else {
        initial.replace_settings(settings.clone());
    }
    let config_state = config.current();
    let saved = &config_state.saved;
    let workspace_root = context.origin.workspace_root();
    let root_path = workspace_root
        .canonicalize()
        .unwrap_or_else(|_| workspace_root.to_path_buf());
    let servers = RootServers::read(mcp, root_path, &context.env, saved);
    let trust = servers.trust().effective();
    // Set on the draft, not emitted: the first Snapshot carries it.
    if let Some(summary) = servers.summary() {
        initial
            .live_mut()
            .set_project_servers(Arc::new(summary.clone()));
    }
    if session == StartupSession::New && matches!(driver, SessionDriver::Native(_)) {
        let (auto_approval, error) = initial_auto_approval(&config_state.saved, &*providers);
        if let Some(error) = error {
            initial.emit(LiveChange::Error(Some(error)));
        }
        let _ = initial.apply_decider(|s| s.set_auto_approval(auto_approval));
    }
    match &driver {
        SessionDriver::Native(provider) => {
            if let Some(reason) = provider.unavailable() {
                let reason = ProviderError::Credential(reason.into());
                initial.emit(LiveChange::Error(Some(reason.into())));
            }
        }
        SessionDriver::Acp(Ok(client)) => {
            let conversation = client.conversation();
            if session == StartupSession::New {
                initial
                    .apply_decider(|s| {
                        s.bind_acp(settings.model.provider(), conversation.session_id.clone())
                    })
                    .map_err(io::Error::other)?;
            } else if !matches!(
                initial.session().runtime(),
                miso_core::types::SessionRuntime::Acp { provider, session_id }
                    if *provider == settings.model.provider() && session_id == &conversation.session_id
            ) {
                return Err(io::Error::other("ACP conversation changed during startup"));
            }
            initial.emit(LiveChange::RuntimeCapabilities(Some(Arc::new(
                conversation.capabilities.clone(),
            ))));
        }
        SessionDriver::Acp(Err(error)) => {
            initial.emit(LiveChange::Error(Some(AgentError::Other(error.clone()))));
        }
    }
    initial.emit(LiveChange::Config(config_state.clone()));
    live_session
        .commit(initial)
        .map_err(|error| map_live_session_error(error.into()))?;
    let read_roots = ReadRoot::resolve_all(&saved.read_roots, &context.env);
    let (shell_permissions, rule_writer) = ShellPermissions::new(
        ShellRules::lenient(saved.shell_rules.clone()),
        live_session.session().shell_rules().clone(),
        WorkspaceScope::new(context.origin.workspace_root().to_path_buf())
            .with_read_roots(&read_roots),
    );
    let shell_permissions = shell_permissions.with_config_mcp(config_mcp_rules);
    let shell_sandbox = Arc::new(miso_tools::shell_sandbox(
        saved.sandbox_mode,
        context.origin.workspace_root(),
        &context.env,
        auth_path,
        &miso_core::fs_private::runtime_dir(),
        trust,
    )?);
    Ok(Root {
        driver,
        providers,
        initial_settings: settings,
        live_session,
        prompt_modes,
        initial_mode_id: saved.mode.clone(),
        context,
        tool_limits: saved.tool_limits.clone(),
        shell_permissions,
        shell_sandbox,
        read_roots,
        rule_writer,
        max_children: saved.max_concurrent_agents.get(),
        config,
        models,
        mcp: servers,
        close: None,
    })
}

/// One started root: its Live Session and everything its Agent loop needs, ready to `spawn`.
pub struct Root<P> {
    driver: SessionDriver<P>,
    providers: SharedProviders<P>,
    initial_settings: CallSettings,
    pub live_session: LiveSession,
    prompt_modes: PromptModeRegistry,
    initial_mode_id: String,
    /// The Workspace Root, Instruction Set, Skill Catalog and Agent Catalog the Session runs in.
    pub context: Arc<ProjectContext>,
    tool_limits: ToolLimits,
    /// Read handle on Default, Config and Session shell rules; cloned into the shell tool.
    shell_permissions: ShellPermissions,
    /// The Sandbox every Shell Call of this Session (children included) runs under.
    pub shell_sandbox: Arc<ShellSandbox>,
    /// Read-only workspaces from config; the `read` tool may open files there.
    pub read_roots: Vec<ReadRoot>,
    /// The only write access to the Session rules; held by the root loop.
    rule_writer: SessionRuleWriter,
    max_children: usize,
    config: ConfigFollow,
    models: ModelCatalog,
    /// The MCP servers the loop connects before it serves commands.
    mcp: RootServers,
    /// How the root's loop closes itself; the daemon's registry sets it; a root spawned
    /// outside the registry (host tests) has none.
    pub close: Option<RootClose>,
}

impl<P: Provider + Send + Sync + 'static> Root<P> {
    /// Test support: the Tool Registry the loop is spawned with.
    #[cfg(any(test, feature = "test-support"))]
    pub fn tool_registry(&self) -> Result<miso_tools::ToolRegistry, AgentError> {
        self.registry()
    }

    /// The tools the Agent loop runs, scoped to the Session's Workspace Root and Client Environment.
    fn registry(&self) -> Result<miso_tools::ToolRegistry, AgentError> {
        miso_tools::runtime_tools(
            self.context.origin.workspace_root().to_path_buf(),
            self.context.env.shell(),
            self.context.env.clone(),
            &self.tool_limits,
            self.context.skills.clone(),
            &self.read_roots,
            miso_tools::ShellGate {
                permissions: self.shell_permissions.clone(),
                sandbox: Arc::clone(&self.shell_sandbox),
            },
        )
    }

    /// Starts the Agent loop and hands back its task. The loop first connects the root's MCP
    /// servers: commands sent meanwhile wait in the channel, and the servers end with the task.
    pub fn spawn(
        self,
        command_rx: mpsc::UnboundedReceiver<Command>,
    ) -> JoinHandle<Result<(), AgentError>> {
        let registry = self.registry();
        let provider = match self.driver {
            SessionDriver::Native(provider) => provider,
            SessionDriver::Acp(client) => {
                return tokio::spawn(crate::agent_loop::acp::run(
                    self.live_session,
                    client,
                    self.context.skills.clone(),
                    self.config,
                    self.providers,
                    command_rx,
                    self.close,
                ));
            }
        };
        tokio::spawn(async move {
            let mut wiring = LoopWiring::default();
            wiring.config = Some(self.config);
            wiring.models = self.models;
            wiring.env = self.context.env.clone();
            wiring.mcp = self.mcp;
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
                ..LoopConfig::new(command_rx, provider, self.live_session, Arc::new(registry?))
            };
            agent_task_with_subagents(
                config,
                self.providers,
                self.context.agents.clone(),
                self.max_children,
                self.shell_permissions,
                self.rule_writer,
            )
            .await
        })
    }
}
