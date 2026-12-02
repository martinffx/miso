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
//! and drains the results in `on`, so they land on the next event, a Tick at the latest.

use crate::agent::definitions::AgentCatalog;
use crate::agent::file_reference::is_agent_reference;
use crate::input_limits::input_fits;
use crate::skills::SkillCatalog;
use crate::ui::realm::StartupSelectionMetadata;
use crate::ui::realm::file_reference::{FileReference, FileSearch, rank_file_references};
use crate::ui::realm::layout::Measure;
use crate::ui::realm::slash::catalog::command_catalog;
use crate::ui::realm::slash::{PickerItem, PickerKind, PickerState, render_list, render_modal};
use crate::ui::realm::submit::send_submission;
use crate::ui::realm::types::{SubmissionSource, UiMsg};
use crate::ui::store::agent::{awaiting, composer_free};
use crate::ui::store::composer::CursorPlacement;
use crate::ui::store::turn::SessionTurnMemo;
use crate::ui::store::ui::{PickerKey, UiAction, picker_keys, picker_open, picker_opens, theme};
use crate::ui::store::{AgentStore, ComposerStore, Shared, UiStore};
use modal::Modal;
use std::collections::HashSet;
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

/// What the draft shows while the Command Picker is browsing: the query as typed, or the row
/// last moved to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Preview {
    Query,
    Selection,
}

/// What Enter does in the Command Picker. Built-ins take no arguments, so they run at once;
/// Skills and unmatched queries become editable Composer text.
enum Choice {
    RunBuiltin(String),
    Insert(String),
}

/// The Command Picker, with the draft the user had besides the command.
struct CommandPicker {
    state: PickerState,
    /// What follows the command in the draft. Escape puts it back, and a built-in leaves it.
    rest: String,
    preview: Preview,
    /// Values of the built-in rows; every other row is a Skill.
    builtins: HashSet<String>,
    /// The draft the Picker last wrote or read; another one is an edit to take the query from.
    synced: Arc<str>,
}

impl CommandPicker {
    /// The command text a selection commits: the highlighted row, or the literal query when
    /// nothing matches.
    fn committed_token(&self) -> String {
        match self.state.selected_item() {
            Some(item) => format!("/{} ", item.value),
            None => format!("/{}", self.state.query()),
        }
    }

    fn choice(&self) -> Choice {
        match self.state.selected_item() {
            Some(item) if self.builtins.contains(&item.value) => {
                Choice::RunBuiltin(format!("/{}", item.value))
            }
            _ => Choice::Insert(self.committed_token()),
        }
    }
}

/// What separates the command from `rest`: nothing when either side already has the space.
fn separator(token: &str, rest: &str) -> &'static str {
    if rest.is_empty()
        || token.ends_with(char::is_whitespace)
        || rest.starts_with(char::is_whitespace)
    {
        ""
    } else {
        " "
    }
}

/// The command followed by `rest`, separated by a space when needed, and the offset just after
/// the command.
fn compose(token: &str, rest: &str) -> (String, usize) {
    (
        format!("{token}{}{rest}", separator(token, rest)),
        token.chars().count(),
    )
}

/// The offset in `compose(token, rest)` after the space that follows the command, where an
/// argument is typed.
fn after_separator(token: &str, rest: &str) -> usize {
    let space = usize::from(!rest.is_empty() && !token.ends_with(char::is_whitespace));
    token.chars().count() + space
}

/// The query in `draft` up to `cursor`: what follows the `/` that starts the draft. None when
/// the draft does not start with one, or the token has a line break: the token then runs past
/// its line, which leaves the picker.
fn query_at(draft: &str, cursor: usize) -> Option<String> {
    let token: String = draft.chars().take(cursor).collect();
    if token.contains(['\n', '\r']) {
        return None;
    }
    token.strip_prefix('/').map(str::to_string)
}

/// A single-character edit that turned `before` into `after`, the cursor now at `cursor`.
enum SingleEdit {
    Insert(char),
    Delete,
}

/// How `after` differs from `before` when that is one character typed before `cursor` or one
/// deleted at it. None for anything else, such as a restoration or a paste.
fn single_edit(before: &str, after: &str, cursor: usize) -> Option<SingleEdit> {
    let without = |text: &str, at: usize| -> String {
        text.chars()
            .enumerate()
            .filter_map(|(index, ch)| (index != at).then_some(ch))
            .collect()
    };
    let (before_len, after_len) = (before.chars().count(), after.chars().count());
    if after_len == before_len + 1 && cursor >= 1 && without(after, cursor - 1) == before {
        return after.chars().nth(cursor - 1).map(SingleEdit::Insert);
    }
    (after_len + 1 == before_len && without(before, cursor) == after).then_some(SingleEdit::Delete)
}

/// The File Reference picker: `at` is where the `@` that opened it sits in the draft, and the
/// query is what has been typed after it.
struct FilePicker {
    state: PickerState,
    at: usize,
    /// The files the search found; none until it finishes.
    references: Vec<FileReference>,
    /// The draft the Picker last read; another one is an edit to take the query from.
    synced: Arc<str>,
}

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

/// Agents first, then files, as the `@` token ranks them. `./query` names a file only.
fn file_items(
    references: &[FileReference],
    catalog: Option<&AgentCatalog>,
    query: &str,
) -> Vec<PickerItem> {
    let mut ranked = catalog
        .into_iter()
        .flat_map(|catalog| catalog.definitions())
        .filter(|agent| {
            !query.starts_with("./") && agent.name.to_lowercase().contains(&query.to_lowercase())
        })
        .map(|agent| {
            let mut item = PickerItem::new(&agent.name, &agent.name, "agent");
            item.agent_badge = Some((agent.name.clone(), agent.color));
            item
        })
        .collect::<Vec<_>>();
    ranked.extend(
        rank_file_references(references, query.strip_prefix("./").unwrap_or(query))
            .into_iter()
            .map(|file| {
                let value = if is_agent_reference(&file.path, catalog) {
                    format!("./{}", file.path)
                } else {
                    file.path.clone()
                };
                PickerItem::new(value, file.path, "file")
            }),
    );
    ranked
}

impl FilePicker {
    /// Rebuilds the rows for `query` and replays it, so the ranking and the typed query agree.
    fn rebuild(&mut self, query: &str, catalog: Option<&AgentCatalog>) {
        let mut state = PickerState::new(
            PickerKind::Files,
            file_items(&self.references, catalog, query),
        );
        state.set_query(query);
        self.state = state;
    }
}

/// How a path is written after the `@`: quoted when a terminator would end the token early.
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

fn reference_token(path: &str) -> String {
    let needs_quotes = path.chars().any(|character| {
        character.is_whitespace()
            || matches!(character, ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}')
    }) && !path.contains('"');
    if needs_quotes {
        format!("@\"{path}\"")
    } else {
        format!("@{path}")
    }
}

/// The draft with the `@` token before `cursor` replaced by a reference to `path`, and where the
/// cursor goes. None when no `@` starts a word before the cursor, or when the replacement would
/// grow the draft past the input limit.
fn with_reference(draft: &str, cursor: usize, path: &str) -> Option<(String, usize)> {
    let chars = draft.chars().collect::<Vec<_>>();
    let cursor = cursor.min(chars.len());
    let start = (0..cursor)
        .rev()
        .find(|&index| chars[index] == '@' && (index == 0 || chars[index - 1].is_whitespace()))?;
    let replacement = format!("{} ", reference_token(path));
    let text = format!(
        "{}{replacement}{}",
        chars[..start].iter().collect::<String>(),
        chars[cursor..].iter().collect::<String>(),
    );
    // An insert that would pass the input limit shows no limit line: the draft stays.
    if !input_fits(&text) && text.chars().count() >= chars.len() {
        return None;
    }
    Some((text, start + replacement.chars().count()))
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

    /// Whether the open picker is a Modal, which hides the Composer.
    pub(crate) fn is_modal(&self) -> bool {
        matches!(self.shown(), Some(Open::Modal(_)))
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

    /// Takes in the files a finished search delivered. Only the latest search counts, and only
    /// while the File Reference picker is still open: its rows are rebuilt with the query typed
    /// so far.
    fn drain_search(&mut self) {
        while let Ok((generation, files)) = self.results.try_recv() {
            let Some(files) = self.search.finished(generation, files) else {
                continue;
            };
            if let Some(Open::Files(picker)) = &mut self.open {
                picker.references = files;
                let query = picker.state.query().to_string();
                picker.rebuild(&query, self.catalog.as_deref());
            }
        }
    }

    /// Opens the File Reference picker on the `@` just before the cursor, and starts the search.
    /// Nothing opens when that is not an `@`; the request is then withdrawn (`sync`).
    fn open_files(&mut self) {
        let (draft, cursor) = {
            let composer = self.composer.borrow();
            (composer.draft().clone(), composer.cursor())
        };
        let Some(at) = cursor.checked_sub(1) else {
            return;
        };
        if draft.chars().nth(at) != Some('@') {
            return;
        }
        let found = self.found.clone();
        self.search.start(
            self.workspace.clone(),
            self.git_timeout,
            move |generation, files| {
                let _ = found.send((generation, files));
            },
        );
        let mut items = file_items(&[], self.catalog.as_deref(), "");
        items.push(PickerItem::new("", "scanning files", ""));
        self.open = Some(Open::Files(FilePicker {
            state: PickerState::new(PickerKind::Files, items),
            at,
            references: Vec::new(),
            synced: draft,
        }));
    }

    /// Opens the Command Picker on the draft: the token at the cursor is the query, and what
    /// follows it is the draft to put back. A draft with no token has the `/` written ahead of it.
    /// Opening on a recalled history entry leaves browsing: the draft is edited.
    fn open_commands(&mut self) {
        let (draft, cursor) = {
            let composer = self.composer.borrow();
            (composer.draft().clone(), composer.cursor())
        };
        // A multi-line draft has no command token to browse: nothing opens.
        if draft.contains(['\n', '\r']) {
            return;
        }
        let (query, rest) = match query_at(&draft, cursor) {
            Some(query) => {
                let tail: String = draft.chars().skip(cursor).collect();
                (query, tail)
            }
            None => (String::new(), draft.to_string()),
        };
        let catalog = command_catalog(&self.skills);
        let mut state = PickerState::new(PickerKind::Commands, catalog.items);
        state.set_query(&query);
        self.open = Some(Open::Commands(CommandPicker {
            state,
            rest,
            preview: Preview::Query,
            builtins: catalog.builtins,
            synced: Arc::from(""),
        }));
        self.write(format!("/{query}"));
    }

    /// Shows `token` in the draft ahead of the rest, with the cursor after it.
    fn write(&mut self, token: String) {
        let Some(Open::Commands(picker)) = self.open.as_mut() else {
            return;
        };
        let (text, cursor) = compose(&token, &picker.rest);
        let mut composer = self.composer.borrow_mut();
        composer.preview(&text, CursorPlacement::AfterToken(cursor));
        picker.synced = composer.draft().clone();
    }

    /// When the draft is not the one the Picker last wrote or read, the Composer edited it: the
    /// query is what the draft now says. A draft that no longer has the trigger closes the picker.
    fn read_edit(&mut self) {
        let (draft, cursor) = {
            let composer = self.composer.borrow();
            (composer.draft().clone(), composer.cursor())
        };
        match self.open.as_ref() {
            Some(Open::Commands(picker)) if !Arc::ptr_eq(&draft, &picker.synced) => {
                self.read_command_edit(&draft, cursor);
            }
            Some(Open::Files(picker)) if !Arc::ptr_eq(&draft, &picker.synced) => {
                self.read_file_edit(&draft, cursor);
            }
            _ => {}
        }
    }

    fn read_command_edit(&mut self, draft: &Arc<str>, cursor: usize) {
        let Some(Open::Commands(picker)) = self.open.as_ref() else {
            return;
        };
        let query = match picker.preview {
            Preview::Query => query_at(draft, cursor),
            // The preview is not the query: a character typed or one deleted applies to the
            // query the user had typed. Any other change (a restoration, a paste) leaves.
            Preview::Selection => {
                let mut query = picker.state.query().to_string();
                if **draft == *picker.synced {
                    Some(query)
                } else {
                    match single_edit(&picker.synced, draft, cursor) {
                        Some(SingleEdit::Insert(ch)) => {
                            query.push(ch);
                            Some(query)
                        }
                        Some(SingleEdit::Delete) => query.pop().map(|_| query),
                        None => None,
                    }
                }
            }
        };
        let Some(query) = query else {
            self.close();
            return;
        };
        if let Some(Open::Commands(picker)) = self.open.as_mut() {
            picker.state.set_query(&query);
            picker.preview = Preview::Query;
        }
        self.write(format!("/{query}"));
    }

    /// The query is what was typed between the `@` and the cursor, without its line breaks
    /// (newlines pasted after the `@` are ignored). A draft whose `@` is gone, or that the cursor has gone back past, closes the picker.
    fn read_file_edit(&mut self, draft: &Arc<str>, cursor: usize) {
        let Some(Open::Files(picker)) = self.open.as_mut() else {
            return;
        };
        let chars = draft.chars().collect::<Vec<_>>();
        if chars.get(picker.at) != Some(&'@') || cursor <= picker.at {
            self.close();
            return;
        }
        picker.synced = draft.clone();
        let query = chars[picker.at + 1..cursor.min(chars.len())]
            .iter()
            .filter(|ch| !matches!(ch, '\n' | '\r'))
            .collect::<String>();
        if query != picker.state.query() {
            picker.rebuild(&query, self.catalog.as_deref());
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

    /// Enter in the Command Picker: a built-in is sent to the Agent and the user's own draft
    /// stays; anything else becomes editable text in the draft. In the File Reference picker the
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

    fn select_command(&mut self, picker: CommandPicker) {
        match picker.choice() {
            Choice::Insert(token) => {
                let (text, _) = compose(&token, &picker.rest);
                let cursor = after_separator(&token, &picker.rest);
                self.composer
                    .borrow_mut()
                    .edit(&text, CursorPlacement::AfterToken(cursor).offset(&text));
            }
            Choice::RunBuiltin(text) => {
                self.put_back(&picker.rest);
                send_submission(
                    &self.agent,
                    &self.ui,
                    &self.turn,
                    &self.composer,
                    text,
                    SubmissionSource::Picker,
                );
            }
        }
    }

    /// Replaces the `@` token before the cursor with a reference to `path`.
    fn insert_reference(&mut self, path: &str) {
        let mut composer = self.composer.borrow_mut();
        let replaced = with_reference(composer.draft(), composer.cursor(), path);
        if let Some((text, cursor)) = replaced {
            composer.edit(&text, cursor);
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

    /// A restoration that lands while a picker is open is lost at once: this overwrites
    /// the draft.
    fn put_back(&mut self, draft: &str) {
        self.composer
            .borrow_mut()
            .edit(draft, CursorPlacement::Start.offset(draft));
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

mod modal;
#[cfg(test)]
mod tests;
