//! Copying out of Miso, off the UI thread: to the system's clipboard, and over SSH or in tmux also
//! towards the terminal.
//!
//! Derived from OpenAI Codex, `codex-rs/tui/src/clipboard_copy.rs`, `clipboard_copy/worker.rs` and
//! `terminal_capabilities/tmux_clipboard.rs` at commit af74524125 (Apache-2.0, see
//! `LICENSE-CODEX`). Modified for Miso: the route is parsed once, the terminal's sequence is
//! handed back to the Runtime to write, and HTML, images, paste, PRIMARY, WSL, GNU screen and the
//! setup timeout are left out.

use crate::ui::realm::terminal::MisoTerminal;
use crate::ui::store::ui::{CopyId, CopyNotice, CopyResult, UiAction};
use crate::ui::store::{Shared, UiStore};
use crate::ui::views::footer::CopyOutcome;
use base64::Engine;
use std::ffi::OsString;
use std::io::{self, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError, TryRecvError};
use std::time::{Duration, Instant};

/// The most that is sent towards a terminal, in bytes of text: more can overwhelm it.
const TERMINAL_LIMIT: usize = 100_000;
/// The longest quit waits for the system to take a finished copy over.
const HANDOVER_WAIT: Duration = Duration::from_millis(250);

pub(crate) trait Clipboard {
    /// Starts copying `text` and returns at once; `finished` answers under the returned id.
    fn copy(&mut self, text: String) -> CopyId;

    /// The copies that ended since the last call.
    fn finished(&mut self) -> Vec<Delivery>;
}

/// The clipboard the Runtime drains and the Transcript copies to; `None` outside Fullscreen Mode.
pub(crate) type SharedClipboard = Shared<Option<Box<dyn Clipboard>>>;

/// A copy the clipboard is done with. The terminal may still have to be written.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Delivery {
    pub id: CopyId,
    /// Whether the system's clipboard took the text, else why not.
    pub native: Result<(), String>,
    pub terminal: TerminalCopy,
}

/// The second way a copy goes, towards the terminal the user sits at.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum TerminalCopy {
    /// Miso runs on the user's own machine, or nothing was copied.
    NotAsked,
    /// tmux took the text.
    Taken,
    /// This sequence is for the terminal.
    Write(String),
    /// The text cannot go this way, for this reason.
    Refused(String),
}

impl Delivery {
    /// Writes what is still to be written, and says how the copy ended.
    fn settle(self, write: impl FnOnce(&str) -> io::Result<()>) -> CopyResult {
        let terminal = match self.terminal {
            TerminalCopy::NotAsked => None,
            TerminalCopy::Taken => Some(Ok(())),
            TerminalCopy::Write(sequence) => Some(
                write(&sequence).map_err(|error| format!("the terminal write failed: {error}")),
            ),
            TerminalCopy::Refused(why) => Some(Err(why)),
        };
        let outcome = match (self.native, terminal) {
            (Ok(()), _) => CopyOutcome::Copied,
            (Err(_), Some(Ok(()))) => CopyOutcome::SentToTerminal,
            (Err(native), Some(Err(terminal))) => {
                // The terminal's reason first: the row that shows it may cut the end off.
                CopyOutcome::Failed(format!("{terminal}; {native}"))
            }
            (Err(native), None) => CopyOutcome::Failed(native),
        };
        CopyResult {
            id: self.id,
            outcome,
        }
    }
}

/// Writes what the finished copies still owe the terminal and tells the UI Store how they ended.
pub(super) fn deliver(
    clipboard: &SharedClipboard,
    mut terminal: Option<&mut impl MisoTerminal>,
    ui: &Shared<UiStore>,
    now: Instant,
) {
    let finished = match clipboard.borrow_mut().as_mut() {
        Some(clipboard) => clipboard.finished(),
        None => return,
    };
    for delivery in finished {
        let result = delivery.settle(|sequence| match terminal.as_mut() {
            Some(terminal) => terminal.write_clipboard(sequence),
            None => Err(io::Error::other("there is no terminal")),
        });
        ui.borrow_mut()
            .dispatch(UiAction::CopyFinished(CopyNotice { result, at: now }));
    }
}

/// Where a copy goes besides the system's clipboard, parsed once from the environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Route {
    Local,
    /// The user's terminal is on another machine, and is reached with OSC 52.
    Ssh,
    /// tmux passes the text on, to terminals that attach later too; over SSH or not.
    Tmux {
        pane: Option<String>,
    },
}

impl Route {
    pub(crate) fn parse(var: impl Fn(&str) -> Option<OsString>) -> Self {
        if var("TMUX").is_some() {
            Self::Tmux {
                pane: var("TMUX_PANE").and_then(|pane| pane.into_string().ok()),
            }
        } else if var("SSH_TTY").is_some() || var("SSH_CONNECTION").is_some() {
            Self::Ssh
        } else {
            Self::Local
        }
    }

    /// The terminal's side of copying `text`. It runs tmux, so it can block.
    fn forward(&self, text: &str, system: &mut impl System) -> TerminalCopy {
        if *self == Self::Local {
            return TerminalCopy::NotAsked;
        }
        if text.len() > TERMINAL_LIMIT {
            return TerminalCopy::Refused(format!(
                "too large for the terminal ({} bytes, limit {TERMINAL_LIMIT})",
                text.len()
            ));
        }
        let Self::Tmux { pane } = self else {
            return TerminalCopy::Write(osc52(text));
        };
        match load_tmux_buffer(pane.as_deref(), text, system) {
            Ok(()) => TerminalCopy::Taken,
            Err(error) => {
                tracing::debug!(%error, "tmux did not take the copy; passing OSC 52 through it");
                let escaped = osc52(text).replace('\x1b', "\x1b\x1b");
                TerminalCopy::Write(format!("\x1bPtmux;{escaped}\x1b\\"))
            }
        }
    }
}

fn osc52(text: &str) -> String {
    let encoded = base64::engine::general_purpose::STANDARD.encode(text);
    format!("\x1b]52;c;{encoded}\x07")
}

/// Loads `text` into a tmux buffer and has tmux forward it to the most recently active client of
/// this pane's session, when that client can take it.
fn load_tmux_buffer(
    pane: Option<&str>,
    text: &str,
    system: &mut impl System,
) -> Result<(), String> {
    let pane = pane.ok_or("no current tmux pane")?;
    if system
        .tmux(&["show-options", "-gv", "set-clipboard"], "")?
        .trim()
        == "off"
    {
        return Err("tmux clipboard forwarding is disabled".into());
    }
    let session = system.tmux(&["display-message", "-p", "-t", pane, "#{session_id}"], "")?;
    // Scoped to this session: with no client here, another session's must not be picked.
    let clients = system.tmux(
        &[
            "list-clients",
            "-t",
            session.trim(),
            "-F",
            "#{client_activity} #{client_name}",
        ],
        "",
    )?;
    let client = clients
        .lines()
        .filter_map(|line| {
            let (activity, client) = line.split_once(' ')?;
            Some((activity.parse::<u64>().ok()?, client))
        })
        .filter(|(_, client)| !client.is_empty())
        .max_by_key(|(activity, _)| *activity)
        .map(|(_, client)| client)
        .ok_or("no attached tmux client")?;
    let capabilities = system.tmux(&["show-messages", "-T", "-t", client], "")?;
    let takes_clipboard = capabilities.lines().any(|line| {
        line.split_once("Ms: (string) ")
            .is_some_and(|(_, sequence)| !sequence.trim().is_empty())
    });
    if !takes_clipboard {
        return Err("the tmux client has no Ms capability".into());
    }
    system.tmux(&["load-buffer", "-w", "-t", client, "-"], text)?;
    Ok(())
}

/// What the worker thread calls, and may block in. Dropping it hands its last copy over to the
/// system.
pub(crate) trait System: Send + 'static {
    fn set_text(&mut self, text: &str) -> Result<(), String>;

    /// Runs tmux with `input` on its standard input and returns what it printed.
    fn tmux(&mut self, args: &[&str], input: &str) -> Result<String, String>;
}

/// What a clipboard error says, without arboard's preamble to an error it cannot name.
fn why(error: arboard::Error) -> String {
    match error {
        arboard::Error::Unknown { description } => description,
        other => other.to_string(),
    }
}

/// The machine's clipboard and tmux. The clipboard is kept: on Linux it is what answers a paste.
#[derive(Default)]
pub(crate) struct Native(Option<arboard::Clipboard>);

impl System for Native {
    fn set_text(&mut self, text: &str) -> Result<(), String> {
        let clipboard = match &mut self.0 {
            Some(clipboard) => clipboard,
            none => none.insert(arboard::Clipboard::new().map_err(why)?),
        };
        clipboard.set_text(text).map_err(why)
    }

    fn tmux(&mut self, args: &[&str], input: &str) -> Result<String, String> {
        let failed = |error: io::Error| format!("tmux failed: {error}");
        let mut child = Command::new("tmux")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(failed)?;
        // Dropping the pipe afterwards ends the input.
        let written = child
            .stdin
            .take()
            .map_or(Ok(()), |mut stdin| stdin.write_all(input.as_bytes()));
        let output = child.wait_with_output().map_err(failed)?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(format!("tmux failed: {} {}", output.status, stderr.trim()));
        }
        written.map_err(failed)?;
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

/// The real clipboard: a thread that does one copy at a time. A call into the system cannot be
/// interrupted, so while one is stuck further copies fail instead of queueing behind it.
pub(crate) struct ClipboardWorker {
    /// `None` once the worker has been told to finish.
    requests: Option<mpsc::Sender<(CopyId, String)>>,
    /// Disconnects when the thread has dropped its `System`, or died.
    replies: mpsc::Receiver<Delivery>,
    next: u64,
    busy: Option<CopyId>,
    /// Copies that ended without reaching the thread.
    refused: Vec<Delivery>,
}

impl ClipboardWorker {
    pub(crate) fn new(route: Route, mut system: impl System) -> Self {
        let (requests, incoming) = mpsc::channel::<(CopyId, String)>();
        let (outgoing, replies) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("clipboard".into())
            .spawn(move || {
                while let Ok((id, text)) = incoming.recv() {
                    let native = system.set_text(&text);
                    // After the system's: a terminal's write first can make X11 drop it.
                    let terminal = route.forward(&text, &mut system);
                    // Nobody listens only while quitting, which the next `recv` ends on.
                    let _ = outgoing.send(Delivery {
                        id,
                        native,
                        terminal,
                    });
                }
                // The handover comes first: the disconnection is what quit waits for.
                drop(system);
                drop(outgoing);
            });
        if let Err(error) = spawned {
            tracing::warn!(%error, "could not start the clipboard thread");
        }
        Self {
            requests: Some(requests),
            replies,
            next: 0,
            busy: None,
            refused: Vec::new(),
        }
    }

    fn refuse(&mut self, id: CopyId, why: &str) {
        self.refused.push(Delivery {
            id,
            native: Err(why.into()),
            terminal: TerminalCopy::NotAsked,
        });
    }
}

impl Clipboard for ClipboardWorker {
    fn copy(&mut self, text: String) -> CopyId {
        let id = CopyId(self.next);
        self.next += 1;
        if text.is_empty() {
            self.refuse(id, "nothing to copy");
        } else if self.busy.is_some() {
            self.refuse(id, "the last copy has not finished");
        } else if self
            .requests
            .as_ref()
            .is_some_and(|requests| requests.send((id, text)).is_ok())
        {
            self.busy = Some(id);
        } else {
            self.refuse(id, "the clipboard stopped working");
        }
        id
    }

    fn finished(&mut self) -> Vec<Delivery> {
        let mut finished = Vec::new();
        match self.replies.try_recv() {
            Ok(delivery) => {
                self.busy = None;
                finished.push(delivery);
            }
            Err(TryRecvError::Disconnected) => {
                if let Some(id) = self.busy.take() {
                    self.refuse(id, "the clipboard stopped working");
                }
            }
            Err(TryRecvError::Empty) => {}
        }
        // Last, as they are the newer copies.
        finished.append(&mut self.refused);
        finished
    }
}

impl Drop for ClipboardWorker {
    fn drop(&mut self) {
        self.requests = None;
        // A stuck call keeps the thread; the wait ends without it.
        let deadline = Instant::now() + HANDOVER_WAIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.replies.recv_timeout(left) {
                Ok(_) => {}
                Err(RecvTimeoutError::Disconnected | RecvTimeoutError::Timeout) => break,
            }
        }
    }
}

#[cfg(test)]
mod tests;
