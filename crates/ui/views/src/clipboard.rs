//! The clipboard the Transcript copies to and the Runtime drains; the application supplies the
//! worker behind it.
//!
//! Derived from OpenAI Codex, `codex-rs/tui/src/clipboard_copy.rs` and `clipboard_copy/worker.rs`
//! at commit af74524125 (Apache-2.0, see `LICENSE-CODEX`). Modified for Miso: only what the Views
//! need of the copy is here.

use miso_ui_components::transcript::selection::Copied;
use miso_ui_store::Shared;
use miso_ui_store::ui::CopyId;

pub trait Clipboard {
    /// Starts copying `copied` and returns at once; `finished` answers under the returned id.
    fn copy(&mut self, copied: Copied) -> CopyId;

    /// The copies that ended since the last call.
    fn finished(&mut self) -> Vec<Delivery>;
}

/// The clipboard the Runtime drains and the Transcript copies to; `None` outside Fullscreen Mode.
pub type SharedClipboard = Shared<Option<Box<dyn Clipboard>>>;

/// A copy the clipboard is done with. The terminal may still have to be written.
#[derive(Debug, PartialEq, Eq)]
pub struct Delivery {
    pub id: CopyId,
    /// Whether the system's clipboard took the text, else why not.
    pub native: Result<(), String>,
    pub terminal: TerminalCopy,
}

/// The second way a copy goes, towards the terminal the user sits at.
#[derive(Debug, PartialEq, Eq)]
pub enum TerminalCopy {
    /// Miso runs on the user's own machine, or nothing was copied.
    NotAsked,
    /// tmux took the text.
    Taken,
    /// This sequence is for the terminal.
    Write(String),
    /// The text cannot go this way, for this reason.
    Refused(String),
}
