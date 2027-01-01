//! The Command Picker (`/`): it reads its query from the draft and writes the chosen row back to
//! it. Also what it shares with the File Reference picker (`file_picker.rs`): noticing that the
//! Composer edited the draft.

use super::complete::{Completion, Draft, Lone, Search, complete};
use super::{Open, Picker};
use crate::ranking::{Row, marker, rank};
use crate::slash::catalog::command_catalog;
use crate::slash::{PickerItem, PickerState};
use crate::submit::send_submission;
use miso_core::command::registry::{
    RecognizedSlash, SkillLookup, SlashCommandId, lookup, recognize, skill_command_name,
    skill_named_by,
};
use miso_core::frecency::Scores;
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
    /// Every command, in catalogue order; `state` holds the rows for its query.
    pub(super) catalog: Vec<PickerItem>,
    /// The command Picks, as they were when the Picker opened.
    scores: Scores,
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

    /// Whether text may follow `row`'s name: it is a Skill, or `/plan`.
    fn takes_arguments(&self, row: &PickerItem) -> bool {
        !self.builtins.contains(&row.value)
            || lookup(&row.value).is_some_and(|command| command.id == SlashCommandId::Plan)
    }
}

/// The rows of `catalog` for `query`: those whose name matches, best first and then shortest; when
/// no name does, those whose description contains the query. Frecency orders each group ahead of
/// that, so with no query the Picks lead and the rest stay as listed.
fn command_rows(catalog: &[PickerItem], query: &str, scores: &Scores) -> PickerState {
    let wanted = query.trim().to_lowercase();
    let named = if wanted.is_empty() {
        Vec::new()
    } else {
        let names = catalog.iter().map(|item| Row {
            name: &item.value,
            frecency: scores.of(&item.value),
            last: false,
        });
        let length = |at: usize| catalog[at].value.chars().count();
        rank(query, names, |_| 0, |a, b| length(a).cmp(&length(b)))
    };
    let items = if named.is_empty() {
        // Every description contains the empty query.
        let mut described: Vec<PickerItem> = catalog
            .iter()
            .filter(|item| item.description.to_lowercase().contains(&wanted))
            .cloned()
            .collect();
        // Stable, so rows picked alike stay in catalogue order.
        described.sort_by(|a, b| scores.of(&b.value).total_cmp(&scores.of(&a.value)));
        described
    } else {
        let mut marks = marker(query);
        let marked = |at: usize| {
            let mut item = catalog[at].clone();
            // The label is the name behind a `/`, and then any argument hint.
            let slash = '/'.len_utf8();
            item.marks = marks(&item.value)
                .into_iter()
                .map(|range| range.start + slash..range.end + slash)
                .collect();
            item
        };
        named.into_iter().map(marked).collect()
    };
    let mut state = PickerState::new(PickerKind::Commands, items);
    state.set_query(query);
    state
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

impl Picker {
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
        let scores = match &self.startup.picks {
            Some(picks) => picks.commands.scores(self.now()),
            None => Scores::default(),
        };
        self.open = Some(Open::Commands(CommandPicker {
            state: command_rows(&catalog.items, &query, &scores),
            rest,
            preview: Preview::Query,
            catalog: catalog.items,
            scores,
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
                self.read_file_edit();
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
                        Some(SingleEdit::Insert(' '))
                            if picker
                                .state
                                .selected_item()
                                .is_some_and(|row| picker.takes_arguments(row)) =>
                        {
                            return self.accept_previewed();
                        }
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
        let mut space_typed = false;
        if let Some(Open::Commands(picker)) = self.open.as_mut() {
            space_typed = query.strip_suffix(' ') == Some(picker.state.query());
            // The same query keeps the rows, and so the highlight.
            if query != picker.state.query() {
                picker.state = command_rows(&picker.catalog, &query, &picker.scores);
            }
            picker.preview = Preview::Query;
        }
        self.write(format!("/{query}"));
        // What follows `/plan` or a Skill is its arguments, not a query: the picker goes and the
        // text stays. `close` would put the earlier draft back over it. Other built-ins take no
        // arguments and keep the picker, which runs them and restores that draft.
        let typed = format!("/{query}");
        let plan = match recognize(&typed) {
            RecognizedSlash::Command(resolved) if resolved.command.id == SlashCommandId::Plan => {
                Some(resolved.command.name)
            }
            _ => None,
        };
        let skill = skill_named_by(&typed, &self.skills);
        if !query.contains(char::is_whitespace) || (plan.is_none() && skill == SkillLookup::None) {
            return;
        }
        let Some(Open::Commands(picker)) = self.open.take() else {
            return;
        };
        self.ui.borrow_mut().dispatch(UiAction::ClosePicker);
        // A name typed in full is a Pick only when the space after it was typed: a paste is not.
        // A blocked Skill has no row, so none is recorded.
        let name = match skill {
            SkillLookup::Invocable { name, .. } => Some(skill_command_name(name)),
            _ => plan.map(str::to_owned),
        };
        if space_typed && let Some(name) = name {
            self.record_command_pick(&name);
        }
        // The typed space and the one that starts the draft behind it are one too many.
        // Insert even when nothing is stripped: an edit sets the argument hint, a preview does not.
        let token = match typed.strip_suffix(' ') {
            Some(token) if picker.rest.starts_with(char::is_whitespace) => token,
            _ => &typed,
        };
        self.insert_command(token, &picker.rest);
    }

    /// Accepts the previewed row as a space does: the name, one space, then what followed the
    /// command.
    fn accept_previewed(&mut self) {
        let Some(Open::Commands(picker)) = self.open.take() else {
            return;
        };
        self.ui.borrow_mut().dispatch(UiAction::ClosePicker);
        if let Some(row) = picker.state.selected_item() {
            self.record_command_pick(&row.value);
            // Ahead of other text the insert puts the space in itself.
            let space = if picker.rest.is_empty() { " " } else { "" };
            self.insert_command(&format!("/{}{space}", row.value), &picker.rest);
        }
    }

    /// Writes `token` ahead of `rest` as the user's own text, the cursor where an argument goes.
    fn insert_command(&mut self, token: &str, rest: &str) {
        let (text, _) = compose(token, rest);
        let cursor = after_separator(token, rest);
        self.composer
            .borrow_mut()
            .edit(&text, CursorPlacement::AfterToken(cursor).offset(&text));
    }

    /// Tab: a lone Skill is accepted as Enter would, the query is extended, or a row is shown.
    pub(super) fn complete_command(&mut self) {
        let Some(Open::Commands(picker)) = self.open.as_mut() else {
            return;
        };
        let rows = picker.state.visible_items();
        let lone = match rows.first() {
            Some(row) if picker.builtins.contains(&row.value) => Lone::Preview,
            _ => Lone::Accept,
        };
        let draft = match picker.preview {
            Preview::Query => Draft::Query {
                moved: picker.state.selected() != 0,
            },
            Preview::Selection => Draft::Row,
        };
        let names = rows.iter().map(|row| row.value.as_str());
        match complete(picker.state.query(), names, draft, Search::Done(lone)) {
            Completion::Nothing => {}
            Completion::Accept => self.select(),
            Completion::Extend(query) => {
                picker.state = command_rows(&picker.catalog, &query, &picker.scores);
                self.write(format!("/{query}"));
            }
            Completion::Preview => self.step(|_| {}),
            Completion::PreviewNext => self.step(PickerState::select_next),
        }
    }

    /// Remembers that the row of `name` was accepted. The built-ins that end or replace what is
    /// running, or drop its prompts, never gain frecency. A Skill of one of their names has its
    /// own row name.
    fn record_command_pick(&self, name: &str) {
        use SlashCommandId::{Clear, Exit, Quit, Restart, Yolo};
        let disruptive = lookup(name)
            .is_some_and(|command| matches!(command.id, Clear | Quit | Exit | Restart | Yolo));
        if let Some(picks) = &self.startup.picks
            && !disruptive
        {
            picks.commands.record(name, self.now());
        }
    }

    pub(super) fn select_command(&mut self, picker: CommandPicker) {
        if let Some(row) = picker.state.selected_item() {
            self.record_command_pick(&row.value);
        }
        match picker.choice() {
            Choice::Insert(token) => self.insert_command(&token, &picker.rest),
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

    /// A restoration that lands while a picker is open is lost at once: this overwrites
    /// the draft.
    pub(super) fn put_back(&mut self, draft: &str) {
        self.composer
            .borrow_mut()
            .edit(draft, CursorPlacement::Start.offset(draft));
    }
}
