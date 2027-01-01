//! Moving the open TUI onto another build of Miso (US-5): when a reconnect reaches a Daemon of
//! another build, or one that refuses this TUI as too old, it hands its drafts to a file, gives
//! back the terminal and execs the binary at its recorded path, which takes both over.

use std::io;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::Duration;

use miso_core::build::probe::{ProbeError, Probed, probe_taking};
use miso_core::config::ThemeName;
use miso_core::fs_private::replace_private_file;
use miso_core::types::TurnId;
use miso_core::view_state::Verbosity;
use miso_ui_store::agent::awaiting;
use miso_ui_store::agent::remote::{Reached, ShownSettings};
use miso_ui_store::composer::ComposerHandover;
use miso_ui_store::turn::{TurnSummary, write_notice};
use miso_ui_store::ui::{active_theme, verbosity};
use semver::Version;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use tuirealm::application::PollStrategy;
use uuid::Uuid;

use super::crash;
use super::run::Runtime;
use super::steps::waiting_prompt_kind;
use super::terminal::MisoTerminal;

/// How long the binary on disk has to say which build it is. Long, as a system may check a new
/// binary before its first run, and nothing but the relaunch waits.
const PROBE_PATIENCE: Duration = Duration::from_secs(30);
/// How long a key already read may take to reach the queue.
const READ_GRACE: Duration = Duration::from_millis(5);
/// More events than the queue holds when input stops.
const KEYS_READ: usize = 1024;

/// What relaunching needs of the process, which only the binary knows.
pub struct Relaunch {
    /// This build's id, commit included.
    pub ours: Version,
    /// The recorded path of this binary.
    pub exe: PathBuf,
    /// Where the handover file goes: the runtime directory.
    pub dir: PathBuf,
    /// The directory a new Session is opened from.
    pub cwd: PathBuf,
    /// What the Miso this one replaced handed over.
    pub restored: Option<Restored>,
}

/// What `miso --relaunched` was given.
pub enum Restored {
    /// A handover being taken over.
    Drafts {
        /// The file, deleted once its drafts are in the Composer.
        path: PathBuf,
        handover: Box<Handover>,
        /// What to tell the user happened, if anything.
        notice: Option<TurnSummary>,
    },
    /// A file that is not a handover this build can read: it is left as it is.
    Unreadable { path: PathBuf },
}

/// The command that takes over from the handover in `path`.
pub fn resume_command(path: &Path) -> String {
    let path = path.display().to_string();
    let plain = path
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "/._-".contains(c));
    // Quoted for the shell it is pasted into.
    let path = if plain {
        path
    } else {
        format!("'{}'", path.replace('\'', r"'\''"))
    };
    format!("miso --relaunched {path}")
}

/// A relaunch already made, so that it is not made again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
enum Tried {
    /// For a Daemon of this build.
    Daemon(Version),
    /// Onto a binary of this version, because a Daemon refused the TUI as too old: its version is
    /// not known, so what the relaunch was onto is.
    Refused(Version),
}

/// What the Miso that replaces this one is given, as the file holds it. The reader may be a newer
/// build, so unknown fields are ignored and missing ones take their default. The two without one
/// are what tells a handover from any other file, which is deleted once taken over. It holds the
/// user's private text, so it has no `Debug`.
#[derive(Serialize, Deserialize)]
pub struct Handover {
    /// The form of the file.
    miso_handover: u32,
    /// The version that wrote it.
    version: Version,
    /// The Session to reopen, none for a new one.
    #[serde(default)]
    pub session: Option<Uuid>,
    #[serde(default)]
    pub cwd: Option<PathBuf>,
    #[serde(default)]
    pub settings: ShownSettings,
    #[serde(default)]
    pub verbosity: Verbosity,
    #[serde(default, serialize_with = "theme_name", deserialize_with = "theme")]
    pub theme: Option<ThemeName>,
    #[serde(default)]
    composer: ComposerHandover,
    #[serde(default)]
    tried: Vec<Tried>,
    /// The restored turns already put in the Composer, by Session.
    #[serde(default)]
    inserted: Vec<(Uuid, TurnId)>,
    /// A prompt's reply was lost in a drop, so the Daemon may have the prompt that is also a
    /// draft.
    #[serde(default)]
    pub prompt_in_doubt: bool,
}

fn theme_name<S: Serializer>(theme: &Option<ThemeName>, to: S) -> Result<S::Ok, S::Error> {
    theme.map(ThemeName::as_str).serialize(to)
}

fn theme<'de, D: Deserializer<'de>>(from: D) -> Result<Option<ThemeName>, D::Error> {
    Ok(Option::<String>::deserialize(from)?.map(|name| ThemeName::parse(&name)))
}

impl Handover {
    /// The handover in `path`. Any other file is logged and left as it is, its mode included.
    pub fn read(path: &Path) -> Option<Self> {
        let read = std::fs::read_to_string(path)
            .and_then(|text| serde_json::from_str(&text).map_err(io::Error::from));
        read.inspect_err(|error| {
            tracing::warn!(path = %path.display(), %error, "could not read the handover");
        })
        .ok()
    }

    /// What `ours`, on a Daemon built as `daemon`, says of having taken over.
    pub fn notice(&self, ours: &Version, daemon: &Version) -> String {
        if !ours.cmp_precedence(&self.version).is_gt() {
            return format!("Restarted on miso {daemon}");
        }
        let mut package = ours.clone();
        package.build = semver::BuildMetadata::EMPTY;
        format!("Updated to miso {package}")
    }
}

/// Why a relaunch is wanted.
#[derive(Debug)]
enum Trigger {
    Build(Version),
    /// A Daemon refused this TUI as too old.
    Refused,
}

/// A relaunch on its way.
#[derive(Default)]
enum Pending {
    #[default]
    Idle,
    /// Waiting for nothing to hold it.
    Wanted(Trigger),
    /// Asking the binary on disk what it is, off the frame loop.
    Probing(Trigger, Receiver<Result<Probed, ProbeError>>),
}

/// Replaces this process with the binary, given the handover file; returns only on failure.
type Exec = Box<dyn FnMut(&Path, &Path) -> io::Error>;

/// A takeover not yet drawn.
struct TakenOver {
    notice: Option<TurnSummary>,
    /// The file to delete, none for one that is kept.
    drafts: Option<PathBuf>,
}

/// The relaunch as the Runtime keeps it.
pub(super) struct Relauncher {
    ours: Version,
    exe: PathBuf,
    dir: PathBuf,
    cwd: PathBuf,
    tried: Vec<Tried>,
    pending: Pending,
    taken_over: Option<TakenOver>,
    pub(super) exec: Exec,
}

fn exec(exe: &Path, handover: &Path) -> io::Error {
    let error = Command::new(exe).arg("--relaunched").arg(handover).exec();
    // `exec` resets SIGPIPE even when it fails, and a write to a gone peer must not kill Miso.
    // SAFETY: ignoring a signal installs no handler.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_IGN) };
    error
}

fn probe_off_the_loop(exe: PathBuf) -> Receiver<Result<Probed, ProbeError>> {
    let (answer, probed) = channel();
    // A thread that cannot start drops the sender, which the step reads as a failure.
    let _ = std::thread::Builder::new()
        .name("miso-relaunch-probe".into())
        // Asked as it will be run: a binary from before `--relaunched` fails on the option.
        .spawn(move || {
            let takes = ["--relaunched", "probe"];
            answer.send(probe_taking(&exe, &takes, PROBE_PATIENCE))
        });
    probed
}

impl<T: MisoTerminal> Runtime<T> {
    /// Makes this Runtime able to relaunch, and takes over what was handed to it.
    pub(crate) fn set_relaunch(&mut self, relaunch: Relaunch) {
        let mut tried = Vec::new();
        let taken_over = relaunch.restored.map(|restored| match restored {
            Restored::Drafts {
                path,
                handover,
                notice,
            } => {
                self.composer_store.borrow_mut().import(handover.composer);
                self.agent.borrow_mut().skip_restorations(handover.inserted);
                tried = handover.tried;
                TakenOver {
                    notice,
                    drafts: Some(path),
                }
            }
            Restored::Unreadable { path } => {
                let message = format!(
                    "could not read the drafts handed over in {}; the file is kept",
                    path.display()
                );
                TakenOver {
                    notice: Some(TurnSummary::Error(message)),
                    drafts: None,
                }
            }
        });
        self.relauncher = Some(Relauncher {
            ours: relaunch.ours,
            exe: relaunch.exe,
            dir: relaunch.dir,
            cwd: relaunch.cwd,
            tried,
            pending: Pending::Idle,
            taken_over,
            exec: Box::new(exec),
        });
    }

    /// Once a takeover has been drawn, its drafts are in the Composer: says so and deletes the
    /// file.
    pub(super) fn finish_takeover(&mut self) {
        let Some(TakenOver { notice, drafts }) = self
            .relauncher
            .as_mut()
            .and_then(|relauncher| relauncher.taken_over.take())
        else {
            return;
        };
        if let Some(notice) = notice {
            write_notice(&self.agent, &self.ui, notice);
        }
        if let Some(path) = drafts {
            remove(&path);
        }
    }

    /// Takes a pending relaunch as far as it can go. An error means the terminal could not be
    /// taken back.
    pub(super) fn relaunch_step(&mut self) -> io::Result<()> {
        let reached = self.agent.borrow_mut().take_reached();
        let Some(mut relauncher) = self.relauncher.take() else {
            self.agent.borrow_mut().give_up();
            return Ok(());
        };
        let stepped = self.advance(&mut relauncher, reached);
        self.relauncher = Some(relauncher);
        stepped
    }

    #[cfg(test)]
    pub(super) fn relauncher_mut(&mut self) -> &mut Relauncher {
        self.relauncher.as_mut().expect("can relaunch")
    }

    fn advance(&mut self, relauncher: &mut Relauncher, reached: Option<Reached>) -> io::Result<()> {
        match reached {
            Some(Reached::Refused) => relauncher.pending = Pending::Wanted(Trigger::Refused),
            Some(Reached::Daemon(build)) => {
                let tried = relauncher.tried.contains(&Tried::Daemon(build.clone()));
                relauncher.pending = if build == relauncher.ours || tried {
                    Pending::Idle
                } else {
                    Pending::Wanted(Trigger::Build(build))
                };
            }
            None => {}
        }
        match std::mem::take(&mut relauncher.pending) {
            Pending::Idle => {}
            Pending::Wanted(trigger) if self.holds(&trigger) => {
                relauncher.pending = Pending::Wanted(trigger);
            }
            Pending::Wanted(trigger) => {
                let probed = probe_off_the_loop(relauncher.exe.clone());
                relauncher.pending = Pending::Probing(trigger, probed);
            }
            Pending::Probing(trigger, probed) => match probed.try_recv() {
                Err(TryRecvError::Empty) => {
                    relauncher.pending = Pending::Probing(trigger, probed);
                }
                Err(TryRecvError::Disconnected) => {
                    self.stay(&trigger, "the new binary could not be checked");
                }
                Ok(Err(error)) => self.stay(&trigger, &error.to_string()),
                Ok(Ok(probed)) => self.relaunch_onto(relauncher, trigger, probed.version)?,
            },
        }
        Ok(())
    }

    /// Whether the relaunch waits: a prompt holds typed text, which is no draft, and a submitted
    /// prompt's text is still in the draft, so it would come back unsent. A TUI refused as too
    /// old can do neither, so it does not wait.
    fn holds(&self, trigger: &Trigger) -> bool {
        match trigger {
            Trigger::Refused => false,
            Trigger::Build(_) => {
                waiting_prompt_kind(&self.agent).is_some()
                    || awaiting(self.agent.borrow().state()).is_some()
            }
        }
    }

    /// There will be no relaunch for `trigger`. A refused TUI ends as it does today; any other
    /// says why and goes on.
    fn stay(&mut self, trigger: &Trigger, why: &str) {
        tracing::warn!(?trigger, why, "did not relaunch");
        match trigger {
            Trigger::Refused => self.agent.borrow_mut().give_up(),
            Trigger::Build(_) => {
                let message = format!("could not relaunch on the new miso: {why}");
                write_notice(&self.agent, &self.ui, TurnSummary::Error(message));
            }
        }
    }

    /// Relaunches onto the binary on disk, of version `on_disk`.
    fn relaunch_onto(
        &mut self,
        relauncher: &mut Relauncher,
        trigger: Trigger,
        on_disk: Version,
    ) -> io::Result<()> {
        let tried = match &trigger {
            Trigger::Build(build) => Tried::Daemon(build.clone()),
            Trigger::Refused => Tried::Refused(on_disk.clone()),
        };
        // A binary no newer than this one would be refused again.
        if matches!(trigger, Trigger::Refused)
            && (!on_disk.cmp_precedence(&relauncher.ours).is_gt()
                || relauncher.tried.contains(&tried))
        {
            self.stay(&trigger, "the binary on disk is no newer");
            return Ok(());
        }
        if let Some(editor) = &self.editor {
            if let Err(error) = editor.pause_input() {
                self.stay(&trigger, &error.to_string());
                return Ok(());
            }
            self.apply_read_keys();
        }
        // A key just applied may have quit, or submitted.
        if self.quit() {
            return self.take_input_back();
        }
        if self.holds(&trigger) {
            relauncher.pending = Pending::Wanted(trigger);
            return self.take_input_back();
        }
        let path = unused_path(&relauncher.dir);
        if let Err(error) = self.write_handover(relauncher, &tried, &path) {
            self.take_input_back()?;
            self.stay(&trigger, &format!("could not keep the drafts: {error}"));
            return Ok(());
        }
        if let Some(Err(error)) = self.terminal.as_mut().map(MisoTerminal::suspend) {
            remove(&path);
            self.take_input_back()?;
            self.stay(&trigger, &error.to_string());
            return Ok(());
        }
        relauncher.tried.push(tried);
        // shortcut: the log ends here, so a failed exec leaves the rest of the run unlogged;
        // reopen it if that ever happens outside tests.
        crash::write_out();
        let error = (relauncher.exec)(&relauncher.exe, &path);
        if let Some(terminal) = self.terminal.as_mut() {
            // The file is kept: nothing else holds the drafts then.
            terminal.resume().map_err(|resume| {
                let message = format!(
                    "could not relaunch ({error}) or take the terminal back ({resume}); \
                     to get your drafts back, run: {}",
                    resume_command(&path)
                );
                io::Error::new(resume.kind(), message)
            })?;
        }
        self.take_input_back()?;
        remove(&path);
        self.stay(&trigger, &error.to_string());
        Ok(())
    }

    /// Applies the keys read before input stopped, each as the run loop does.
    fn apply_read_keys(&mut self) {
        // The clock ticks on behind the stopped input, so the queue never says it is empty: a
        // bounded number of single polls takes all that was sent.
        let mut wait = READ_GRACE;
        for _ in 0..KEYS_READ {
            match self.app.tick(PollStrategy::Once(wait)) {
                Ok(messages) => self.handle_event(messages),
                Err(error) => {
                    tracing::warn!(%error, "could not apply the keys already read");
                    return;
                }
            }
            wait = Duration::ZERO;
        }
    }

    fn take_input_back(&mut self) -> io::Result<()> {
        match &self.editor {
            Some(editor) => editor.resume_input(&mut self.app),
            None => Ok(()),
        }
    }

    fn write_handover(
        &mut self,
        relauncher: &Relauncher,
        tried: &Tried,
        path: &Path,
    ) -> io::Result<()> {
        let mut all_tried = relauncher.tried.clone();
        all_tried.push(tried.clone());
        let handover = {
            let agent = self.agent.borrow();
            let ui = self.ui.borrow();
            Handover {
                miso_handover: 1,
                version: relauncher.ours.clone(),
                session: agent.reopen_id(),
                cwd: Some(relauncher.cwd.clone()),
                settings: agent.shown_settings(),
                verbosity: ui.select(verbosity),
                theme: Some(ThemeName::parse(ui.select(active_theme).as_str())),
                composer: self.composer_store.borrow().export(),
                tried: all_tried,
                inserted: agent.inserted_restorations(),
                prompt_in_doubt: agent.prompt_in_doubt(),
            }
        };
        replace_private_file(path, &serde_json::to_vec(&handover)?)
    }
}

/// This process's handover file in `dir`, past any kept from the takeover that started it.
fn unused_path(dir: &Path) -> PathBuf {
    let pid = std::process::id();
    let mut path = dir.join(format!("relaunch-{pid}.json"));
    let mut next = 1;
    while path.exists() {
        path = dir.join(format!("relaunch-{pid}-{next}.json"));
        next += 1;
    }
    path
}

fn remove(path: &Path) {
    if let Err(error) = std::fs::remove_file(path) {
        tracing::warn!(path = %path.display(), %error, "could not delete the handover");
    }
}
