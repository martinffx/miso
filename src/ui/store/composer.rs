//! The Composer Store: the draft the user is writing, where its cursor is, the hint for a
//! Skill's arguments and Composer History. Every writer of the draft goes through it, so the
//! history rules and "clear only if unchanged" live here.

use std::borrow::Cow;
use std::sync::Arc;

use crate::command::registry::{SkillLookup, skill_named_by};
use crate::skills::SkillCatalog;
use crate::ui::views::text::sanitize_terminal_text;
use history::ComposerHistory;

mod history;

/// Where the cursor goes when the draft's text is replaced. `Start` and `AfterToken` are only
/// honoured for single-line text; multi-line text always ends with the cursor at the end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CursorPlacement {
    Start,
    End,
    /// Just after the first `n` characters, e.g. a slash command and its separator.
    AfterToken(usize),
}

impl CursorPlacement {
    /// The char offset in `text`, always a position inside it.
    pub(crate) fn offset(self, text: &str) -> usize {
        let end = text.chars().count();
        if text.contains('\n') {
            return end;
        }
        match self {
            Self::Start => 0,
            Self::End => end,
            Self::AfterToken(n) => n.min(end),
        }
    }
}

/// What the draft runs as: sent to the model, or run as a User Shell Call.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum DraftKind {
    #[default]
    Prompt,
    /// A Shell Draft. Its text is the command, without the `!` that opened it.
    Shell,
}

impl DraftKind {
    /// `text` as Composer History keeps it: a Shell Draft's command with its `!`. The one place
    /// that spells the encoding, for recording, comparing and stashing.
    fn encode(self, text: &str) -> Cow<'_, str> {
        match self {
            Self::Prompt => Cow::Borrowed(text),
            Self::Shell => Cow::Owned(format!("!{text}")),
        }
    }

    /// The kind and text an encoded history entry stands for.
    fn decode(entry: &str) -> (Self, &str) {
        match entry.strip_prefix('!') {
            Some(command) => (Self::Shell, command),
            None => (Self::Prompt, entry),
        }
    }
}

#[derive(Debug)]
pub struct ComposerStore {
    /// Replaced, never mutated, so a holder can tell by pointer that another writer changed it.
    draft: Arc<str>,
    /// Char offset of the cursor in the draft, never past its end.
    cursor: usize,
    kind: DraftKind,
    argument_hint: String,
    history: ComposerHistory,
    skills: Arc<SkillCatalog>,
}

impl ComposerStore {
    pub fn new(skills: Arc<SkillCatalog>) -> Self {
        Self {
            draft: Arc::from(""),
            cursor: 0,
            kind: DraftKind::Prompt,
            argument_hint: String::new(),
            history: ComposerHistory::new(),
            skills,
        }
    }

    /// Selector: the draft.
    pub(crate) fn draft(&self) -> &Arc<str> {
        &self.draft
    }

    /// Selector: the cursor's char offset in the draft.
    pub(crate) fn cursor(&self) -> usize {
        self.cursor
    }

    /// Selector: whether the draft is a prompt or a Shell Draft.
    pub(crate) fn draft_kind(&self) -> DraftKind {
        self.kind
    }

    /// Selector: the hint for the arguments of the Skill the draft names; empty when none.
    pub(crate) fn argument_hint(&self) -> &str {
        &self.argument_hint
    }

    /// The user edited the draft: takes its text and cursor, brings the hint in step and leaves
    /// history browsing if the text is no longer the entry shown. A `!` first in an empty prompt
    /// draft, typed or pasted, opens a Shell Draft and is not part of its text.
    pub(crate) fn edit(&mut self, text: &str, cursor: usize) {
        if self.kind == DraftKind::Prompt
            && self.draft.is_empty()
            && let Some(command) = text.strip_prefix('!')
        {
            self.kind = DraftKind::Shell;
            // Even an empty command is published as a change, so the editor drops the `!`.
            self.draft = Arc::from(command);
            self.cursor = cursor.saturating_sub(1).min(command.chars().count());
            self.argument_hint.clear();
            self.history.reconcile(&self.kind.encode(&self.draft));
            return;
        }
        self.apply(text, cursor);
    }

    /// Closes a Shell Draft, keeping its text as a prompt draft. A prompt draft is left alone.
    pub(crate) fn close_shell(&mut self) {
        if self.kind == DraftKind::Shell {
            self.kind = DraftKind::Prompt;
            self.argument_hint = self.hint_for(&self.draft);
            self.history.reconcile(&self.draft);
        }
    }

    /// Replaces the draft on another writer's behalf, such as a picker's preview. The hint is
    /// hidden and history is left alone until the next `edit`.
    pub(crate) fn preview(&mut self, text: &str, placement: CursorPlacement) {
        self.set(text, placement.offset(text));
        self.argument_hint.clear();
    }

    /// Empties the draft, closing a Shell Draft, and takes it out of history browsing. History
    /// itself is kept.
    pub(crate) fn clear(&mut self) {
        self.kind = DraftKind::Prompt;
        self.set("", 0);
        self.argument_hint.clear();
        self.history.reconcile("");
    }

    /// The Agent accepted `submitted`, the draft of `kind` that was sent: records it in history
    /// and clears the draft, back to a prompt, unless the user has changed it since. True when it
    /// was cleared.
    pub(crate) fn settle(&mut self, submitted: &str, kind: DraftKind) -> bool {
        self.history.record(&kind.encode(submitted));
        let unchanged = *self.draft == *submitted && self.kind == kind;
        if unchanged {
            self.clear();
        }
        unchanged
    }

    /// Puts restored `text` ahead of the draft, cursor at the end, closing a Shell Draft first.
    /// Nothing restored changes nothing.
    pub(crate) fn restore(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.close_shell();
        let merged = if self.draft.is_empty() {
            text.to_string()
        } else {
            format!("{text}\n\n{}", self.draft)
        };
        self.show(&merged);
    }

    /// Shows the next older history entry. False when there is none.
    pub(crate) fn older(&mut self) -> bool {
        let entry = self
            .history
            .older(self.kind.encode(&self.draft).into_owned());
        self.show_entry(entry)
    }

    /// Shows the next newer history entry, or the draft put aside. False when not browsing.
    pub(crate) fn newer(&mut self) -> bool {
        let entry = self.history.newer(&self.kind.encode(&self.draft));
        self.show_entry(entry)
    }

    fn show_entry(&mut self, entry: Option<String>) -> bool {
        match entry {
            Some(entry) => {
                let (kind, text) = DraftKind::decode(&entry);
                self.kind = kind;
                self.show(text);
                true
            }
            None => false,
        }
    }

    /// Replaces the draft with the cursor at its end and keeps what derives from it in step.
    fn show(&mut self, text: &str) {
        self.apply(text, CursorPlacement::End.offset(text));
    }

    /// Takes `text` and `cursor` as the draft's, keeping its kind, brings the hint in step (a
    /// Shell Draft has none) and leaves history browsing if it is no longer the entry shown.
    fn apply(&mut self, text: &str, cursor: usize) {
        self.set(text, cursor);
        self.argument_hint = match self.kind {
            DraftKind::Prompt => self.hint_for(text),
            DraftKind::Shell => String::new(),
        };
        self.history.reconcile(&self.kind.encode(&self.draft));
    }

    /// Replaces the draft `Arc` when the text or the cursor differs, so a holder that compares
    /// by pointer sees any change; the same text and cursor keep the `Arc`.
    fn set(&mut self, text: &str, cursor: usize) {
        let cursor = cursor.min(text.chars().count());
        if *self.draft != *text || self.cursor != cursor {
            self.draft = Arc::from(text);
        }
        self.cursor = cursor;
    }

    fn hint_for(&self, text: &str) -> String {
        match skill_named_by(text, &self.skills) {
            SkillLookup::Invocable { name, .. } => self
                .skills
                .get(name)
                .and_then(|skill| skill.metadata().argument_hint.clone())
                .map(|hint| sanitize_terminal_text(&hint).replace(['\n', '\r'], " "))
                .unwrap_or_default(),
            _ => String::new(),
        }
    }
}

#[cfg(test)]
mod tests;
