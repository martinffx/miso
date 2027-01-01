//! The Composer Store: the draft the user is writing, where its cursor is, the hint for a
//! Skill's arguments and Composer History. Every writer of the draft goes through it, so the
//! history rules and "clear only if unchanged" live here.

use std::collections::HashMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use history::ComposerHistory;
use miso_core::command::registry::{SkillLookup, skill_named_by};
use miso_core::skills::SkillCatalog;
use miso_core::text::one_line;

mod handover;
mod history;

pub use handover::ComposerHandover;

/// Where the cursor goes when the draft's text is replaced. `Start` and `AfterToken` are only
/// honoured for single-line text; multi-line text always ends with the cursor at the end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorPlacement {
    Start,
    End,
    /// Just after the first `n` characters, e.g. a slash command and its separator.
    AfterToken(usize),
}

impl CursorPlacement {
    /// The char offset in `text`, always a position inside it.
    pub fn offset(self, text: &str) -> usize {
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
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DraftKind {
    #[default]
    Prompt,
    /// A Shell Draft. Its text is the command, without the `!` that opened it.
    Shell,
}

/// One agent's unsent draft. Its kind belongs to its text: it decides how the text is read.
#[derive(Debug, Clone, Default)]
struct Draft {
    /// Replaced, never mutated, so a holder can tell by pointer that another writer changed it.
    text: Arc<str>,
    /// Char offset of the cursor in the text, never past its end.
    cursor: usize,
    kind: DraftKind,
    argument_hint: String,
}

impl Draft {
    /// Nothing written: an empty prompt draft. An empty Shell Draft is open, so it is not blank.
    fn is_blank(&self) -> bool {
        self.text.is_empty() && self.kind == DraftKind::Prompt
    }
}

/// The Store of every agent's draft. The shown draft is the Viewed Agent's; the rest are parked
/// until their agent is viewed. `None` names main and `Some(id)` the Subagent with that Session
/// id, the same names the UI Store gives the view. Composer History belongs to main alone.
#[derive(Debug)]
pub struct ComposerStore {
    viewed: Option<Uuid>,
    shown: Draft,
    /// The drafts of the other agents, none of them blank.
    parked: HashMap<Option<Uuid>, Draft>,
    history: ComposerHistory,
    skills: Arc<SkillCatalog>,
}

impl ComposerStore {
    pub fn new(skills: Arc<SkillCatalog>) -> Self {
        Self {
            viewed: None,
            shown: Draft::default(),
            parked: HashMap::new(),
            history: ComposerHistory::new(),
            skills,
        }
    }

    /// Replaces the Skill Catalog after `/reload`.
    pub fn set_skills(&mut self, skills: Arc<SkillCatalog>) {
        self.skills = skills;
    }

    /// Selector: the Skill Catalog the draft is read against.
    pub fn skills(&self) -> &Arc<SkillCatalog> {
        &self.skills
    }

    /// Selector: the draft.
    pub fn draft(&self) -> &Arc<str> {
        &self.shown.text
    }

    /// Selector: the cursor's char offset in the draft.
    pub fn cursor(&self) -> usize {
        self.shown.cursor
    }

    /// Selector: whether the draft is a prompt or a Shell Draft.
    pub fn draft_kind(&self) -> DraftKind {
        self.shown.kind
    }

    /// Selector: the hint for the arguments of the Skill the draft names; empty when it names
    /// none or has arguments.
    pub fn argument_hint(&self) -> &str {
        &self.shown.argument_hint
    }

    /// Selector: whose draft is shown: `None` is main, `Some(id)` a Subagent.
    pub fn viewed(&self) -> Option<Uuid> {
        self.viewed
    }

    /// Every unsent draft's text, the shown one and the parked ones, skipping empty ones.
    pub fn unsent(&self) -> impl Iterator<Item = &str> {
        std::iter::once(&self.shown)
            .chain(self.parked.values())
            .map(|draft| &*draft.text)
            .filter(|text| !text.is_empty())
    }

    /// Shows the draft of `agent`, parking the one shown. A blank draft is not kept, so only
    /// drafts with something written stay.
    pub fn view(&mut self, agent: Option<Uuid>) {
        if agent == self.viewed {
            return;
        }
        let leaving = std::mem::take(&mut self.shown);
        if !leaving.is_blank() {
            self.parked.insert(self.viewed, leaving);
        }
        self.shown = self.parked.remove(&agent).unwrap_or_default();
        self.viewed = agent;
    }

    /// Forgets every Subagent's draft, as a new Session forgets its children, and returns the
    /// view to main with the draft main had.
    pub fn forget_children(&mut self) {
        self.view(None);
        self.parked.clear();
    }

    /// Runs `write` on the draft of `agent`, then shows the draft that was shown.
    fn acting_on<T>(&mut self, agent: Option<Uuid>, write: impl FnOnce(&mut Self) -> T) -> T {
        let shown = self.viewed;
        self.view(agent);
        let result = write(self);
        self.view(shown);
        result
    }

    /// Brings Composer History in step with the shown draft. Only main's draft browses it.
    fn reconcile_history(&mut self) {
        if self.viewed.is_none() {
            self.history.reconcile(self.shown.kind, &self.shown.text);
        }
    }

    /// The user edited the draft: takes its text and cursor, brings the hint in step and leaves
    /// history browsing if the text is no longer the entry shown. A `!` first in an empty prompt
    /// draft, typed or pasted, opens a Shell Draft and is not part of its text.
    pub fn edit(&mut self, text: &str, cursor: usize) {
        if self.shown.kind == DraftKind::Prompt
            && self.shown.text.is_empty()
            && let Some(command) = text.strip_prefix('!')
        {
            self.shown.kind = DraftKind::Shell;
            // Even an empty command is published as a change, so the editor drops the `!`.
            self.shown.text = Arc::from(command);
            self.shown.cursor = cursor.saturating_sub(1).min(command.chars().count());
            self.shown.argument_hint.clear();
            self.reconcile_history();
            return;
        }
        self.apply(text, cursor);
    }

    /// Closes a Shell Draft, keeping its text as a prompt draft. A prompt draft is left alone.
    pub fn close_shell(&mut self) {
        if self.shown.kind == DraftKind::Shell {
            self.shown.kind = DraftKind::Prompt;
            self.shown.argument_hint = self.hint_for(&self.shown.text);
            self.reconcile_history();
        }
    }

    /// Replaces the draft on another writer's behalf, such as a picker's preview. The hint is
    /// hidden and history is left alone until the next `edit`.
    pub fn preview(&mut self, text: &str, placement: CursorPlacement) {
        self.set(text, placement.offset(text));
        self.shown.argument_hint.clear();
    }

    /// Empties the draft, closing a Shell Draft, and takes it out of history browsing. History
    /// itself is kept.
    pub fn clear(&mut self) {
        self.shown.kind = DraftKind::Prompt;
        self.set("", 0);
        self.shown.argument_hint.clear();
        self.reconcile_history();
    }

    /// The Agent accepted `submitted`, the draft of `kind` that was written for `agent`: records
    /// it in history if it was main's and clears that agent's draft, back to a prompt, unless the
    /// user has changed it since. That agent's, not the one shown now. True when it was cleared.
    pub fn settle(&mut self, agent: Option<Uuid>, submitted: &str, kind: DraftKind) -> bool {
        if agent.is_none() {
            self.history.record(kind, submitted);
        }
        self.acting_on(agent, |store| {
            let unchanged = *store.shown.text == *submitted && store.shown.kind == kind;
            if unchanged {
                store.clear();
            }
            unchanged
        })
    }

    /// Puts restored `text` ahead of main's draft, cursor at the end, closing a Shell Draft first.
    /// Nothing restored changes nothing. Restored text is main's, whichever agent is viewed.
    pub fn restore(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.acting_on(None, |store| {
            store.close_shell();
            let merged = if store.shown.text.is_empty() {
                text.to_string()
            } else {
                format!("{text}\n\n{}", store.shown.text)
            };
            store.show(&merged);
        });
    }

    /// Shows the next older history entry. False when there is none, or a Subagent is viewed.
    pub fn older(&mut self) -> bool {
        if self.viewed.is_some() {
            return false;
        }
        let entry = self
            .history
            .older((self.shown.kind, self.shown.text.to_string()));
        self.show_entry(entry)
    }

    /// Shows the next newer history entry, or the draft put aside. False when not browsing.
    pub fn newer(&mut self) -> bool {
        if self.viewed.is_some() {
            return false;
        }
        let entry = self.history.newer(self.shown.kind, &self.shown.text);
        self.show_entry(entry)
    }

    fn show_entry(&mut self, entry: Option<(DraftKind, String)>) -> bool {
        match entry {
            Some((kind, text)) => {
                self.shown.kind = kind;
                self.show(&text);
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
        self.shown.argument_hint = match self.shown.kind {
            DraftKind::Prompt => self.hint_for(text),
            DraftKind::Shell => String::new(),
        };
        self.reconcile_history();
    }

    /// Replaces the draft `Arc` when the text or the cursor differs, so a holder that compares
    /// by pointer sees any change; the same text and cursor keep the `Arc`.
    fn set(&mut self, text: &str, cursor: usize) {
        let cursor = cursor.min(text.chars().count());
        if *self.shown.text != *text || self.shown.cursor != cursor {
            self.shown.text = Arc::from(text);
        }
        self.shown.cursor = cursor;
    }

    fn hint_for(&self, text: &str) -> String {
        match skill_named_by(text, &self.skills) {
            SkillLookup::Invocable { name, arguments } if arguments.trim().is_empty() => self
                .skills
                .get(name)
                .and_then(|skill| skill.metadata().argument_hint.clone())
                .map(|hint| one_line(&hint))
                .unwrap_or_default(),
            _ => String::new(),
        }
    }
}

#[cfg(test)]
mod tests;
