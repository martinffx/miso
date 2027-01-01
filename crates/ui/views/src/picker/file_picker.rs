//! The File Reference picker (`@`): it ranks the Agents and the files the Daemon found for what
//! follows the `@` in the draft, shows the highlighted one there, and writes the chosen reference
//! over it. Only the token that starts at its `@` is ever rewritten.

use super::complete::{Completion, Draft, Lone, Search, complete};
use super::composer_picker::{SingleEdit, separator, single_edit};
use super::{Open, Picker};
use crate::file_reference::{FileReference, matching_file_references, rank_file_references};
use crate::ranking::matched;
use crate::slash::{PickerItem, PickerState};
use chrono::Utc;
use miso_core::definitions::{AgentCatalog, AgentDefinition};
use miso_core::file_path::is_agent_reference;
use miso_core::frecency::Scores;
use miso_core::input_limits::input_fits;
use miso_ui_store::ComposerStore;
use miso_ui_store::agent::awaiting;
use miso_ui_store::ui::PickerKind;
use std::ops::Range;
use std::sync::Arc;

/// The File Reference picker: `at` is where the `@` that opened it sits in the draft, and the
/// query is what has been typed after it.
pub(super) struct FilePicker {
    pub(super) state: PickerState,
    at: usize,
    /// Where the token at `at` ends in `synced`.
    end: usize,
    shown: Shown,
    files: FileList,
    /// The file Picks, as they were when the Picker opened.
    scores: Scores,
    /// The draft the Picker last wrote or read; another one is an edit to take in.
    pub(super) synced: Arc<str>,
}

/// What the draft holds from the `@` on.
enum Shown {
    /// What was typed.
    Query,
    /// A reference to `row`, written over the `typed` token.
    Row {
        row: PickerItem,
        typed: String,
        /// Whether a space was added to keep the reference apart from the text after it.
        gap: bool,
    },
}

/// The files the search found, once it has finished.
enum FileList {
    Scanning,
    Found(Vec<FileReference>),
}

/// What an edit of the draft does to the Picker.
enum Edited {
    Stays,
    /// It closes, having accepted the row it carries.
    Closes(Option<PickerItem>),
}

/// The Agents `query` names. `./query` names a file only.
fn matching_agents<'a>(
    catalog: Option<&'a AgentCatalog>,
    query: &str,
) -> impl Iterator<Item = &'a AgentDefinition> {
    let wanted = query.to_lowercase();
    let files_only = query.starts_with("./");
    catalog
        .into_iter()
        .flat_map(|catalog| catalog.definitions())
        .filter(move |agent| !files_only && agent.name.to_lowercase().contains(&wanted))
}

/// Agents first, then files, as the `@` token ranks them. `./query` names a file only.
pub(super) fn file_items(
    references: &[FileReference],
    catalog: Option<&AgentCatalog>,
    query: &str,
    scores: &Scores,
) -> Vec<PickerItem> {
    let mut ranked = matching_agents(catalog, query)
        .map(|agent| {
            let mut item = PickerItem::new(&agent.name, &agent.name, "agent");
            item.agent_badge = Some((agent.name.clone(), agent.color));
            item
        })
        .collect::<Vec<_>>();
    let path_query = query.strip_prefix("./").unwrap_or(query);
    ranked.extend(
        rank_file_references(references, path_query, scores)
            .into_iter()
            .map(|file| {
                let value = if is_agent_reference(&file.path, catalog) {
                    format!("./{}", file.path)
                } else {
                    file.path.clone()
                };
                let mut item = PickerItem::new(value, file.path, "file");
                item.marks = matched(path_query, &item.label);
                item
            }),
    );
    ranked
}

/// How a path is written after the `@`: quoted when a terminator would end the token early.
pub(super) fn reference_token(path: &str) -> String {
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

/// The value of the row that stands for a search still running: nothing to preview or pick.
const NO_VALUE: &str = "";

/// The rows for `query`, and the loading row while more files may come.
fn rows(
    files: &FileList,
    catalog: Option<&AgentCatalog>,
    query: &str,
    scores: &Scores,
) -> Vec<PickerItem> {
    match files {
        FileList::Found(references) => file_items(references, catalog, query, scores),
        FileList::Scanning => {
            let mut items = file_items(&[], catalog, query, scores);
            items.push(PickerItem::new(NO_VALUE, "scanning files", ""));
            items
        }
    }
}

/// `draft` with the characters in `range` replaced by `with`.
fn splice(draft: &str, range: Range<usize>, with: &str) -> String {
    let head = draft.chars().take(range.start);
    let tail = draft.chars().skip(range.end);
    head.chain(with.chars()).chain(tail).collect()
}

/// The query of a typed token: what follows its `@`, without line breaks.
fn query_of(token: &str) -> String {
    token
        .chars()
        .skip(1)
        .filter(|ch| !matches!(ch, '\n' | '\r'))
        .collect()
}

impl FilePicker {
    /// A picker on the `@` at `at` of `draft`, its search just started.
    fn new(draft: Arc<str>, at: usize, catalog: Option<&AgentCatalog>, scores: Scores) -> Self {
        let files = FileList::Scanning;
        Self {
            state: PickerState::new(PickerKind::Files, rows(&files, catalog, "", &scores)),
            at,
            end: at + 1,
            shown: Shown::Query,
            files,
            scores,
            synced: draft,
        }
    }

    /// Rebuilds the rows for `query`, unless they are already for it, and replays it, so the
    /// ranking and the typed query agree.
    fn rebuild(&mut self, query: &str, catalog: Option<&AgentCatalog>) {
        if query == self.state.query() {
            return;
        }
        let items = rows(&self.files, catalog, query, &self.scores);
        let mut state = PickerState::new(PickerKind::Files, items);
        state.set_query(query);
        self.state = state;
    }

    /// Takes in the files the search found, keeping the highlighted row.
    fn found(&mut self, references: Vec<FileReference>, catalog: Option<&AgentCatalog>) {
        self.files = FileList::Found(references);
        let items = rows(&self.files, catalog, self.state.query(), &self.scores);
        self.state.replace_items(items);
    }

    /// What the Picker put or read in the draft: the token, and the space it added after it.
    fn owned(&self) -> Range<usize> {
        let gap = matches!(self.shown, Shown::Row { gap: true, .. });
        self.at..self.end + usize::from(gap)
    }

    /// The token as the draft has it now.
    fn token(&self) -> String {
        let chars = self.synced.chars().skip(self.at);
        chars.take(self.end - self.at).collect()
    }

    /// The token as it was typed.
    fn typed(&self) -> String {
        match &self.shown {
            Shown::Query => self.token(),
            Shown::Row { typed, .. } => typed.clone(),
        }
    }

    /// Whether the input limit allows `with` in place of what the Picker owns.
    fn fits(&self, with: &str) -> bool {
        let text = splice(&self.synced, self.owned(), with);
        input_fits(&text) || text.chars().count() < self.synced.chars().count()
    }

    /// Writes `with` over what the Picker owns, the cursor after its first `cursor` characters,
    /// which are the token from now on. The caller sets `shown` to match.
    fn write(&mut self, composer: &mut ComposerStore, with: &str, cursor: usize) {
        let text = splice(&self.synced, self.owned(), with);
        composer.edit(&text, self.at + cursor);
        self.synced = composer.draft().clone();
        self.end = self.at + cursor;
    }

    /// Shows the highlighted row in the draft, unless that would pass the input limit.
    fn preview(&mut self, composer: &mut ComposerStore) {
        let Some(row) = self.state.selected_item() else {
            return;
        };
        if row.value == NO_VALUE {
            return;
        }
        let row = row.clone();
        let reference = reference_token(&row.value);
        let after: String = self.synced.chars().skip(self.owned().end).collect();
        let gap = separator(&reference, &after);
        let with = format!("{reference}{gap}");
        if !self.fits(&with) {
            return;
        }
        let typed = self.typed();
        self.write(composer, &with, reference.chars().count());
        self.shown = Shown::Row {
            row,
            typed,
            gap: !gap.is_empty(),
        };
    }

    /// Writes `typed` as the token, the cursor after it, and ranks for it.
    fn show_query(
        &mut self,
        composer: &mut ComposerStore,
        typed: &str,
        catalog: Option<&AgentCatalog>,
    ) {
        self.write(composer, typed, typed.chars().count());
        self.shown = Shown::Query;
        self.rebuild(&query_of(typed), catalog);
    }

    /// Puts the typed token back over a preview, if the draft is still the one the Picker wrote.
    pub(super) fn restore(&mut self, composer: &mut ComposerStore) {
        if matches!(self.shown, Shown::Row { .. }) && **composer.draft() == *self.synced {
            let typed = self.typed();
            self.write(composer, &typed, typed.chars().count());
            self.shown = Shown::Query;
        }
    }

    /// Writes a reference to `path` and a space over the token, and says whether it did: an
    /// insert that would pass the input limit shows no limit line, and the draft stays.
    pub(super) fn insert(&mut self, composer: &mut ComposerStore, path: &str) -> bool {
        let with = format!("{} ", reference_token(path));
        if !self.fits(&with) {
            return false;
        }
        self.write(composer, &with, with.chars().count());
        self.shown = Shown::Query;
        true
    }

    /// Takes in a draft another writer left, with the cursor where it left it.
    fn read(&mut self, composer: &mut ComposerStore, catalog: Option<&AgentCatalog>) -> Edited {
        let (draft, cursor) = (composer.draft().clone(), composer.cursor());
        if matches!(self.shown, Shown::Query) {
            return self.read_query(draft, cursor, catalog);
        }
        if *draft == *self.synced {
            self.synced = draft;
            return Edited::Stays;
        }
        // The preview is not the query: a character typed after it, or one deleted from its end,
        // applies to what the user had typed.
        let mut typed = self.typed();
        match single_edit(&self.synced, &draft, cursor) {
            Some(SingleEdit::Insert(' ')) if cursor == self.end + 1 => {
                return self.accept_previewed(composer);
            }
            Some(SingleEdit::Insert(ch))
                if cursor == self.end + 1 && !matches!(ch, '\n' | '\r') =>
            {
                typed.push(ch);
                // As the editor refuses a character past the limit.
                if !self.fits(&typed) {
                    typed.pop();
                }
            }
            Some(SingleEdit::Delete) if cursor + 1 == self.end => {
                typed.pop();
            }
            // A paste, a newline, restored text: the draft stays as it now is.
            _ => return Edited::Closes(self.previewed()),
        }
        if typed.is_empty() {
            // The `@` itself was deleted.
            self.write(composer, "", 0);
            self.shown = Shown::Query;
            return Edited::Closes(None);
        }
        self.show_query(composer, &typed, catalog);
        Edited::Stays
    }

    /// The query is what was typed between the `@` and the cursor, without its line breaks
    /// (newlines pasted after the `@` are ignored). A draft whose `@` is gone, that the cursor
    /// has gone back past, or that changed ahead of the token, closes the picker.
    fn read_query(
        &mut self,
        draft: Arc<str>,
        cursor: usize,
        catalog: Option<&AgentCatalog>,
    ) -> Edited {
        let chars = draft.chars().collect::<Vec<_>>();
        let cursor = cursor.min(chars.len());
        if chars.get(self.at) != Some(&'@')
            || cursor <= self.at
            || !self
                .synced
                .chars()
                .take(self.at)
                .eq(chars[..self.at].iter().copied())
        {
            return Edited::Closes(None);
        }
        self.synced = draft;
        self.end = cursor;
        self.rebuild(&query_of(&self.token()), catalog);
        Edited::Stays
    }

    fn previewed(&self) -> Option<PickerItem> {
        match &self.shown {
            Shown::Query => None,
            Shown::Row { row, .. } => Some(row.clone()),
        }
    }

    /// Accepts the previewed row as a space does, which leaves the draft as Enter would.
    fn accept_previewed(&mut self, composer: &mut ComposerStore) -> Edited {
        let row = self.previewed();
        let with = format!("{} ", self.token());
        self.write(composer, &with, with.chars().count());
        self.shown = Shown::Query;
        Edited::Closes(row)
    }

    /// Moves the highlight, passing the loading row, and shows the row it lands on.
    fn step(&mut self, composer: &mut ComposerStore, move_selection: fn(&mut PickerState)) {
        move_selection(&mut self.state);
        if self
            .state
            .selected_item()
            .is_some_and(|row| row.value == NO_VALUE)
        {
            move_selection(&mut self.state);
        }
        self.preview(composer);
    }

    /// What Tab does, over every match and not only those listed.
    fn completion(&self, catalog: Option<&AgentCatalog>) -> Completion {
        let query = self.state.query();
        let wanted = query.strip_prefix("./").unwrap_or(query);
        let (references, search) = match &self.files {
            FileList::Scanning => (&[][..], Search::Running),
            FileList::Found(references) => (&references[..], Search::Done(Lone::Accept)),
        };
        let agents = matching_agents(catalog, query).map(|agent| agent.name.as_str());
        let paths = matching_file_references(references, wanted, &self.scores)
            .map(|file| file.path.as_str());
        let draft = match self.shown {
            Shown::Query => Draft::Query {
                moved: self.state.selected() != 0,
            },
            Shown::Row { .. } => Draft::Row,
        };
        complete(wanted, agents.chain(paths), draft, search)
    }

    /// Replaces the typed query with the longer `wanted`, keeping a `./`.
    fn extend(
        &mut self,
        composer: &mut ComposerStore,
        wanted: &str,
        catalog: Option<&AgentCatalog>,
    ) {
        let dot = if self.state.query().starts_with("./") {
            "./"
        } else {
            ""
        };
        let typed = format!("@{dot}{wanted}");
        if self.fits(&typed) {
            self.show_query(composer, &typed, catalog);
        }
    }
}

impl Picker {
    /// Takes in the files the Daemon found. Only the latest search counts (the Agent Store drops
    /// an earlier one's answer), and only while the File Reference picker is still open.
    pub(super) fn drain_search(&mut self) {
        let Some(files) = self.agent.borrow_mut().take_files() else {
            return;
        };
        if let Some(Open::Files(picker)) = &mut self.open {
            picker.found(files, self.catalog.as_deref());
        }
    }

    /// Opens the File Reference picker on the `@` just before the cursor, and starts the search.
    /// Nothing opens when that is not an `@`; the request is then withdrawn (`sync`).
    pub(super) fn open_files(&mut self) {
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
        // The Daemon scans the root's Workspace Root.
        self.agent.borrow_mut().search_files();
        let scores = match &self.startup.picks {
            Some(picks) => picks.files.scores(Utc::now()),
            None => Scores::default(),
        };
        self.open = Some(Open::Files(FilePicker::new(
            draft,
            at,
            self.catalog.as_deref(),
            scores,
        )));
    }

    /// Takes in what the Composer did to the draft of the File Reference picker.
    pub(super) fn read_file_edit(&mut self) {
        let Some(Open::Files(picker)) = self.open.as_mut() else {
            return;
        };
        let edited = picker.read(&mut self.composer.borrow_mut(), self.catalog.as_deref());
        if let Edited::Closes(row) = edited {
            if let Some(row) = row {
                self.record_file_pick(&row);
            }
            self.close();
        }
    }

    /// Moves the highlight of the File Reference picker and shows the row in the draft, unless a
    /// submission holds the draft.
    pub(super) fn step_file(&mut self, move_selection: fn(&mut PickerState)) {
        if awaiting(self.agent.borrow().state()).is_some() {
            return;
        }
        if let Some(Open::Files(picker)) = self.open.as_mut() {
            picker.step(&mut self.composer.borrow_mut(), move_selection);
        }
    }

    /// Tab in the File Reference picker: a lone match is accepted as Enter would, the query is
    /// extended, or a row is shown.
    pub(super) fn complete_file(&mut self) {
        let Some(Open::Files(picker)) = self.open.as_ref() else {
            return;
        };
        if awaiting(self.agent.borrow().state()).is_some() {
            return;
        }
        match picker.completion(self.catalog.as_deref()) {
            Completion::Nothing => {}
            Completion::Accept => self.select(),
            Completion::Extend(wanted) => {
                if let Some(Open::Files(picker)) = self.open.as_mut() {
                    let mut composer = self.composer.borrow_mut();
                    picker.extend(&mut composer, &wanted, self.catalog.as_deref());
                }
            }
            Completion::Preview => self.step_file(|_| {}),
            Completion::PreviewNext => self.step_file(PickerState::select_next),
        }
    }

    /// Remembers that `row` was accepted, under its workspace-relative path: the label, as the
    /// value of a file named like an Agent is `./name`. Agents and the scanning row are not files.
    pub(super) fn record_file_pick(&self, row: &PickerItem) {
        if let Some(picks) = &self.startup.picks
            && row.agent_badge.is_none()
            && row.value != NO_VALUE
        {
            picks.files.record(&row.label, Utc::now());
        }
    }
}
