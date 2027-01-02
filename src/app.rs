use std::io;
use std::path::Path;
use std::sync::Arc;

use tokio::task::JoinHandle;

use miso_client::SandboxStatus;
use miso_core::config::ThemeName;
use miso_core::config::{Config, ModelNames};
use miso_core::definitions::AgentCatalog;
use miso_core::frecency::Picks;
use miso_core::prompt::ModeCatalogEntry;
use miso_core::recent_models::RecentModels;
use miso_core::shell_permissions::PermissionsOverview;
use miso_core::skills::SkillCatalog;
use miso_ui::{AtQuit, LoadWarning, Options, PickStores, Relaunch, StartupSelectionMetadata};
use miso_ui_store::AgentStore;

/// The UI for a run: the theme, the Agent Catalog the Picker lists and what the banner and panels
/// show.
pub struct MisoUi {
    theme: ThemeName,
    catalog: Arc<AgentCatalog>,
    selection_metadata: StartupSelectionMetadata,
    /// What lets the UI replace itself with another build; set where it really runs.
    relaunch: Option<Relaunch>,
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
        verbosity: config.verbosity,
        cursor: config.cursor,
        skills,
        provider_table: config.providers.clone(),
        model_names: model_names.clone(),
        recent_models: None,
        picks: None,
        provider_profile: config.model.provider().to_string(),
        current_model: miso_ui::picker_model_name(&config.model),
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
        print: miso_ui::Print,
    ) -> io::Result<AtQuit> {
        let theme = self.theme;
        // Set here, where the UI really runs, so no test reads or writes the user's picks.
        let mut selection_metadata = self.selection_metadata;
        selection_metadata.recent_models = Some(RecentModels::in_state_dir());
        selection_metadata.picks = Some(PickStores {
            commands: Picks::in_state_dir("command-picks.json"),
            files: Picks::in_state_dir("file-picks.json"),
        });
        let catalog = self.catalog;
        let options = Options {
            theme,
            selection_metadata,
            catalog,
            quit,
            print,
            relaunch: self.relaunch,
        };
        tokio::task::spawn_blocking(move || miso_ui::run(agent, options))
            .await
            .map_err(|error| ui_stopped(&error))?
    }
}

/// Why the UI's task did not finish.
fn ui_stopped(error: &tokio::task::JoinError) -> io::Error {
    // The panic hook has reported the panic itself; the task's error would say it again.
    if error.is_panic() {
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
fn hard_exit() {
    hard_exit_with(
        || {
            miso_ui::clear_if_herdr();
            let _ = miso_ui::restore_terminal_modes();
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
