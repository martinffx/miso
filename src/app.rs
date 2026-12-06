use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tokio::task::JoinHandle;

use crate::agent::definitions::AgentCatalog;
use crate::agent::protocol::Command;
use crate::agent::types::CallSettings;
use crate::config::{Config, ConfigState};
use crate::daemon::host::{Host, HostInputs, Root};
use crate::prompt::PromptModeRegistry;
use crate::provider::factory::ActiveProvider;
use crate::skills::SkillCatalog;
use crate::startup::Startup;
use crate::ui::realm::{ModeCatalogEntry, PermissionsOverview, Runtime, StartupSelectionMetadata};
use crate::ui::store::AgentStore;
use crate::ui::theme::UiTheme;

pub struct MisoApp {
    ui: MisoUi,
    agent: Root,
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
        let modes = mode_entries(&prompt_modes);
        let provider = Arc::new(provider);
        let host = Host::new(HostInputs {
            config,
            prompt_modes,
            auth_path,
            config_state,
            provider: provider.clone(),
        });
        let agent = host.start_root(startup, initial_settings, provider)?;
        let read_roots = agent
            .read_roots
            .iter()
            .map(|root| root.path().to_path_buf())
            .collect();

        Ok(Self {
            ui: MisoUi::new(
                theme,
                context.agents.clone(),
                selection_metadata(
                    config,
                    modes,
                    context.skills.clone(),
                    context.origin.workspace_root(),
                    config_path,
                    read_roots,
                ),
            ),
            agent,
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

/// The Modes the UI lists, by id and label.
fn mode_entries(prompt_modes: &PromptModeRegistry) -> Vec<ModeCatalogEntry> {
    prompt_modes
        .modes()
        .iter()
        .map(|mode| ModeCatalogEntry::new(mode.id(), mode.label()))
        .collect()
}

/// What the UI shows at startup, from `config` and from what the Session resolved: the Skill
/// Catalog, the Workspace Root and the read roots. Both builds make it here.
fn selection_metadata(
    config: &Config,
    modes: Vec<ModeCatalogEntry>,
    skills: Arc<SkillCatalog>,
    workspace_root: &Path,
    config_path: PathBuf,
    read_roots: Vec<PathBuf>,
) -> StartupSelectionMetadata {
    let current_theme = if config.theme.trim().is_empty() {
        "default".to_string()
    } else {
        config.theme.clone()
    };
    StartupSelectionMetadata {
        skills,
        provider_profile: config.model.provider().to_string(),
        current_model: crate::ui::realm::slash::catalog::picker_model_name(&config.model),
        current_theme,
        current_working_directory: workspace_root.display().to_string(),
        modes,
        current_mode: config.mode.clone(),
        file_reference_git_timeout_ms: config.file_reference_git_timeout_ms,
        permissions: PermissionsOverview {
            defaults: crate::agent::shell_permissions::default_rules(),
            config: crate::agent::shell_permissions::ShellRules::lenient(
                config.permissions.shell.clone(),
            )
            .iter()
            .cloned()
            .collect(),
            config_path,
            read_roots,
        },
    }
}

impl MisoUi {
    /// The UI for a run: the theme, the Agent Catalog the Picker lists and what the banner and
    /// panels show.
    fn new(
        theme: UiTheme,
        catalog: Arc<AgentCatalog>,
        selection_metadata: StartupSelectionMetadata,
    ) -> Self {
        Self {
            theme,
            catalog,
            selection_metadata,
        }
    }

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

#[cfg(feature = "daemon")]
pub mod remote;
#[cfg(test)]
mod tests;
