//! Startup: the terminal UI as a Client of the Daemon.
//!
//! `miso`, `miso --continue` and `miso --resume <id>` connect to the Daemon (starting it when it is
//! not running), `open` a root Session from the Client's directory and environment, `attach` for
//! its Snapshot and last turns, and run the UI over an Agent Store that follows the
//! Daemon (`MisoUi`). The Daemon keeps the turn running when this process ends.
//!
//! The banner and panels are built from what `open` answered: the Daemon's catalogs for the
//! Session (its skills, agents, Modes, permission overview and Model, read from the Session's own
//! Workspace Root), with the Client's own theme and settings from its config.
//!
//! A Daemon too old for this build is restarted only if the user says so, asked in the terminal
//! before the UI takes it.
//!
//! `miso --relaunched <file>` takes over from the TUI that wrote the file: it opens that TUI's
//! Session from its directory, and hands the UI its drafts.

use std::io::{self, IsTerminal};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::{MisoUi, exit_flush, hard_exit, selection_metadata, shutdown_on_signals};
use crate::cli::LaunchOptions;
use miso_client::{Attached, Client, ConnectError, DetachedDaemon, Inbound, Seated};
use miso_client::{Catalogs, ClientMessage, OpenParams, OpenStart};
use miso_client::{Standing, Target};
use miso_core::config::ThemeName;
use miso_core::config::{Config, ModelNames, home_of};
use miso_core::fs_private::runtime_dir;
use miso_core::project::ClientEnv;
use miso_core::protocol::AgentError;
use miso_core::session_log::stored_model;
use miso_core::types::LiveChange;
use miso_session::StartupSessionMode;
use miso_ui::exit_summary::{self, ResumableSession};
use miso_ui::{CrashReports, Handover, LoadWarning, Relaunch, Restored};
use miso_ui_store::AgentStore;
use miso_ui_store::agent::remote::{DaemonConnection, Reconnected, Unwritten};
use miso_ui_store::turn::TurnSummary;
use ratatui::text::Line;
use uuid::Uuid;

/// What the daemon-build startup is given.
pub struct ClientInputs<'a> {
    pub theme: ThemeName,
    pub config: &'a Config,
    /// The models.dev model names read at startup.
    pub model_names: &'a ModelNames,
    /// New, Continue or Resume, as the command line chose.
    pub start: StartupSessionMode,
    pub options: LaunchOptions,
    /// The directory `miso` was launched from, canonical.
    pub cwd: PathBuf,
    pub env: ClientEnv,
}

/// The handover file `miso --relaunched` was given, and what it holds: none when it cannot be
/// read.
pub struct TakeOver {
    path: PathBuf,
    handover: Option<Handover>,
}

impl TakeOver {
    pub fn read(path: PathBuf) -> Self {
        let handover = Handover::read(&path);
        Self { path, handover }
    }

    /// The directory a new Session opens in, as the TUI that handed over had it.
    fn cwd(&self) -> Option<PathBuf> {
        self.handover.as_ref()?.cwd.clone()
    }

    /// Makes `inputs` those of the TUI that handed over.
    fn apply_to(&self, inputs: &mut ClientInputs<'_>) {
        let Some(handover) = &self.handover else {
            return;
        };
        inputs.start = handover
            .session
            .map_or(StartupSessionMode::New, StartupSessionMode::Resume);
        if let Some(cwd) = &handover.cwd {
            inputs.cwd = cwd.clone();
        }
        inputs.options.verbosity = Some(handover.verbosity);
        if let Some(theme) = handover.theme {
            inputs.theme = theme;
        }
    }
}

/// Connects to the Daemon, opens the Session and runs the UI until the user quits. When the
/// connection drops and connecting again fails, the UI ends and the reason is printed to stderr
/// once the terminal is back. `exe` is the recorded path of this binary, which a Daemon is
/// started from and a relaunch execs.
pub async fn run(
    inputs: ClientInputs<'_>,
    version: semver::Version,
    exe: PathBuf,
    take_over: Option<TakeOver>,
) -> io::Result<()> {
    let cwd = take_over
        .as_ref()
        .and_then(TakeOver::cwd)
        .unwrap_or_else(|| inputs.cwd.clone());
    // A takeover that ends at the question must not lose where the drafts are.
    let restore = take_over
        .as_ref()
        .map(|take_over| miso_ui::resume_command(&exe, &take_over.path));
    // Connecting is blocking IO, as the Client is: nothing else is running on this runtime yet.
    let (mut app, restored) = ClientApp::connect(
        Target::current(version.clone(), Arc::new(DetachedDaemon(exe.clone()))),
        inputs,
        take_over,
        || ask_to_restart(restore.as_deref()),
    )?;
    app.ui.relaunch = Some(Relaunch {
        ours: version,
        exe,
        dir: runtime_dir(),
        cwd,
        restored,
    });
    app.run().await
}

fn open_asking(
    target: &Target,
    open: &OpenParams,
    agree: impl Fn() -> bool,
) -> Result<Seated<Attached>, ConnectError> {
    let attempt = || Client::open_window(target, open);
    match attempt() {
        Err(ConnectError::DaemonTooOld) if agree() => {
            Client::stop_if_too_old(target)?;
            attempt()
        }
        seated => seated,
    }
}

/// Asks whether to restart the too-old Daemon. No without a terminal to ask in. `restore` is the
/// command that brings back the drafts of the TUI being taken over.
fn ask_to_restart(restore: Option<&str>) -> bool {
    if !(io::stdin().is_terminal() && io::stderr().is_terminal()) {
        return false;
    }
    let drafts = restore.map_or_else(String::new, |command| {
        format!("To get your drafts back if you stop here, run:\n  {command}\n")
    });
    eprint!(
        "The running Miso daemon is too old for this miso.\n\
         Restarting it stops any work it is doing and closes any older miso still open.\n\
         {drafts}Restart it? [y/N] "
    );
    let mut answer = String::new();
    io::stdin().read_line(&mut answer).is_ok() && says_yes(&answer)
}

fn says_yes(answer: &str) -> bool {
    matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

/// A Client of the Daemon with its Session open and its UI ready to run.
pub(crate) struct ClientApp {
    ui: MisoUi,
    store: AgentStore,
    ended: Ended,
}

impl ClientApp {
    /// Connects to `target` (starting the Daemon when none is listening), opens the Session
    /// `inputs.start` names from `inputs.cwd` and `inputs.env`, and attaches to it. A Daemon too
    /// old for this build is stopped first if `agree` says so, which is asked once.
    ///
    /// With `take_over`, connects as the TUI it names, opening a new Session where the one named
    /// is not there, and also answers what the UI is to take over.
    pub(crate) fn connect(
        target: Target,
        mut inputs: ClientInputs<'_>,
        take_over: Option<TakeOver>,
        agree: impl Fn() -> bool,
    ) -> io::Result<(Self, Option<Restored>)> {
        if let Some(take_over) = &take_over {
            take_over.apply_to(&mut inputs);
        }
        let version = target.version.clone();
        let ClientInputs {
            theme,
            config,
            model_names,
            start,
            options: LaunchOptions { yolo, verbosity },
            cwd,
            env,
        } = inputs;
        let mut open = OpenParams {
            start: open_start(start),
            cwd,
            env: env.utf8_vars(),
        };
        let mut replaced = false;
        let Seated {
            client,
            standing,
            daemon_version,
            opened,
            mut snapshot,
        } = match open_asking(&target, &open, &agree) {
            // A drafts handover is no use without a Session to put it in.
            Err(ConnectError::NotFound(_)) if take_over.is_some() => {
                replaced = true;
                open.start = OpenStart::New;
                open_asking(&target, &open, &agree)
            }
            seated => seated,
        }
        .map_err(io::Error::other)?;
        let other_miso = matches!(standing, Standing::Other(_));
        if let Standing::Other(version) = standing {
            // A notice, shown where the Agent's other one-line errors are.
            let off = if yolo {
                "; yolo may be off until then"
            } else {
                ""
            };
            snapshot
                .turns
                .state
                .live
                .push(LiveChange::Error(Some(AgentError::Other(format!(
                    "the daemon is from another miso ({version}); /restart to update{off}"
                )))));
        }

        // A resumed Session keeps its own model over the one a new Session starts with.
        let Catalogs {
            skills,
            agents,
            modes,
            mode_diagnostics,
            permissions,
            model,
            sandbox,
        } = *opened.catalogs;
        // The Daemon already resolved the stored model against its own Provider Table.
        let config = Config {
            model: stored_model(&snapshot.turns.state.session)
                .cloned()
                .unwrap_or(model),
            verbosity: verbosity.unwrap_or(config.verbosity),
            ..config.clone()
        };
        let mut metadata = selection_metadata(
            &config,
            modes,
            Arc::new(skills),
            model_names,
            opened.origin.workspace_root(),
            permissions,
            LoadWarning::collect(&mode_diagnostics, &agents),
            sandbox,
        );
        // The Daemon reads Directory Trust under the canonical root and this HOME.
        metadata.home = home_of(&env);
        let ended = Ended::default();
        let link = Link {
            client: Mutex::new(client),
            opened: Mutex::new((
                opened.session_id,
                opened.origin.workspace_root().to_path_buf(),
            )),
            target,
            ended: ended.clone(),
        };
        let mut store = AgentStore::remote(Box::new(link), open, snapshot);
        if yolo {
            // A refusal shows as an error line in the store, as the Daemon's reply arrives.
            store.set_yolo(true);
        }
        let mut app = Self {
            ui: MisoUi {
                theme,
                catalog: Arc::new(agents),
                selection_metadata: metadata,
                relaunch: None,
            },
            store,
            ended,
        };
        let restored = take_over.map(|TakeOver { path, handover }| {
            let Some(handover) = handover else {
                return Restored::Unreadable { path };
            };
            let mut settings = handover.settings.clone();
            let mut said = Vec::new();
            // It would hide the line that says the Daemon is of another miso.
            if !other_miso {
                said.push(handover.notice(&version, &daemon_version));
            }
            if replaced {
                settings = settings.for_new_session();
                said.push(
                    "the session could not be found, so this is a new one with your drafts".into(),
                );
            }
            if handover.prompt_in_doubt {
                said.push("your last prompt may already have been sent".into());
            }
            app.store.restore_settings(settings);
            Restored::Drafts {
                path,
                handover: Box::new(handover),
                notice: (!said.is_empty()).then(|| TurnSummary::Notice(said.join("; "))),
            }
        });
        Ok((app, restored))
    }

    /// Runs the UI. The Session stays in the Daemon when it ends.
    pub(crate) async fn run(self) -> io::Result<()> {
        let Self { ui, store, ended } = self;
        let quit = Arc::new(AtomicBool::new(false));
        // Declared before anything that can fail, so an early way out still reports.
        let crash_reports = CrashReports::install();
        let signals = shutdown_on_signals(quit.clone(), hard_exit)?;
        let styled = io::stdout().is_terminal();
        let print = Box::new(move |rows: &[Line<'static>]| {
            exit_flush::write_rows(&mut io::stdout(), styled, rows)
        });
        let result = ui.run(store, quit, print).await;
        let (printed, summary, result) = match result {
            Ok(at_quit) => {
                let header = at_quit.header;
                let summary = at_quit.session.map(|session| exit_text(header, &session));
                (at_quit.printed, summary.unwrap_or_default(), Ok(()))
            }
            Err(error) => (false, Vec::new(), Err(error)),
        };
        // The terminal is restored by now, so this is seen.
        let mut out = io::stdout();
        exit_flush::print(
            &mut out,
            &mut io::stderr(),
            styled,
            printed,
            ended.reason(),
            &summary,
        );
        // The reports of panics that left the UI running come last, where they are seen.
        drop(crash_reports);
        // Only now, so that a second signal still ends a write that is stuck.
        signals.abort();
        result
    }
}

/// What quitting prints about the Session it leaves in the Daemon, under `header`.
fn exit_text(header: Vec<Line<'static>>, session: &ResumableSession) -> Vec<Line<'static>> {
    exit_summary::lines(header, session)
}

fn open_start(mode: StartupSessionMode) -> OpenStart {
    match mode {
        StartupSessionMode::New => OpenStart::New,
        StartupSessionMode::Continue => OpenStart::Continue,
        StartupSessionMode::Resume(id) => OpenStart::Resume { id },
        StartupSessionMode::Empty(id) => OpenStart::Empty { id },
    }
}

/// Why the Client stopped for good, once it has.
#[derive(Clone, Default)]
struct Ended(Arc<Mutex<Option<String>>>);

impl Ended {
    fn slot(&self) -> MutexGuard<'_, Option<String>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn note(&self, reason: String) {
        self.slot().get_or_insert(reason);
    }

    fn reason(&self) -> Option<String> {
        self.slot().clone()
    }
}

/// The Client as the Agent Store drives it. When the connection drops the store asks it to
/// connect again, once, and it notes why when that fails, for `ClientApp::run` to say. A wake
/// after a stop the user asked for connects the same way but ends nothing when it fails: the
/// store stays stopped and the user can send again.
struct Link {
    client: Mutex<Client>,
    /// The Session last opened and its Workspace Root, from which it is resumed: a launch folder
    /// inside it may have become a repository of its own since. One that `/clear` started, whose
    /// root the Client is not told, is resumed from the launch folder.
    opened: Mutex<(Uuid, PathBuf)>,
    target: Target,
    ended: Ended,
}

impl Link {
    fn client(&self) -> MutexGuard<'_, Client> {
        self.client.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn opened(&self) -> MutexGuard<'_, (Uuid, PathBuf)> {
        self.opened.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Blocks while it connects to the Daemon, starting one if none is listening, and seats the
    /// Client on the Session `open` names. With `ending`, a failure ends the Client, and why is
    /// noted for `ClientApp::run` to print.
    fn connect(&self, open: &OpenParams, ending: bool) -> Reconnected {
        let mut open = open.clone();
        let (opened, root) = self.opened().clone();
        if matches!(open.start, OpenStart::Resume { id } if id == opened) {
            open.cwd = root;
        }
        match Client::open_window(&self.target, &open) {
            Ok(seated) => {
                *self.client() = seated.client;
                *self.opened() = (
                    seated.opened.session_id,
                    seated.opened.origin.workspace_root().to_path_buf(),
                );
                let modes = seated.opened.catalogs.modes.into_iter();
                Reconnected::Attached {
                    attached: Box::new(seated.snapshot),
                    daemon: seated.daemon_version,
                    modes: modes.map(|mode| mode.id).collect(),
                }
            }
            // The user stopped the Daemon, which ends nothing: the store waits for them to send.
            Err(ConnectError::Stopped) => Reconnected::Stopped,
            Err(error) => {
                let why = error.to_string();
                if ending {
                    // Said at quit, unless the UI relaunches past it, which ends this process.
                    self.ended.note(why.clone());
                }
                match error {
                    ConnectError::ClientTooOld => Reconnected::TooOld(why),
                    error => Reconnected::Failed(io::Error::other(error)),
                }
            }
        }
    }
}

impl DaemonConnection for Link {
    /// Writes `message`, saying why it did not go out. A message the Client refuses before writing
    /// it — over the line limit, say — is `Refused`: the connection is still up, so no answer can
    /// come. Anything else is a broken connection, whose drop is on its way.
    fn send(&self, message: &ClientMessage) -> Result<(), Unwritten> {
        match self.client().send(message) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::InvalidInput => {
                Err(Unwritten::Refused(error.to_string()))
            }
            Err(_) => Err(Unwritten::Dropped),
        }
    }

    fn drain(&self) -> Vec<Inbound> {
        self.client().drain().collect()
    }

    /// Blocks the frame while it connects, starting a Daemon if none is listening. A failure is
    /// the end of the Client, unless it relaunches: nothing can be sent again, and
    /// `ClientApp::run` says why.
    fn reconnect(&self, open: &OpenParams) -> Reconnected {
        self.connect(open, true)
    }

    /// A wake for the submission that follows it. A failure ends nothing: the store is stopped
    /// again and the user can send, which wakes a Daemon once more.
    fn wake(&self, open: &OpenParams) -> Reconnected {
        self.connect(open, false)
    }
}

#[cfg(test)]
mod tests;
