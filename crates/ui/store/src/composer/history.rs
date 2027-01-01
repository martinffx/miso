//! In-memory recall of accepted Composer submissions for one Miso run.

use std::collections::VecDeque;

use super::DraftKind;

/// A history entry: what the draft ran as, and its text (a Shell Draft's without its `!`).
type Entry = (DraftKind, String);

/// Entries kept; the oldest is dropped past this.
const MAX_ENTRIES: usize = 100;

/// Where the Composer is in the history. The draft the user had before the
/// first Up exists only while browsing, so it cannot outlive the position.
#[derive(Debug, Clone, PartialEq, Eq)]
enum HistoryPosition {
    Draft,
    Browsing { index: usize, draft: Entry },
}

/// Accepted Composer submissions, oldest to newest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ComposerHistory {
    entries: VecDeque<Entry>,
    position: HistoryPosition,
}

impl ComposerHistory {
    pub(super) fn new() -> Self {
        Self {
            entries: VecDeque::new(),
            position: HistoryPosition::Draft,
        }
    }

    /// Stores an accepted submission and leaves browsing.
    pub(super) fn record(&mut self, kind: DraftKind, text: &str) {
        self.position = HistoryPosition::Draft;
        if self
            .entries
            .back()
            .is_some_and(|(newest_kind, newest)| *newest_kind == kind && newest == text)
        {
            return;
        }
        self.entries.push_back((kind, text.to_string()));
        if self.entries.len() > MAX_ENTRIES {
            self.entries.pop_front();
        }
    }

    /// The next older entry. The first call stashes `current`, the text in the
    /// Composer, so `newer` can give it back. `current` also detaches a
    /// position whose entry is no longer what the Composer shows.
    pub(super) fn older(&mut self, current: Entry) -> Option<Entry> {
        self.reconcile(current.0, &current.1);
        let index = match &mut self.position {
            HistoryPosition::Draft => {
                let newest = self.entries.len().checked_sub(1)?;
                self.position = HistoryPosition::Browsing {
                    index: newest,
                    draft: current,
                };
                newest
            }
            HistoryPosition::Browsing { index, .. } => {
                *index = index.checked_sub(1)?;
                *index
            }
        };
        self.entries.get(index).cloned()
    }

    /// What Down shows next: the next newer entry, or the draft the user had
    /// before browsing once past the newest one. When
    /// `current` is not the entry being shown the position is detached first,
    /// so there is nothing newer.
    pub(super) fn newer(&mut self, kind: DraftKind, current: &str) -> Option<Entry> {
        self.reconcile(kind, current);
        let HistoryPosition::Browsing { index, .. } = &mut self.position else {
            return None;
        };
        if *index + 1 < self.entries.len() {
            *index += 1;
            return self.entries.get(*index).cloned();
        }
        match std::mem::replace(&mut self.position, HistoryPosition::Draft) {
            HistoryPosition::Browsing { draft, .. } => Some(draft),
            HistoryPosition::Draft => None,
        }
    }

    /// The entries, oldest first.
    pub(super) fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter()
    }

    /// The draft set aside, while the Composer still shows the entry being browsed: `text` of
    /// `kind`.
    pub(super) fn set_aside(&self, kind: DraftKind, text: &str) -> Option<&Entry> {
        match &self.position {
            HistoryPosition::Browsing { index, draft }
                if self
                    .entries
                    .get(*index)
                    .is_some_and(|(shown_kind, shown)| *shown_kind == kind && shown == text) =>
            {
                Some(draft)
            }
            _ => None,
        }
    }

    /// Leaves browsing when `text` of `kind` is no longer the entry being shown, so an
    /// edited entry is an ordinary draft.
    pub(super) fn reconcile(&mut self, kind: DraftKind, text: &str) {
        if let HistoryPosition::Browsing { index, .. } = &self.position
            && self
                .entries
                .get(*index)
                .is_none_or(|(shown_kind, shown)| *shown_kind != kind || shown != text)
        {
            self.position = HistoryPosition::Draft;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn history_of(entries: &[&str]) -> ComposerHistory {
        let mut history = ComposerHistory::new();
        for entry in entries {
            history.record(DraftKind::Prompt, entry);
        }
        history
    }

    fn prompt(text: &str) -> (DraftKind, String) {
        (DraftKind::Prompt, text.to_string())
    }

    /// Walks `older` to the end, feeding back the entry each step just showed.
    fn walk_to_the_oldest(history: &mut ComposerHistory, mut shown: Entry) -> Vec<Entry> {
        let mut seen = Vec::new();
        while let Some(entry) = history.older(shown.clone()) {
            seen.push(entry.clone());
            shown = entry;
        }
        seen
    }

    #[test]
    fn recording_the_newest_entry_again_stores_it_once() {
        let mut history = history_of(&["same", "same"]);

        assert_eq!(history.older(prompt("")), Some(prompt("same")));
        assert_eq!(history.older(prompt("same")), None);

        history.record(DraftKind::Prompt, "other");
        history.record(DraftKind::Prompt, "same");
        assert_eq!(
            walk_to_the_oldest(&mut history, prompt("")),
            [prompt("same"), prompt("other"), prompt("same")]
        );
    }

    #[test]
    fn recording_past_the_cap_drops_the_oldest_entry() {
        let mut history = ComposerHistory::new();
        for index in 0..=MAX_ENTRIES {
            history.record(DraftKind::Prompt, &format!("entry {index}"));
        }

        let seen = walk_to_the_oldest(&mut history, prompt(""));
        assert_eq!(seen.len(), MAX_ENTRIES);
        assert_eq!(seen.first(), Some(&prompt("entry 100")));
        assert_eq!(seen.last(), Some(&prompt("entry 1")));
    }

    #[test]
    fn record_returns_the_position_to_the_draft() {
        let mut history = history_of(&["one"]);
        history.older(prompt("draft"));

        history.record(DraftKind::Prompt, "two");

        assert_eq!(history.newer(DraftKind::Prompt, "two"), None);
        assert_eq!(history.older(prompt("")), Some(prompt("two")));
    }

    #[test]
    fn newer_detaches_when_the_composer_no_longer_shows_the_entry() {
        let mut history = history_of(&["one", "two"]);
        history.older(prompt("draft"));

        assert_eq!(
            history.newer(DraftKind::Prompt, ""),
            None,
            "the draft was cleared away"
        );
        assert_eq!(
            history.newer(DraftKind::Prompt, "two"),
            None,
            "and the stash does not come back"
        );
    }

    #[test]
    fn older_after_the_composer_changed_starts_from_the_newest_entry() {
        let mut history = history_of(&["one", "two"]);
        history.older(prompt("draft"));
        assert_eq!(history.older(prompt("two")), Some(prompt("one")));

        assert_eq!(history.older(prompt("fresh")), Some(prompt("two")));
        assert_eq!(
            history.newer(DraftKind::Prompt, "two"),
            Some(prompt("fresh"))
        );
    }

    #[test]
    fn entries_of_another_kind_are_not_the_same_entry() {
        let mut history = ComposerHistory::new();
        history.record(DraftKind::Prompt, "ls");
        history.record(DraftKind::Shell, "ls");

        assert_eq!(
            history.older(prompt("")),
            Some((DraftKind::Shell, "ls".to_string()))
        );
        assert_eq!(
            history.older((DraftKind::Shell, "ls".into())),
            Some(prompt("ls"))
        );
        assert_eq!(
            history.newer(DraftKind::Prompt, "ls"),
            Some((DraftKind::Shell, "ls".to_string()))
        );
        assert_eq!(
            history.newer(DraftKind::Prompt, "ls"),
            None,
            "a prompt `ls` is not the Shell Draft being shown"
        );
    }
}
