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

use std::io::{self, IsTerminal};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::{MisoUi, exit_flush, hard_exit, selection_metadata, shutdown_on_signals};
use crate::cli::LaunchOptions;
use miso_client::{Attached, Catalogs, ClientMessage, OpenParams, OpenStart};
use miso_client::{Client, ConnectError, DetachedDaemon, Inbound, Seated};
use miso_client::{Standing, Target};
use miso_core::config::ThemeName;
use miso_core::config::{Config, ModelNames, home_of};
use miso_core::project::ClientEnv;
use miso_core::protocol::AgentError;
use miso_core::session_log::stored_model;
use miso_core::types::LiveChange;
use miso_session::StartupSessionMode;
use miso_ui::exit_summary::{self, ResumableSession};
use miso_ui::{CrashReports, LoadWarning};
use miso_ui_store::AgentStore;
use miso_ui_store::agent::remote::{DaemonConnection, Unwritten};
use ratatui::text::Line;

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

/// Connects to the Daemon, opens the Session and runs the UI until the user quits. When the
/// connection drops and connecting again fails, the UI ends and the reason is printed to stderr
/// once the terminal is back.
pub async fn run(inputs: ClientInputs<'_>, version: semver::Version) -> io::Result<()> {
    // Connecting is blocking IO, as the Client is: nothing else is running on this runtime yet.
    ClientApp::connect(
        Target::current(version, Arc::new(DetachedDaemon)),
        inputs,
        ask_to_restart,
    )?
    .run()
    .await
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

/// Asks whether to restart the too-old Daemon. No without a terminal to ask in.
fn ask_to_restart() -> bool {
    if !(io::stdin().is_terminal() && io::stderr().is_terminal()) {
        return false;
    }
    eprint!(
        "The running Miso daemon is too old for this miso.\n\
         Restarting it stops any work it is doing and closes any older miso still open.\n\
         Restart it? [y/N] "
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
    pub(crate) fn connect(
        target: Target,
        inputs: ClientInputs<'_>,
        agree: impl Fn() -> bool,
    ) -> io::Result<Self> {
        let ClientInputs {
            theme,
            config,
            model_names,
            start,
            options: LaunchOptions { yolo, verbosity },
            cwd,
            env,
        } = inputs;
        let open = OpenParams {
            start: open_start(start),
            cwd,
            env: env.utf8_vars(),
        };
        let Seated {
            client,
            standing,
            daemon_version: _,
            opened,
            mut snapshot,
        } = open_asking(&target, &open, agree).map_err(io::Error::other)?;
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
            target,
            ended: ended.clone(),
        };
        let mut store = AgentStore::remote(Box::new(link), open, snapshot);
        if yolo {
            // A refusal shows as an error line in the store, as the Daemon's reply arrives.
            store.set_yolo(true);
        }
        Ok(Self {
            ui: MisoUi {
                theme,
                catalog: Arc::new(agents),
                selection_metadata: metadata,
            },
            store,
            ended,
        })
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
    target: Target,
    ended: Ended,
}

impl Link {
    fn client(&self) -> MutexGuard<'_, Client> {
        self.client.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Blocks while it connects to the Daemon, starting one if none is listening, and seats the
    /// Client it opened `open` on. Its error says why it could not, and whether that ended the
    /// Client: `ending` notes the reason for `ClientApp::run` to print.
    fn connect(
        &self,
        open: &OpenParams,
        ending: bool,
    ) -> io::Result<(Attached, Option<semver::Version>)> {
        match Client::open_window(&self.target, open) {
            Ok(seated) => {
                *self.client() = seated.client;
                Ok((seated.snapshot, Some(seated.daemon_version)))
            }
            Err(error) => {
                if ending {
                    self.ended.note(error.to_string());
                }
                Err(io::Error::other(error))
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
    /// the end of the Client: nothing can be sent again, and `ClientApp::run` says why.
    fn reconnect(&self, open: &OpenParams) -> io::Result<(Attached, Option<semver::Version>)> {
        self.connect(open, true)
    }

    /// A wake for the submission that follows it. A failure ends nothing: the store is stopped
    /// again and the user can send, which wakes a Daemon once more.
    fn wake(&self, open: &OpenParams) -> io::Result<(Attached, Option<semver::Version>)> {
        self.connect(open, false)
    }
}

#[cfg(test)]
mod tests;
