//! The terminal UI: [`run`] takes the Agent Store and draws Miso until the user quits.

use std::io;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use miso_core::config::ThemeName;
use miso_core::definitions::AgentCatalog;
use miso_ui_components::exit_summary::ResumableSession;
use miso_ui_store::AgentStore;
use ratatui::text::Line;

mod realm;
mod session_picker;

pub use miso_ui_components::exit_summary;
pub use miso_ui_views::{LoadWarning, PickStores, StartupSelectionMetadata, picker_model_name};
pub use realm::{CrashReports, clear_if_herdr, flush_log_with, restore_terminal_modes};
pub use realm::{Handover, Relaunch, Restored, resume_command};
pub use session_picker::{Row as SessionPickerRow, pick as pick_session};

/// What a run of the UI is given besides the Agent Store.
pub struct Options {
    pub theme: ThemeName,
    /// What the banner and panels show.
    pub selection_metadata: StartupSelectionMetadata,
    /// The Agent Catalog the Picker lists.
    pub catalog: Arc<AgentCatalog>,
    /// Set from outside to quit the UI, even with an unsent draft.
    pub quit: Arc<AtomicBool>,
    /// Writes rows of the transcript to the shell, when `flush_on_exit` asks for them.
    pub print: Print,
    /// What lets the UI replace itself with another build; none where it cannot.
    pub relaunch: Option<Relaunch>,
}

pub type Print = Box<dyn FnMut(&[Line<'static>]) -> io::Result<()> + Send>;

/// What there is to print once the terminal is restored, in this order.
pub struct AtQuit {
    /// Whether any of the transcript was printed, which is done by the time of this.
    pub printed: bool,
    /// The banner's header with the selection in force at quit.
    pub header: Vec<Line<'static>>,
    /// The root Session that can be resumed.
    pub session: Option<ResumableSession>,
}

/// Runs the UI until the user quits, then says what there is to print. It blocks, so a caller on
/// an async runtime runs it on a blocking thread.
pub fn run(agent: AgentStore, options: Options) -> io::Result<AtQuit> {
    let Options {
        theme,
        selection_metadata,
        catalog,
        quit,
        mut print,
        relaunch,
    } = options;
    let mut runtime = realm::Runtime::new_with_io(agent, theme, selection_metadata)?;
    runtime.set_agent_catalog(catalog);
    runtime.set_external_quit(quit);
    if let Some(relaunch) = relaunch {
        runtime.set_relaunch(relaunch);
    }
    runtime.run()?;
    // The terminal is restored by now, so what is printed is seen.
    let mut printed = false;
    let flushed = runtime.exit_transcript(&mut |rows| {
        printed |= !rows.is_empty();
        print(rows)
    });
    if let Err(error) = flushed {
        tracing::warn!(%error, "failed to print the transcript");
    }
    Ok(AtQuit {
        printed,
        header: runtime.exit_header(),
        session: runtime.resumable_session(),
    })
}
