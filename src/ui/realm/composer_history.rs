//! In-memory recall of accepted Composer submissions for one Miso run.

use std::collections::VecDeque;

/// Entries kept; the oldest is dropped past this.
const MAX_ENTRIES: usize = 100;

/// Where the Composer is in the history. The draft the user had before the
/// first Up exists only while browsing, so it cannot outlive the position.
#[derive(Debug, Clone, PartialEq, Eq)]
enum HistoryPosition {
    Draft,
    Browsing { index: usize, draft: String },
}

/// What Down shows next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Newer {
    Entry(String),
    /// Past the newest entry: the draft the user had before browsing.
    Draft(String),
}

/// Accepted Composer submissions, oldest to newest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ComposerHistory {
    entries: VecDeque<String>,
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
    pub(super) fn record(&mut self, text: &str) {
        self.position = HistoryPosition::Draft;
        if self.entries.back().is_some_and(|newest| newest == text) {
            return;
        }
        self.entries.push_back(text.to_string());
        if self.entries.len() > MAX_ENTRIES {
            self.entries.pop_front();
        }
    }

    /// The next older entry. The first call stashes `current`, the text in the
    /// Composer, so `newer` can give it back. `current` also detaches a
    /// position whose entry is no longer what the Composer shows.
    pub(super) fn older(&mut self, current: String) -> Option<String> {
        self.reconcile(&current);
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

    /// The next newer entry, or the stashed draft past the newest one. When
    /// `current` is not the entry being shown the position is detached first,
    /// so there is nothing newer.
    pub(super) fn newer(&mut self, current: &str) -> Option<Newer> {
        self.reconcile(current);
        let HistoryPosition::Browsing { index, .. } = &mut self.position else {
            return None;
        };
        if *index + 1 < self.entries.len() {
            *index += 1;
            return self.entries.get(*index).cloned().map(Newer::Entry);
        }
        match std::mem::replace(&mut self.position, HistoryPosition::Draft) {
            HistoryPosition::Browsing { draft, .. } => Some(Newer::Draft(draft)),
            HistoryPosition::Draft => None,
        }
    }

    /// Leaves browsing when `text` is no longer the entry being shown, so an
    /// edited entry is an ordinary draft.
    pub(super) fn reconcile(&mut self, text: &str) {
        if let HistoryPosition::Browsing { index, .. } = &self.position
            && self.entries.get(*index).is_none_or(|shown| shown != text)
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
            history.record(entry);
        }
        history
    }

    /// Walks `older` to the end, feeding back the entry each step just showed.
    fn walk_to_the_oldest(history: &mut ComposerHistory, mut shown: String) -> Vec<String> {
        let mut seen = Vec::new();
        while let Some(entry) = history.older(shown.clone()) {
            seen.push(entry.clone());
            shown = entry;
        }
        seen
    }

    #[test]
    fn older_walks_entries_newest_first_and_stops_at_the_oldest() {
        let mut history = history_of(&["one", "two", "three"]);

        assert_eq!(history.older(String::new()), Some("three".into()));
        assert_eq!(history.older("three".into()), Some("two".into()));
        assert_eq!(history.older("two".into()), Some("one".into()));
        assert_eq!(history.older("one".into()), None);
        assert_eq!(
            history.newer("one"),
            Some(Newer::Entry("two".into())),
            "stopping at the oldest keeps browsing"
        );
    }

    #[test]
    fn older_with_no_entries_does_nothing() {
        let mut history = ComposerHistory::new();

        assert_eq!(history.older("typed".into()), None);
        assert_eq!(history.newer("typed"), None);
    }

    #[test]
    fn newer_past_the_newest_entry_restores_the_draft() {
        for draft in ["half typed", ""] {
            let mut history = history_of(&["one", "two"]);
            assert_eq!(history.older(draft.into()), Some("two".into()));
            assert_eq!(history.older("two".into()), Some("one".into()));

            assert_eq!(history.newer("one"), Some(Newer::Entry("two".into())));
            assert_eq!(history.newer("two"), Some(Newer::Draft(draft.into())));
            assert_eq!(history.newer(draft), None, "not browsing, nothing newer");
        }
    }

    #[test]
    fn recording_the_newest_entry_again_stores_it_once() {
        let mut history = history_of(&["same", "same"]);

        assert_eq!(history.older(String::new()), Some("same".into()));
        assert_eq!(history.older("same".into()), None);

        history.record("other");
        history.record("same");
        assert_eq!(
            walk_to_the_oldest(&mut history, String::new()),
            ["same", "other", "same"]
        );
    }

    #[test]
    fn recording_past_the_cap_drops_the_oldest_entry() {
        let mut history = ComposerHistory::new();
        for index in 0..=MAX_ENTRIES {
            history.record(&format!("entry {index}"));
        }

        let seen = walk_to_the_oldest(&mut history, String::new());
        assert_eq!(seen.len(), MAX_ENTRIES);
        assert_eq!(seen.first().map(String::as_str), Some("entry 100"));
        assert_eq!(seen.last().map(String::as_str), Some("entry 1"));
    }

    #[test]
    fn reconcile_keeps_the_shown_entry_and_detaches_an_edited_one() {
        let mut history = history_of(&["one", "two"]);
        history.older("draft".into());

        history.reconcile("two");
        assert_eq!(
            history.newer("two"),
            Some(Newer::Draft("draft".into())),
            "unchanged text stays attached"
        );

        history.older("draft".into());
        history.reconcile("two, edited");
        assert_eq!(history.newer("two, edited"), None, "the stash is gone");
    }

    #[test]
    fn record_returns_the_position_to_the_draft() {
        let mut history = history_of(&["one"]);
        history.older("draft".into());

        history.record("two");

        assert_eq!(history.newer("two"), None);
        assert_eq!(history.older(String::new()), Some("two".into()));
    }

    #[test]
    fn newer_detaches_when_the_composer_no_longer_shows_the_entry() {
        let mut history = history_of(&["one", "two"]);
        history.older("draft".into());

        assert_eq!(history.newer(""), None, "the draft was cleared away");
        assert_eq!(
            history.newer("two"),
            None,
            "and the stash does not come back"
        );
    }

    #[test]
    fn older_after_the_composer_changed_starts_from_the_newest_entry() {
        let mut history = history_of(&["one", "two"]);
        history.older("draft".into());
        assert_eq!(history.older("two".into()), Some("one".into()));

        assert_eq!(history.older("fresh".into()), Some("two".into()));
        assert_eq!(history.newer("two"), Some(Newer::Draft("fresh".into())));
    }
}
