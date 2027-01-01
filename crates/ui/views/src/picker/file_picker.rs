//! The File Reference picker (`@`): it ranks the Agents and the files the Daemon found for what
//! follows the `@` in the draft, and writes the chosen reference over it.

use super::{Open, Picker};
use crate::file_reference::{FileReference, rank_file_references};
use crate::ranking::matched;
use crate::slash::{PickerItem, PickerState};
use chrono::Utc;
use miso_core::definitions::AgentCatalog;
use miso_core::file_path::is_agent_reference;
use miso_core::frecency::Scores;
use miso_core::input_limits::input_fits;
use miso_ui_store::ui::PickerKind;
use std::sync::Arc;

/// The File Reference picker: `at` is where the `@` that opened it sits in the draft, and the
/// query is what has been typed after it.
pub(super) struct FilePicker {
    pub(super) state: PickerState,
    pub(super) at: usize,
    /// The files the search found; none until it finishes.
    pub(super) references: Vec<FileReference>,
    /// The file Picks, as they were when the Picker opened.
    scores: Scores,
    /// The draft the Picker last read; another one is an edit to take the query from.
    pub(super) synced: Arc<str>,
}

/// Agents first, then files, as the `@` token ranks them. `./query` names a file only.
pub(super) fn file_items(
    references: &[FileReference],
    catalog: Option<&AgentCatalog>,
    query: &str,
    scores: &Scores,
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

impl FilePicker {
    /// Rebuilds the rows for `query` and replays it, so the ranking and the typed query agree.
    pub(super) fn rebuild(&mut self, query: &str, catalog: Option<&AgentCatalog>) {
        let mut state = PickerState::new(
            PickerKind::Files,
            file_items(&self.references, catalog, query, &self.scores),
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
        let scores = match &self.startup.picks {
            Some(picks) => picks.files.scores(Utc::now()),
            None => Scores::default(),
        };
        let mut items = file_items(&[], self.catalog.as_deref(), "", &scores);
        items.push(PickerItem::new("", "scanning files", ""));
        self.open = Some(Open::Files(FilePicker {
            state: PickerState::new(PickerKind::Files, items),
            at,
            references: Vec::new(),
            scores,
            synced: draft,
        }));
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

    /// Remembers that `row` was accepted, under its workspace-relative path: the label, as the
    /// value of a file named like an Agent is `./name`. Agents and the scanning row are not files.
    pub(super) fn record_file_pick(&self, row: &PickerItem) {
        if let Some(picks) = &self.startup.picks
            && row.agent_badge.is_none()
            && !row.value.is_empty()
        {
            picks.files.record(&row.label, Utc::now());
        }
    }

    /// Replaces the `@` token before the cursor with a reference to `path`, and says whether it
    /// did.
    pub(super) fn insert_reference(&mut self, path: &str) -> bool {
        let mut composer = self.composer.borrow_mut();
        let replaced = with_reference(composer.draft(), composer.cursor(), path);
        let Some((text, cursor)) = replaced else {
            return false;
        };
        composer.edit(&text, cursor);
        true
    }
}
