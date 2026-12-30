//! The user's editor on the plan under review: Miso stops reading the terminal and gives it back,
//! runs the editor, takes the terminal again and asks for the draft to be read again.
//!
//! The editor stays in Miso's process group, so the terminal's Ctrl-Z and `fg` stop and continue
//! both. Miso handles neither SIGTSTP nor SIGCONT, so the wait goes on where it stopped.

use std::ffi::OsString;
use std::fs::File;
use std::io::{self, IsTerminal};
use std::ops::ControlFlow;
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use miso_core::types::{ItemId, PlanDecision};
use miso_ui_components::text::approval_text;
use miso_ui_store::agent::{ItemState, ReviewKey};
use miso_ui_store::turn::TurnAction;
use miso_ui_store::ui::UiAction;
use miso_ui_store::{AgentStore, Shared, UiStore};
use miso_ui_views::RealmApp;
use tuirealm::event::NoUserEvent;
use tuirealm::listener::EventListenerCfg;

use super::frame_clock::InputGate;
use super::terminal::MisoTerminal;

/// How often the wait looks at the editor, the Daemon's updates and the quit flag.
const WAIT_STEP: Duration = Duration::from_millis(20);
/// How long an editor told to end has before it is killed.
const END_GRACE: Duration = Duration::from_secs(1);
/// The longest editor name shown, in characters.
const NAME_LIMIT: usize = 24;

/// Edits a file in the terminal, which the caller has given up.
pub(super) trait Editor {
    /// Runs until the editor ends, calling `waiting` while it runs and ending it if that returns
    /// `Break`. The error is the reason to show.
    fn edit(
        &mut self,
        path: &Path,
        waiting: &mut dyn FnMut() -> ControlFlow<()>,
    ) -> Result<(), String>;
}

/// The hand-over of the terminal to an [`Editor`] and back.
pub(super) struct ExternalEditor {
    editor: Box<dyn Editor>,
    /// Stops the listener reading the terminal.
    gate: InputGate,
    /// The listener the Runtime started with, to start it again with an empty channel.
    listener: Box<dyn Fn() -> EventListenerCfg<NoUserEvent>>,
}

/// The Plan Review on screen.
struct Shown {
    key: ReviewKey,
    state: ItemState,
    request: ItemId,
    path: String,
}

fn shown(agent: &Shared<AgentStore>) -> Option<Shown> {
    let agent = agent.borrow();
    let (key, state) = agent.shown_plan_review()?;
    let plan = agent.root()?.plan_review()?;
    Some(Shown {
        key,
        state,
        request: plan.tool_item_id,
        path: plan.path.clone(),
    })
}

/// Shows `reason` in the review of `request`.
fn show_failure(ui: &Shared<UiStore>, request: ItemId, reason: String) {
    let failed = TurnAction::ReviewFailed { request, reason };
    ui.borrow_mut().dispatch(UiAction::Turn(failed));
}

impl ExternalEditor {
    pub(super) fn new(
        editor: impl Editor + 'static,
        gate: InputGate,
        listener: impl Fn() -> EventListenerCfg<NoUserEvent> + 'static,
    ) -> Self {
        Self {
            editor: Box::new(editor),
            gate,
            listener: Box::new(listener),
        }
    }

    /// Takes the UI Store's request to edit a plan, if there is one, and returns once the editor
    /// has ended. Meanwhile the Daemon's updates are folded in and nothing is drawn. Setting
    /// `quit` ends the editor and leaves the listener stopped, for the run to end. An error means
    /// the terminal could not be taken back.
    pub(super) fn open_requested<T: MisoTerminal>(
        &mut self,
        app: &mut RealmApp,
        terminal: Option<&mut T>,
        agent: &Shared<AgentStore>,
        ui: &Shared<UiStore>,
        quit: Option<&AtomicBool>,
    ) -> io::Result<()> {
        let Some(asked) = ui.borrow().select(|ui| ui.edit_plan) else {
            return Ok(());
        };
        ui.borrow_mut().dispatch(UiAction::EditPlan(None));
        let (Some(terminal), Some(review)) = (terminal, shown(agent)) else {
            return Ok(());
        };
        if review.key != asked || review.state != ItemState::Open {
            return Ok(());
        }
        if let Err(error) = self.gate.pause() {
            let reason = format!("could not open the editor: {error}");
            show_failure(ui, review.request, reason);
            return Ok(());
        }
        // Until the terminal is raw again, Ctrl-C and Ctrl-\\ are signals.
        let _signals = HeldSignals::hold();
        if let Err(error) = terminal.suspend() {
            self.gate.resume();
            let reason = format!("could not open the editor: {error}");
            show_failure(ui, review.request, reason);
            return Ok(());
        }
        let quitting = || quit.is_some_and(|quit| quit.load(Ordering::SeqCst));
        let edited = self.editor.edit(Path::new(&review.path), &mut || {
            agent.borrow_mut().drain_inbound();
            if quitting() {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        // Also on the way out: it clears what a killed editor left behind.
        let resumed = terminal.resume();
        // Read again: a hangup ends the editor too, which the wait may see before the flag.
        if quitting() {
            // The terminal may be gone, which must not turn a quit into an error.
            if let Err(error) = resumed {
                tracing::warn!(%error, "failed to take the terminal back while quitting");
            }
            return Ok(());
        }
        resumed?;
        // A new listener has a new channel: what the old one holds was not typed for this frame.
        app.restart_listener((self.listener)())
            .map_err(io::Error::other)?;
        self.gate.resume();

        {
            // The review as it is now, so that the Refresh names the one shown on return.
            let mut store = agent.borrow_mut();
            store.drain_inbound();
            store.pin_root();
            store.observe_prompts();
        }
        let Some(now) = shown(agent) else {
            return Ok(());
        };
        if now.key.session_id != review.key.session_id || now.path != review.path {
            return Ok(());
        }
        // A failed editor that changed the file needs no more: approval reads it again.
        match edited {
            Ok(()) => agent
                .borrow_mut()
                .decide_plan(now.key, PlanDecision::Refresh),
            Err(reason) => show_failure(ui, now.request, reason),
        }
        Ok(())
    }
}

/// `$VISUAL`, else `$EDITOR`, else `vi`, run by `sh`.
pub(super) struct ShellEditor {
    /// The command as the user wrote it, which the shell parses.
    command: OsString,
    /// The terminal whose settings are put back after the editor.
    tty: fn() -> io::Result<File>,
}

/// The terminal Miso reads: stdin, or `/dev/tty` when stdin is something else.
fn process_tty() -> io::Result<File> {
    let stdin = io::stdin();
    if stdin.is_terminal() {
        stdin.as_fd().try_clone_to_owned().map(File::from)
    } else {
        File::options().read(true).write(true).open("/dev/tty")
    }
}

/// Drops what the terminal holds that was typed and not read.
pub(super) fn discard_input() {
    let flushed = process_tty().and_then(|tty| {
        // SAFETY: the descriptor is open.
        match unsafe { libc::tcflush(tty.as_raw_fd(), libc::TCIFLUSH) } {
            0 => Ok(()),
            _ => Err(io::Error::last_os_error()),
        }
    });
    if let Err(error) = flushed {
        tracing::warn!(%error, "failed to drop what was typed for the editor");
    }
}

impl ShellEditor {
    /// The editor `env` names; an empty or blank variable counts as unset.
    pub(super) fn resolve(env: impl Fn(&str) -> Option<OsString>) -> Self {
        let command = ["VISUAL", "EDITOR"]
            .into_iter()
            .filter_map(env)
            // A trailing newline would make the path a command of its own.
            .map(|value| OsString::from_vec(value.as_bytes().trim_ascii().to_vec()))
            .find(|value| !value.is_empty())
            .unwrap_or_else(|| "vi".into());
        Self {
            command,
            tty: process_tty,
        }
    }

    /// The program's base name, safe to show and at most [`NAME_LIMIT`] characters.
    pub(super) fn name(&self) -> String {
        let command = self.command.to_string_lossy();
        let program = words(&command)
            .0
            .into_iter()
            .find(|word| !is_assignment(word))
            .unwrap_or_default();
        let base: String = program
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .chars()
            .filter(|c| !c.is_control())
            .collect();
        let mut name = approval_text(&base);
        if let Some((end, _)) = name.char_indices().nth(NAME_LIMIT) {
            name.truncate(end);
            name.push('…');
        }
        if name.is_empty() {
            "editor".into()
        } else {
            name
        }
    }

    /// `path` reaches the editor as a positional argument, so no character of it is read as
    /// shell. `exec` makes the process Miso holds the editor itself, which `sh` does not do on
    /// its own everywhere; it cannot go before an assignment, and before shell operators it
    /// would replace the shell too soon, so those run as git runs them. A value whose first word
    /// is a shell builtin (`exec`, `eval`, `:`) fails with code 127.
    fn command(&self, path: &Path) -> Command {
        let mut script = OsString::new();
        let command = self.command.to_string_lossy();
        if !is_assignment(&command) && !words(&command).1 {
            script.push("exec ");
        }
        script.push(&self.command);
        script.push(" \"$1\"");
        let mut command = Command::new("sh");
        command.arg("-c").arg(script).arg("sh").arg(path);
        command
    }
}

impl Editor for ShellEditor {
    fn edit(
        &mut self,
        path: &Path,
        waiting: &mut dyn FnMut() -> ControlFlow<()>,
    ) -> Result<(), String> {
        let name = self.name();
        let _signals = HeldSignals::hold();
        let tty = (self.tty)().ok();
        let mut command = self.command(path);
        if let Some(stdin) = tty.as_ref().and_then(|tty| tty.try_clone().ok()) {
            command.stdin(stdin);
        }
        let _settings = tty.and_then(TtySettings::save);
        let mut child = command
            .spawn()
            .map_err(|error| format!("could not start {name}: {error}"))?;
        loop {
            match child.try_wait() {
                Ok(Some(status)) => return outcome(&name, status),
                Ok(None) => {}
                Err(error) => return Err(format!("could not wait for {name}: {error}")),
            }
            if waiting().is_break() {
                end(&mut child);
                return Err(format!("{name} was ended"));
            }
            std::thread::sleep(WAIT_STEP);
        }
    }
}

fn outcome(name: &str, status: ExitStatus) -> Result<(), String> {
    match (status.code(), status.signal()) {
        (Some(0), _) => Ok(()),
        (Some(code), _) => Err(format!("{name} exited with code {code}")),
        (None, Some(signal)) => Err(format!("{name} was ended by signal {signal}")),
        (None, None) => Err(format!("{name} failed: {status}")),
    }
}

/// Ends the editor by its own pid, never its process group, which is Miso's.
fn end(child: &mut Child) {
    if let Ok(pid) = libc::pid_t::try_from(child.id()) {
        // SAFETY: the child is not reaped yet, so the pid is still its own.
        unsafe { libc::kill(pid, libc::SIGTERM) };
    }
    if !reaped(child, END_GRACE) {
        // Nothing more can be done for an editor that cannot be killed.
        let _ = child.kill();
        reaped(child, END_GRACE);
    }
}

fn reaped(child: &mut Child, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    while matches!(child.try_wait(), Ok(None)) {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(WAIT_STEP);
    }
    true
}

extern "C" fn do_nothing(_: libc::c_int) {}

/// SIGINT and SIGQUIT do nothing to Miso while this is held, as the editor's Ctrl-C and Ctrl-\
/// reach it too. A handler rather than `SIG_IGN`, which the editor would inherit.
struct HeldSignals([(libc::c_int, libc::sigaction); 2]);

impl HeldSignals {
    fn hold() -> Self {
        // SAFETY: all zeroes is a sigaction with no handler, no flags and an empty mask.
        let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
        action.sa_sigaction = do_nothing as extern "C" fn(libc::c_int) as *const () as usize;
        action.sa_flags = libc::SA_RESTART;
        Self([libc::SIGINT, libc::SIGQUIT].map(|signal| {
            let mut old = action;
            // SAFETY: both point to a sigaction, and a handler that does nothing is safe to run
            // at any point. It cannot fail for these signals.
            unsafe { libc::sigaction(signal, &action, &mut old) };
            (signal, old)
        }))
    }
}

impl Drop for HeldSignals {
    fn drop(&mut self) {
        for (signal, old) in &self.0 {
            // SAFETY: `old` is what `sigaction` gave for this signal.
            unsafe { libc::sigaction(*signal, old, std::ptr::null_mut()) };
        }
    }
}

/// The terminal's settings, put back on drop: an editor that was killed leaves them raw, and
/// taking the terminal again would save that as what to restore at quit.
struct TtySettings {
    tty: File,
    saved: libc::termios,
}

impl TtySettings {
    fn save(tty: File) -> Option<Self> {
        // SAFETY: termios is plain data, which `tcgetattr` fills.
        let mut saved = unsafe { std::mem::zeroed() };
        // SAFETY: the descriptor is open and `saved` is a termios.
        let read = unsafe { libc::tcgetattr(tty.as_raw_fd(), &mut saved) };
        (read == 0).then_some(Self { tty, saved })
    }
}

impl Drop for TtySettings {
    fn drop(&mut self) {
        // SAFETY: the descriptor is open and `saved` came from `tcgetattr`.
        if unsafe { libc::tcsetattr(self.tty.as_raw_fd(), libc::TCSANOW, &self.saved) } != 0 {
            let error = io::Error::last_os_error();
            tracing::warn!(%error, "failed to put the terminal's settings back");
        }
    }
}

fn is_assignment(text: &str) -> bool {
    text.split_once('=').is_some_and(|(name, _)| {
        name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// The shell words of `command` without their quotes and backslashes, expansions as typed, and
/// whether an operator outside quotes makes it more than a simple command.
fn words(command: &str) -> (Vec<String>, bool) {
    let mut words = Vec::new();
    let mut operators = false;
    let mut word: Option<String> = None;
    let mut quote = None;
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(open), c) if c == open => quote = None,
            (Some('\''), c) => word.get_or_insert_default().push(c),
            (_, '\\') => word.get_or_insert_default().extend(chars.next()),
            (None, '\'' | '"') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (None, ';' | '&' | '|' | '\n') => {
                operators = true;
                words.extend(word.take());
            }
            (None, c) if c.is_whitespace() => words.extend(word.take()),
            (_, c) => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    (words, operators)
}

#[cfg(test)]
mod tests;
