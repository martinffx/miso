use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use tokio::task::JoinHandle;

use crate::agent::agent_loop::{LoopConfig, agent_task_with_subagents};
use crate::agent::definitions::AgentCatalog;
use crate::agent::live_session::{LiveSession, LiveSessionError, SessionView};
use crate::agent::protocol::{AgentError, Command};
use crate::agent::shell_permissions::{SessionRuleWriter, ShellPermissions, ShellRules};
use crate::agent::types::{CallSettings, LiveChange};
use crate::agent::workspace_scope::{ReadRoot, WorkspaceScope};
use crate::config::{Config, ConfigState, ToolLimits};
use crate::project::ProjectContext;
use crate::prompt::PromptModeRegistry;
use crate::provider::factory::{ActiveProvider, ProviderPool};
use crate::session_store::SessionStoreError;
use crate::startup::Startup;
use crate::ui::realm::{ModeCatalogEntry, PermissionsOverview, Runtime, StartupSelectionMetadata};
use crate::ui::store::AgentStore;
use crate::ui::theme::UiTheme;

pub struct MisoApp {
    ui: MisoUi,
    agent: MisoAgent,
}

impl MisoApp {
    pub fn new(inputs: MisoAppInputs<'_>) -> io::Result<Self> {
        let MisoAppInputs {
            theme,
            provider,
            initial_settings,
            startup,
            config,
            prompt_modes,
            auth_path,
            config_path,
            config_state,
        } = inputs;
        let context = startup.context().clone();
        let read_roots = ReadRoot::resolve_all(&config.permissions.read_roots);
        let config_shell_rules =
            crate::agent::shell_permissions::ShellRules::lenient(config.permissions.shell.clone());
        let current_theme = if config.theme.trim().is_empty() {
            "default".to_string()
        } else {
            config.theme.clone()
        };

        let mode_entries = prompt_modes
            .modes()
            .iter()
            .map(|mode| ModeCatalogEntry::new(mode.id(), mode.label()))
            .collect();
        Ok(Self {
            ui: MisoUi {
                theme,
                catalog: context.agents.clone(),
                selection_metadata: StartupSelectionMetadata {
                    skills: context.skills.clone(),
                    provider_profile: config.model.provider().to_string(),
                    current_model: crate::ui::realm::slash::catalog::picker_model_name(
                        &config.model,
                    ),
                    current_theme,
                    current_working_directory: context
                        .origin
                        .workspace_root()
                        .display()
                        .to_string(),
                    modes: mode_entries,
                    current_mode: config.mode.clone(),
                    file_reference_git_timeout_ms: config.file_reference_git_timeout_ms,
                    permissions: PermissionsOverview {
                        defaults: crate::agent::shell_permissions::default_rules(),
                        config: config_shell_rules.iter().cloned().collect(),
                        config_path,
                        read_roots: read_roots
                            .iter()
                            .map(|root| root.path().to_path_buf())
                            .collect(),
                    },
                },
            },
            agent: MisoAgent::new(
                provider,
                initial_settings,
                startup,
                prompt_modes,
                config.mode.clone(),
                config.tools.limits.clone(),
                config_shell_rules,
                read_roots.clone(),
                config.model.provider().to_string(),
                auth_path,
                config.agents.max_concurrent,
                config_state,
            )?,
        })
    }

    pub async fn run(self) -> io::Result<()> {
        let (agent_cmd_tx, agent_cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let shutdown_tx = agent_cmd_tx.clone();
        let quit = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let signals = shutdown_on_signals(shutdown_tx.clone(), quit.clone(), hard_exit)?;

        let (view, agent_handle) = self.agent.spawn(agent_cmd_rx);
        let ui_result = self.ui.run(AgentStore::new(view, agent_cmd_tx), quit).await;

        let _ = shutdown_tx.send(Command::Shutdown);
        match finish_agent(signals, agent_handle).await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                tracing::error!(error = %err, "agent task failed");
                if ui_result.is_ok() {
                    return Err(io::Error::other(format!("agent task failed: {err}")));
                }
            }
            Err(err) if !err.is_cancelled() => {
                tracing::error!(error = %err, "agent task failed");
                if ui_result.is_ok() {
                    return Err(io::Error::other(format!("agent task failed: {err}")));
                }
            }
            Err(_) => {}
        }

        ui_result
    }
}

pub struct MisoAppInputs<'a> {
    pub theme: UiTheme,
    pub provider: ActiveProvider,
    pub initial_settings: CallSettings,
    pub startup: Startup,
    pub config: &'a Config,
    pub prompt_modes: PromptModeRegistry,
    pub auth_path: PathBuf,
    /// The `miso.toml` the config was read from, shown beside the Config permission rules.
    pub config_path: PathBuf,
    /// The Saved Defaults and Env Locks the root Session publishes.
    pub config_state: ConfigState,
}

pub struct MisoUi {
    theme: UiTheme,
    catalog: Arc<AgentCatalog>,
    selection_metadata: StartupSelectionMetadata,
}

impl MisoUi {
    pub async fn run(
        self,
        agent: AgentStore,
        quit: Arc<std::sync::atomic::AtomicBool>,
    ) -> io::Result<()> {
        let theme = self.theme;
        let selection_metadata = self.selection_metadata;
        let catalog = self.catalog;
        tokio::task::spawn_blocking(move || {
            let mut runtime = Runtime::new_with_io(agent, theme, selection_metadata)?;
            runtime.set_agent_catalog(catalog);
            runtime.set_external_quit(quit);
            runtime.run()
        })
        .await
        .map_err(|err| io::Error::other(err.to_string()))?
    }
}

pub struct MisoAgent {
    provider: ActiveProvider,
    initial_settings: CallSettings,
    live_session: LiveSession,
    /// What the UI reads: the Session `live_session` publishes.
    view: SessionView,
    prompt_modes: PromptModeRegistry,
    initial_mode_id: String,
    /// The Workspace Root, Instruction Set, Skill Catalog and Agent Catalog the Session runs in.
    context: Arc<ProjectContext>,
    tool_limits: ToolLimits,
    /// Read handle on Default, Config and Session shell rules; cloned into the shell tool.
    shell_permissions: ShellPermissions,
    /// Read-only workspaces from config; the `read` tool may open files there.
    read_roots: Vec<ReadRoot>,
    /// The only write access to the Session rules; held by the root loop.
    rule_writer: SessionRuleWriter,
    provider_identity: String,
    auth_path: PathBuf,
    max_children: usize,
}

impl MisoAgent {
    #[expect(
        clippy::too_many_arguments,
        reason = "Agent startup dependencies are explicit and constructing a second inputs struct adds no domain value."
    )]
    pub fn new(
        provider: ActiveProvider,
        initial_settings: CallSettings,
        startup: Startup,
        prompt_modes: PromptModeRegistry,
        initial_mode_id: String,
        tool_limits: ToolLimits,
        config_shell_rules: ShellRules,
        read_roots: Vec<ReadRoot>,
        provider_identity: String,
        auth_path: PathBuf,
        max_children: usize,
        config_state: ConfigState,
    ) -> io::Result<Self> {
        let (session_store, target, context) = startup.into_parts();
        let (mut live_session, view) =
            LiveSession::start(session_store, target.session).map_err(map_live_session_error)?;
        // The Session the loop starts from: its settings (the model is set before the log's
        // `Created`) and the loaded config, committed once before any view is read.
        let mut initial = live_session.draft();
        initial.replace_settings(initial_settings.clone());
        initial.emit(LiveChange::Config(Arc::new(config_state)));
        live_session
            .commit(initial)
            .map_err(|error| map_live_session_error(error.into()))?;
        let (shell_permissions, rule_writer) = ShellPermissions::new(
            config_shell_rules,
            live_session.session().shell_rules().clone(),
            WorkspaceScope::new(context.origin.workspace_root().to_path_buf())
                .with_read_roots(&read_roots),
        );
        Ok(Self {
            provider,
            initial_settings,
            live_session,
            view,
            prompt_modes,
            initial_mode_id,
            context,
            tool_limits,
            shell_permissions,
            read_roots,
            rule_writer,
            provider_identity,
            auth_path,
            max_children,
        })
    }

    /// The tools the Agent loop runs, scoped to the Session's Workspace Root and Client Environment.
    fn tool_registry(&self) -> Result<crate::tool::ToolRegistry, AgentError> {
        crate::agent::tools::runtime_tools(
            self.context.origin.workspace_root().to_path_buf(),
            self.context.env.shell(),
            self.context.env.clone(),
            &self.tool_limits,
            self.context.skills.clone(),
            &self.read_roots,
            self.shell_permissions.clone(),
        )
    }

    /// Starts the Agent loop and hands back what the UI reads. The Agent keeps no view of its
    /// own: it exits once the UI drops this one.
    fn spawn(
        self,
        command_rx: tokio::sync::mpsc::UnboundedReceiver<Command>,
    ) -> (SessionView, JoinHandle<Result<(), AgentError>>) {
        let registry = self.tool_registry();
        let view = self.view;
        let handle = tokio::spawn(async move {
            let registry = registry?;
            let provider = Arc::new(self.provider);
            let providers = ProviderPool::new(
                &self.provider_identity,
                provider.clone(),
                self.auth_path.clone(),
            );
            let config = LoopConfig {
                settings: self.initial_settings,
                prompt_modes: self.prompt_modes,
                mode_id: self.initial_mode_id,
                instructions: self.context.instructions.clone(),
                limits: self.tool_limits,
                skills: self.context.skills.clone(),
                ..LoopConfig::new(command_rx, provider, self.live_session, Arc::new(registry))
            };
            agent_task_with_subagents(
                config,
                providers,
                self.auth_path,
                self.context.agents.clone(),
                self.max_children,
                self.shell_permissions,
                self.rule_writer,
            )
            .await
        });
        (view, handle)
    }
}

/// Turns SIGHUP (terminal closed) and SIGTERM into `Command::Shutdown`, so each loop saves its
/// last published Session and exits, and tells the UI to quit even with an unsent draft. A second
/// signal means the shutdown is stuck: `hard_exit` runs. The handlers are registered before this
/// returns, so a signal that arrives right after cannot take the default action.
#[cfg(unix)]
fn shutdown_on_signals(
    commands: tokio::sync::mpsc::UnboundedSender<Command>,
    quit: Arc<std::sync::atomic::AtomicBool>,
    hard_exit: impl FnOnce() + Send + 'static,
) -> io::Result<JoinHandle<()>> {
    use tokio::signal::unix::{SignalKind, signal};
    let mut hangup = signal(SignalKind::hangup())?;
    let mut terminate = signal(SignalKind::terminate())?;
    Ok(tokio::spawn(async move {
        tokio::select! {
            _ = hangup.recv() => {}
            _ = terminate.recv() => {}
        }
        let _ = commands.send(Command::Shutdown);
        quit.store(true, std::sync::atomic::Ordering::SeqCst);
        // The handlers stay installed, so a second signal arrives here instead of killing us.
        tokio::select! {
            _ = hangup.recv() => {}
            _ = terminate.recv() => {}
        }
        hard_exit();
    }))
}

#[cfg(not(unix))]
fn shutdown_on_signals(
    _commands: tokio::sync::mpsc::UnboundedSender<Command>,
    _quit: Arc<std::sync::atomic::AtomicBool>,
    _hard_exit: impl FnOnce() + Send + 'static,
) -> io::Result<JoinHandle<()>> {
    Ok(tokio::spawn(async {}))
}

/// Waits for the Agent to finish shutting down. The signal forwarder stays alive meanwhile, so a
/// second SIGTERM/SIGHUP still reaches `hard_exit` while a hung Agent is awaited; tokio never
/// restores default signal handling, so aborting the forwarder earlier would swallow it.
async fn finish_agent<T>(
    signals: JoinHandle<()>,
    agent: impl std::future::Future<Output = T>,
) -> T {
    let result = agent.await;
    signals.abort();
    result
}

/// How long `hard_exit` waits for the terminal to be given back before leaving anyway.
const HARD_EXIT_RESTORE_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(100);

/// Leaves at once, after giving the terminal back.
fn hard_exit() {
    hard_exit_with(
        || {
            let _ = crate::ui::realm::restore_terminal_modes(true, true);
        },
        HARD_EXIT_RESTORE_TIMEOUT,
        || std::process::exit(1),
    );
}

/// Runs `restore` on its own thread and exits after it finishes or `timeout`, whichever comes
/// first: restoring takes std's stdout lock, which a UI thread stuck in a write may never release.
fn hard_exit_with(
    restore: impl FnOnce() + Send + 'static,
    timeout: std::time::Duration,
    exit: impl FnOnce(),
) {
    let (done, finished) = std::sync::mpsc::channel();
    // If the thread cannot be created there is nothing to wait for; exit anyway.
    if std::thread::Builder::new()
        .spawn(move || {
            restore();
            let _ = done.send(());
        })
        .is_ok()
    {
        let _ = finished.recv_timeout(timeout);
    }
    exit();
}

pub fn map_live_session_error(err: LiveSessionError) -> io::Error {
    match err {
        LiveSessionError::Store(store_err) => map_session_store_error(store_err),
        LiveSessionError::NoStoredSessionForWorkspaceRoot { .. } => {
            io::Error::new(io::ErrorKind::NotFound, err.to_string())
        }
        LiveSessionError::Locked { .. } => {
            io::Error::new(io::ErrorKind::ResourceBusy, err.to_string())
        }
    }
}

fn map_session_store_error(err: SessionStoreError) -> io::Error {
    match err {
        SessionStoreError::Io(err) => err,
        SessionStoreError::NotFound { .. } => io::Error::new(io::ErrorKind::NotFound, err),
        SessionStoreError::Parse(_)
        | SessionStoreError::Validation(_)
        | SessionStoreError::UnsupportedFormat { .. }
        | SessionStoreError::OnlyUnsupportedSessions { .. } => {
            io::Error::new(io::ErrorKind::InvalidData, err)
        }
    }
}

#[cfg(test)]
mod tests;
