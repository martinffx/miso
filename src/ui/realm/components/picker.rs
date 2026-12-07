//! The Picker: the list of choices drawn where the Status Bar sits while a picker is open. It
//! is set up by an open request in the UI Store, in `on` and never in its draw.
//!
//! A Modal (Help, Agents, Models, Modes, Themes, Providers; `modal.rs`) takes the keys from the
//! derived Screen: while the Picker has the focus it reads them in `on` and acts on the stores
//! itself. The two below are Composer Pickers and leave the keys with the Composer.
//!
//! The Command Picker (`/`) and the File Reference picker (`@`) are Composer Pickers. The
//! Composer keeps the keyboard and edits the draft; it forwards Up, Down, Enter, Esc, Ctrl-N and
//! Ctrl-P as UI Store requests. The Command Picker reads its query from the draft token at the
//! Composer Store's cursor, and shows what it is browsing by writing the token back, ahead of
//! what the user had in the draft. The File Reference picker reads its query from what follows
//! its `@`, and writes the chosen reference over it. It owns the File Reference search worker
//! and drains the results in `on`, so they land on the next event, a Tick at the latest. Behind the
//! Daemon the Agent Store has the Daemon scan the root's Workspace Root instead, and the Picker ranks
//! what it sends.

use crate::agent::definitions::AgentCatalog;
use crate::skills::SkillCatalog;
use crate::ui::realm::StartupSelectionMetadata;
use crate::ui::realm::file_reference::{FileReference, FileSearch};
use crate::ui::realm::layout::Measure;
use crate::ui::realm::slash::{PickerState, render_list, render_modal};
use crate::ui::realm::types::UiMsg;
use crate::ui::store::agent::{awaiting, composer_free};
use crate::ui::store::turn::SessionTurnMemo;
use crate::ui::store::ui::PickerKind;
use crate::ui::store::ui::{PickerKey, UiAction, picker_keys, picker_open, picker_opens, theme};
use crate::ui::store::{AgentStore, ComposerStore, Shared, UiStore};
use composer_picker::{CommandPicker, FilePicker, Preview};
use modal::Modal;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::{Event, Key, KeyEvent, KeyModifiers, NoUserEvent};
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::state::State;

/// The open picker. At most one is open.
enum Open {
    Commands(CommandPicker),
    Files(FilePicker),
    Modal(Modal),
}

impl Open {
    /// The kind the UI Store's request names.
    fn requested(&self) -> PickerKind {
        match self {
            Self::Commands(_) => PickerKind::Commands,
            Self::Files(_) => PickerKind::Files,
            Self::Modal(modal) => modal.requested(),
        }
    }

    fn state(&self) -> &PickerState {
        match self {
            Self::Commands(picker) => &picker.state,
            Self::Files(picker) => &picker.state,
            Self::Modal(modal) => modal.state(),
        }
    }
}

/// The picker key a key stands for: Ctrl-C and Esc close, an unmodified Enter selects, Up and
/// Ctrl-P go to the previous row, Down and Ctrl-N to the next; `None` for any other key.
pub(crate) fn picker_key(key: &KeyEvent) -> Option<PickerKey> {
    let is_ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let is_modified = key
        .modifiers
        .intersects(KeyModifiers::SHIFT | KeyModifiers::CONTROL | KeyModifiers::ALT);
    match key.code {
        Key::Char('c' | 'C') if is_ctrl => Some(PickerKey::Close),
        Key::Enter if !is_modified => Some(PickerKey::Select),
        Key::Esc => Some(PickerKey::Close),
        Key::Up => Some(PickerKey::Previous),
        Key::Char('p' | 'P') if is_ctrl => Some(PickerKey::Previous),
        Key::Down => Some(PickerKey::Next),
        Key::Char('n' | 'N') if is_ctrl => Some(PickerKey::Next),
        _ => None,
    }
}

pub(crate) struct Picker {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    composer: Shared<ComposerStore>,
    turn: Shared<SessionTurnMemo>,
    skills: Arc<SkillCatalog>,
    /// How many open requests have been acted on.
    opens_seen: u64,
    open: Option<Open>,
    /// The Agents the `@` token can name.
    catalog: Option<Arc<AgentCatalog>>,
    /// The File Reference search worker, and where it scans and reports.
    search: FileSearch,
    /// What the Modal catalogs start from before the Agent publishes a Session.
    startup: StartupSelectionMetadata,
    /// Whether the Picker has the keyboard.
    focused: bool,
    workspace: PathBuf,
    git_timeout: Duration,
    found: Sender<(u64, Vec<FileReference>)>,
    results: Receiver<(u64, Vec<FileReference>)>,
}

impl Picker {
    pub(crate) fn new(
        agent: Shared<AgentStore>,
        ui: Shared<UiStore>,
        composer: Shared<ComposerStore>,
        turn: Shared<SessionTurnMemo>,
        skills: Arc<SkillCatalog>,
        startup: StartupSelectionMetadata,
    ) -> Self {
        let (found, results) = channel();
        Self {
            agent,
            ui,
            composer,
            turn,
            skills,
            opens_seen: 0,
            open: None,
            catalog: None,
            search: FileSearch::new(false),
            startup,
            focused: false,
            workspace: PathBuf::new(),
            git_timeout: Duration::ZERO,
            found,
            results,
        }
    }

    /// Has the File Reference picker scan `workspace`, giving git `git_timeout`, on a worker
    /// thread when `spawn` is set. Without it a search is numbered but never scanned.
    pub(crate) fn with_file_search(
        mut self,
        workspace: PathBuf,
        git_timeout: Duration,
        spawn: bool,
    ) -> Self {
        self.search = FileSearch::new(spawn);
        self.workspace = workspace;
        self.git_timeout = git_timeout;
        self
    }

    pub(crate) fn set_agent_catalog(&mut self, catalog: Arc<AgentCatalog>) {
        self.catalog = Some(catalog);
    }

    /// The open picker, unless the UI Store no longer asks for it (a prompt took the screen, or
    /// something closed it): it is then closed to the layout and the draw at once, and the Picker
    /// takes the request in on its next event.
    fn shown(&self) -> Option<&Open> {
        let open = self.open.as_ref()?;
        (self.ui.borrow().select(picker_open) == Some(open.requested())).then_some(open)
    }

    /// Takes in what the UI Store asked for since the last event: an open request, the draft the
    /// user edited, the keys the Composer forwarded, and the files the search found.
    fn sync(&mut self) {
        self.drain_search();
        let (opens, requested) = {
            let ui = self.ui.borrow();
            (ui.select(picker_opens), ui.select(picker_open))
        };
        if opens != self.opens_seen {
            self.opens_seen = opens;
            self.open = None;
            match requested {
                // Keys queued behind the one that showed a prompt, or a submission awaiting an
                // answer, can still ask: the prompt owns the keys, so nothing opens.
                Some(_) if !composer_free(self.agent.borrow().state()) => {}
                Some(PickerKind::Commands) => self.open_commands(),
                Some(PickerKind::Files) => self.open_files(),
                Some(kind) => self.open_modal(kind),
                None => {}
            }
            if self.open.is_none() && requested.is_some() {
                // Nothing opened (no `@` before the cursor, no children, a prompt): the request
                // is withdrawn, so the Composer does not route its keys to a picker that is not
                // there.
                self.ui.borrow_mut().dispatch(UiAction::ClosePicker);
            }
        } else if self.open.as_ref().map(Open::requested) != requested {
            // Closed elsewhere, such as by a prompt that took the screen.
            self.close();
        }
        if self.open.is_none() {
            return;
        }
        self.refresh_agents();
        self.read_edit();
        let keys = self.ui.borrow().select(picker_keys);
        for key in &keys {
            self.apply(*key);
        }
        if !keys.is_empty() {
            self.ui
                .borrow_mut()
                .dispatch(UiAction::PickerKeysHandled(keys.len()));
        }
    }

    /// Does what `key` asks of the open picker.
    fn apply(&mut self, key: PickerKey) {
        match key {
            PickerKey::Next => self.step(PickerState::select_next),
            PickerKey::Previous => self.step(PickerState::select_previous),
            PickerKey::Select => self.select(),
            PickerKey::Close => self.close(),
        }
    }

    /// Moves the highlight and, in the Command Picker, shows the row in the draft.
    fn step(&mut self, move_selection: fn(&mut PickerState)) {
        match self.open.as_mut() {
            Some(Open::Commands(picker)) => {
                move_selection(&mut picker.state);
                picker.preview = Preview::Selection;
                let token = picker.committed_token();
                self.write(token);
            }
            Some(Open::Files(picker)) => move_selection(&mut picker.state),
            Some(Open::Modal(modal)) => modal.step(move_selection),
            None => {}
        }
    }

    /// Enter in the Command Picker: a pure-UI built-in opens locally and sends nothing, any
    /// other built-in is sent to the Agent, and the user's own draft stays; anything else becomes editable text in the draft. In the File Reference picker the
    /// row replaces the `@` token; the loading row, or no row, only closes it.
    fn select(&mut self) {
        if awaiting(self.agent.borrow().state()).is_some() {
            return;
        }
        if matches!(self.open, Some(Open::Modal(_))) {
            return self.select_modal();
        }
        let Some(open) = self.open.take() else {
            return;
        };
        self.ui.borrow_mut().dispatch(UiAction::ClosePicker);
        match open {
            Open::Commands(picker) => self.select_command(picker),
            Open::Files(picker) => {
                self.search.cancel();
                if let Some(item) = picker.state.selected_item().filter(|i| !i.value.is_empty()) {
                    self.insert_reference(&item.value);
                }
            }
            Open::Modal(_) => {}
        }
    }

    /// Dismisses the picker. The Command Picker puts the user's draft back, cursor at the start;
    /// the File Reference picker leaves what was typed.
    fn close(&mut self) {
        let Some(open) = self.open.take() else {
            return;
        };
        self.ui.borrow_mut().dispatch(UiAction::ClosePicker);
        match open {
            Open::Commands(picker) => self.put_back(&picker.rest),
            Open::Files(_) => self.search.cancel(),
            Open::Modal(_) => {}
        }
    }

    /// Delivers `files` as a search with `generation` would, for a test with no worker.
    #[cfg(test)]
    pub(crate) fn deliver_search(&self, generation: u64, files: Vec<FileReference>) {
        let _ = self.found.send((generation, files));
    }

    #[cfg(test)]
    pub(crate) fn search_generation(&self) -> u64 {
        self.search.generation()
    }

    #[cfg(test)]
    pub(crate) fn search_cancelled(&self) -> bool {
        self.search.is_cancelled()
    }
}

impl Measure for Picker {
    /// Rows the picker wants: a row per match, at least one while it is open; none when closed.
    /// Help has a fixed body.
    fn desired_height(&mut self, _width: u16) -> u16 {
        match self.shown() {
            None => 0,
            Some(open) => {
                let rows = match open.state().kind() {
                    PickerKind::Help => 3,
                    _ => open.state().visible_items().len().max(1),
                };
                u16::try_from(rows).unwrap_or(u16::MAX)
            }
        }
    }
}

impl Component for Picker {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        if let Some(open) = self.shown() {
            let theme = self.ui.borrow().select(theme);
            match open {
                Open::Modal(_) => render_modal(frame, area, open.state(), &theme),
                _ => render_list(frame, area, open.state(), &theme),
            }
        }
    }

    fn query<'a>(&'a self, _attr: Attribute) -> Option<QueryResult<'a>> {
        None
    }

    /// The application tells the Picker whether it has the keyboard, which the Screen gives it
    /// while a Modal is open.
    fn attr(&mut self, attr: Attribute, value: AttrValue) {
        if attr == Attribute::Focus
            && let AttrValue::Flag(focused) = value
        {
            self.focused = focused;
        }
    }

    fn state(&self) -> State {
        State::None
    }

    fn perform(&mut self, cmd: Cmd) -> CmdResult {
        CmdResult::Invalid(cmd)
    }
}

impl AppComponent<UiMsg, NoUserEvent> for Picker {
    /// Sets itself up from the stores, then, while it has the keyboard, reads the key. A Modal
    /// is focused only after the event that asked for it, so that key is the Composer's.
    fn on(&mut self, ev: &Event<NoUserEvent>) -> Option<UiMsg> {
        self.sync();
        // A key in the one frame after a Modal was asked for that cannot open (`/agents` with no
        // children) is dropped: the request is withdrawn here, so nothing is open to read it.
        if let Event::Keyboard(key) = ev
            && self.focused
        {
            self.modal_key(key);
        }
        None
    }
}

mod composer_picker;
mod modal;
#[cfg(test)]
mod tests;
