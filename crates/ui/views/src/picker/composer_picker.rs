//! The Composer Pickers: the Command Picker (`/`) and the File Reference picker (`@`). They read
//! their query from the draft, and write the chosen row back to it.

use super::{Open, Picker};
use crate::file_reference::{FileReference, rank_file_references};
use crate::slash::catalog::command_catalog;
use crate::slash::{PickerItem, PickerState};
use crate::submit::send_submission;
use miso_core::command::registry::{
    RecognizedSlash, SkillLookup, SlashCommandId, recognize, skill_named_by,
};
use miso_core::definitions::AgentCatalog;
use miso_core::file_path::is_agent_reference;
use miso_core::input_limits::input_fits;
use miso_ui_store::agent::SubmissionSource;
use miso_ui_store::composer::CursorPlacement;
use miso_ui_store::ui::{PickerKind, UiAction};
use std::collections::HashSet;
use std::sync::Arc;

/// What the draft shows while the Command Picker is browsing: the query as typed, or the row
/// last moved to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Preview {
    Query,
    Selection,
}

/// What Enter does in the Command Picker. A built-in row runs at once, with no arguments;
/// Skills and unmatched queries become editable Composer text.
pub(super) enum Choice {
    RunBuiltin(String),
    Insert(String),
}

/// The Command Picker, with the draft the user had besides the command.
pub(super) struct CommandPicker {
    pub(super) state: PickerState,
    /// What follows the command in the draft. Escape puts it back, and a built-in leaves it.
    pub(super) rest: String,
    pub(super) preview: Preview,
    /// Values of the built-in rows; every other row is a Skill.
    pub(super) builtins: HashSet<String>,
    /// The draft the Picker last wrote or read; another one is an edit to take the query from.
    pub(super) synced: Arc<str>,
}

impl CommandPicker {
    /// The command text a selection commits: the highlighted row, or the literal query when
    /// nothing matches.
    pub(super) fn committed_token(&self) -> String {
        match self.state.selected_item() {
            Some(item) => format!("/{} ", item.value),
            None => format!("/{}", self.state.query()),
        }
    }

    pub(super) fn choice(&self) -> Choice {
        match self.state.selected_item() {
            Some(item) if self.builtins.contains(&item.value) => {
                Choice::RunBuiltin(format!("/{}", item.value))
            }
            _ => Choice::Insert(self.committed_token()),
        }
    }
}

/// What separates the command from `rest`: nothing when either side already has the space.
pub(super) fn separator(token: &str, rest: &str) -> &'static str {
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
pub(super) fn compose(token: &str, rest: &str) -> (String, usize) {
    (
        format!("{token}{}{rest}", separator(token, rest)),
        token.chars().count(),
    )
}

/// The offset in `compose(token, rest)` after the space that follows the command, where an
/// argument is typed.
pub(super) fn after_separator(token: &str, rest: &str) -> usize {
    let space = usize::from(!rest.is_empty() && !token.ends_with(char::is_whitespace));
    token.chars().count() + space
}

/// The query in `draft` up to `cursor`: what follows the `/` that starts the draft. None when
/// the draft does not start with one, or the token has a line break: the token then runs past
/// its line, which leaves the picker.
pub(super) fn query_at(draft: &str, cursor: usize) -> Option<String> {
    let token: String = draft.chars().take(cursor).collect();
    if token.contains(['\n', '\r']) {
        return None;
    }
    token.strip_prefix('/').map(str::to_string)
}

/// A single-character edit that turned `before` into `after`, the cursor now at `cursor`.
pub(super) enum SingleEdit {
    Insert(char),
    Delete,
}

/// How `after` differs from `before` when that is one character typed before `cursor` or one
/// deleted at it. None for anything else, such as a restoration or a paste.
pub(super) fn single_edit(before: &str, after: &str, cursor: usize) -> Option<SingleEdit> {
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
pub(super) struct FilePicker {
    pub(super) state: PickerState,
    pub(super) at: usize,
    /// The files the search found; none until it finishes.
    pub(super) references: Vec<FileReference>,
    /// The draft the Picker last read; another one is an edit to take the query from.
    pub(super) synced: Arc<str>,
}

/// Agents first, then files, as the `@` token ranks them. `./query` names a file only.
pub(super) fn file_items(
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
    pub(super) fn rebuild(&mut self, query: &str, catalog: Option<&AgentCatalog>) {
        let mut state = PickerState::new(
            PickerKind::Files,
            file_items(&self.references, catalog, query),
        );
        state.set_query(query);
        self.state = state;
    }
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

/// The draft with the `@` token before `cursor` replaced by a reference to `path`, and where the
/// cursor goes. None when no `@` starts a word before the cursor, or when the replacement would
/// grow the draft past the input limit.
pub(super) fn with_reference(draft: &str, cursor: usize, path: &str) -> Option<(String, usize)> {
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

impl Picker {
    /// Takes in the files the Daemon found. Only the latest search counts (the Agent Store drops
    /// an earlier one's answer), and only while the File Reference picker is still open: its rows
    /// are rebuilt with the query typed so far.
    pub(super) fn drain_search(&mut self) {
        let Some(files) = self.agent.borrow_mut().take_files() else {
            return;
        };
        if let Some(Open::Files(picker)) = &mut self.open {
            picker.references = files;
            let query = picker.state.query().to_string();
            picker.rebuild(&query, self.catalog.as_deref());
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
    pub(super) fn open_commands(&mut self) {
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
    pub(super) fn write(&mut self, token: String) {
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
    pub(super) fn read_edit(&mut self) {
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

    pub(super) fn read_command_edit(&mut self, draft: &Arc<str>, cursor: usize) {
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
        // What follows `/plan` or a Skill is its arguments, not a query: the picker goes and the
        // text stays. `close` would put the earlier draft back over it. Other built-ins take no
        // arguments and keep the picker, which runs them and restores that draft.
        let typed = format!("/{query}");
        if query.contains(char::is_whitespace)
            && (matches!(recognize(&typed), RecognizedSlash::Command(resolved) if resolved.command.id == SlashCommandId::Plan)
                || skill_named_by(&typed, &self.skills) != SkillLookup::None)
        {
            self.open = None;
            self.ui.borrow_mut().dispatch(UiAction::ClosePicker);
        }
    }

    /// The query is what was typed between the `@` and the cursor, without its line breaks
    /// (newlines pasted after the `@` are ignored). A draft whose `@` is gone, or that the cursor has gone back past, closes the picker.
    pub(super) fn read_file_edit(&mut self, draft: &Arc<str>, cursor: usize) {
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

    pub(super) fn select_command(&mut self, picker: CommandPicker) {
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
    pub(super) fn insert_reference(&mut self, path: &str) {
        let mut composer = self.composer.borrow_mut();
        let replaced = with_reference(composer.draft(), composer.cursor(), path);
        if let Some((text, cursor)) = replaced {
            composer.edit(&text, cursor);
        }
    }

    /// A restoration that lands while a picker is open is lost at once: this overwrites
    /// the draft.
    pub(super) fn put_back(&mut self, draft: &str) {
        self.composer
            .borrow_mut()
            .edit(draft, CursorPlacement::Start.offset(draft));
    }
}
