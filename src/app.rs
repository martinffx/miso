use std::io;
use std::path::Path;
use std::sync::Arc;

use ratatui::text::Line;
use tokio::task::JoinHandle;

use crate::agent::definitions::AgentCatalog;
use crate::config::{Config, ModelNames};
use crate::prompt::ModeCatalogEntry;
use crate::protocol::SandboxStatus;
use crate::skills::SkillCatalog;
use crate::ui::components::exit_summary::ResumableSession;
use crate::ui::components::theme::UiTheme;
use crate::ui::realm::{LoadWarning, PermissionsOverview, Runtime, StartupSelectionMetadata};
use crate::ui::store::AgentStore;
use crate::ui::store::ui::DisplayMode;

/// What there is to print once the terminal is restored, in this order.
pub(crate) struct AtQuit {
    /// The rows of the transcript, when `flush_on_exit` asks for them.
    pub(crate) transcript: Vec<Line<'static>>,
    /// The root Session that can be resumed.
    pub(crate) session: Option<ResumableSession>,
}

/// The UI for a run: the theme, the Agent Catalog the Picker lists and what the banner and panels
/// show.
pub struct MisoUi {
    theme: UiTheme,
    catalog: Arc<AgentCatalog>,
    selection_metadata: StartupSelectionMetadata,
}

/// What the UI shows at startup, from `config` and from what the Session resolved: the Modes, the
/// Skill Catalog, the Workspace Root and the permission overview.
#[expect(
    clippy::too_many_arguments,
    reason = "the arguments are the startup inputs it hands on to the UI"
)]
fn selection_metadata(
    config: &Config,
    modes: Vec<ModeCatalogEntry>,
    skills: Arc<SkillCatalog>,
    model_names: &ModelNames,
    workspace_root: &Path,
    permissions: PermissionsOverview,
    load_warnings: Vec<LoadWarning>,
    sandbox: SandboxStatus,
) -> StartupSelectionMetadata {
    let current_theme = if config.theme.trim().is_empty() {
        "default".to_string()
    } else {
        config.theme.clone()
    };
    StartupSelectionMetadata {
        display_mode: if config.fullscreen {
            DisplayMode::Fullscreen
        } else {
            DisplayMode::Scrollback
        },
        skills,
        provider_table: config.providers.clone(),
        model_names: model_names.clone(),
        provider_profile: config.model.provider().to_string(),
        current_model: crate::ui::realm::slash::catalog::picker_model_name(&config.model),
        current_theme,
        current_working_directory: workspace_root.display().to_string(),
        modes,
        current_mode: config.mode.clone(),
        permissions,
        load_warnings,
        sandbox,
        spinner_verbs: config.spinner_verbs.clone(),
        keymap: Arc::new(config.keymap.clone()),
        // The key the Daemon saves Directory Trust under; the caller sets `home`.
        workspace_root: workspace_root
            .canonicalize()
            .unwrap_or_else(|_| workspace_root.to_path_buf()),
        home: None,
    }
}

impl MisoUi {
    /// Runs the UI until the user quits, then says what there is to print.
    pub(crate) async fn run(
        self,
        agent: AgentStore,
        quit: Arc<std::sync::atomic::AtomicBool>,
    ) -> io::Result<AtQuit> {
        let theme = self.theme;
        let selection_metadata = self.selection_metadata;
        let catalog = self.catalog;
        let mode = selection_metadata.display_mode;
        tokio::task::spawn_blocking(move || {
            let mut runtime = Runtime::new_with_io(agent, theme, selection_metadata)?;
            runtime.set_agent_catalog(catalog);
            runtime.set_external_quit(quit);
            runtime.run()?;
            Ok(AtQuit {
                transcript: runtime.exit_transcript(),
                session: runtime.resumable_session(),
            })
        })
        .await
        .map_err(|error| ui_stopped(&error, mode))?
    }
}

/// Why the UI's task did not finish.
fn ui_stopped(error: &tokio::task::JoinError, mode: DisplayMode) -> io::Error {
    // Fullscreen Mode has reported the panic itself; the task's error would say it again.
    if error.is_panic() && mode == DisplayMode::Fullscreen {
        io::Error::other("the UI stopped on a panic")
    } else {
        io::Error::other(error.to_string())
    }
}

/// Turns SIGHUP (terminal closed) and SIGTERM into a quit for the UI, even with an unsent draft;
/// the Session stays in the Daemon. A second
/// signal means the shutdown is stuck: `hard_exit` runs. The handlers are registered before this
/// returns, so a signal that arrives right after cannot take the default action.
#[cfg(unix)]
fn shutdown_on_signals(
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
    _quit: Arc<std::sync::atomic::AtomicBool>,
    _hard_exit: impl FnOnce() + Send + 'static,
) -> io::Result<JoinHandle<()>> {
    Ok(tokio::spawn(async {}))
}

/// How long `hard_exit` waits for the terminal to be given back before leaving anyway.
const HARD_EXIT_RESTORE_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(100);

/// Leaves at once, after giving the terminal back.
fn hard_exit(mode: DisplayMode) {
    hard_exit_with(
        move || {
            crate::ui::realm::clear_if_herdr();
            let _ = crate::ui::realm::restore_terminal_modes(mode);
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

mod exit_flush;
pub mod remote;
#[cfg(test)]
mod tests;
