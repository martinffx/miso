//! In-memory recall of accepted Composer submissions for one Miso run.
// Wired into the Model in miso-47l.3; remove this allow there.
#![allow(dead_code)]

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
pub(super) enum Newer<'a> {
    Entry(&'a str),
    /// Past the newest entry: the draft the user had before browsing.
    Draft(String),
}

/// Accepted Composer submissions, oldest to newest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ComposerHistory {
    entries: Vec<String>,
    position: HistoryPosition,
}

impl ComposerHistory {
    pub(super) fn new() -> Self {
        Self {
            entries: Vec::new(),
            position: HistoryPosition::Draft,
        }
    }

    /// Stores an accepted submission and leaves browsing.
    pub(super) fn record(&mut self, text: &str) {
        self.position = HistoryPosition::Draft;
        if self.entries.last().is_some_and(|newest| newest == text) {
            return;
        }
        self.entries.push(text.to_string());
        if self.entries.len() > MAX_ENTRIES {
            self.entries.remove(0);
        }
    }

    /// The next older entry. The first call stashes `draft` so `newer` can
    /// give it back.
    pub(super) fn older(&mut self, draft: &str) -> Option<&str> {
        let index = match &mut self.position {
            HistoryPosition::Draft => {
                let newest = self.entries.len().checked_sub(1)?;
                self.position = HistoryPosition::Browsing {
                    index: newest,
                    draft: draft.to_string(),
                };
                newest
            }
            HistoryPosition::Browsing { index, .. } => {
                *index = index.checked_sub(1)?;
                *index
            }
        };
        Some(&self.entries[index])
    }

    /// The next newer entry, or the stashed draft past the newest one.
    pub(super) fn newer(&mut self) -> Option<Newer<'_>> {
        let HistoryPosition::Browsing { index, .. } = &mut self.position else {
            return None;
        };
        if *index + 1 < self.entries.len() {
            *index += 1;
            return Some(Newer::Entry(&self.entries[*index]));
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
            && self.entries[*index] != text
        {
            self.position = HistoryPosition::Draft;
        }
    }

    pub(super) fn is_browsing(&self) -> bool {
        matches!(self.position, HistoryPosition::Browsing { .. })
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

    #[test]
    fn older_walks_entries_newest_first_and_stops_at_the_oldest() {
        let mut history = history_of(&["one", "two", "three"]);

        assert_eq!(history.older(""), Some("three"));
        assert_eq!(history.older(""), Some("two"));
        assert_eq!(history.older(""), Some("one"));
        assert_eq!(history.older(""), None);
        assert!(
            history.is_browsing(),
            "stopping at the oldest keeps browsing"
        );
        assert_eq!(history.older(""), None);
    }

    #[test]
    fn older_with_no_entries_does_nothing() {
        let mut history = ComposerHistory::new();

        assert_eq!(history.older("typed"), None);
        assert!(!history.is_browsing());
    }

    #[test]
    fn newer_past_the_newest_entry_restores_the_draft() {
        for draft in ["half typed", ""] {
            let mut history = history_of(&["one", "two"]);
            assert_eq!(history.older(draft), Some("two"));
            assert_eq!(history.older("ignored"), Some("one"));

            assert_eq!(history.newer(), Some(Newer::Entry("two")));
            assert_eq!(history.newer(), Some(Newer::Draft(draft.to_string())));
            assert!(!history.is_browsing());
            assert_eq!(history.newer(), None, "not browsing, nothing newer");
        }
    }

    #[test]
    fn recording_the_newest_entry_again_stores_it_once() {
        let mut history = history_of(&["same", "same"]);

        assert_eq!(history.older(""), Some("same"));
        assert_eq!(history.older(""), None);

        history.record("other");
        history.record("same");
        assert_eq!(history.older(""), Some("same"));
        assert_eq!(history.older(""), Some("other"));
        assert_eq!(history.older(""), Some("same"));
    }

    #[test]
    fn recording_past_the_cap_drops_the_oldest_entry() {
        let mut history = ComposerHistory::new();
        for index in 0..=MAX_ENTRIES {
            history.record(&format!("entry {index}"));
        }

        let mut seen = Vec::new();
        while let Some(entry) = history.older("") {
            seen.push(entry.to_string());
        }
        assert_eq!(seen.len(), MAX_ENTRIES);
        assert_eq!(seen.first().map(String::as_str), Some("entry 100"));
        assert_eq!(seen.last().map(String::as_str), Some("entry 1"));
    }

    #[test]
    fn reconcile_keeps_the_shown_entry_and_detaches_an_edited_one() {
        let mut history = history_of(&["one", "two"]);
        history.older("draft");

        history.reconcile("two");
        assert!(history.is_browsing(), "unchanged text stays attached");

        history.reconcile("two, edited");
        assert!(!history.is_browsing());
        assert_eq!(history.newer(), None, "the stashed draft is gone");
    }

    #[test]
    fn record_returns_the_position_to_the_draft() {
        let mut history = history_of(&["one"]);
        history.older("draft");

        history.record("two");

        assert!(!history.is_browsing());
        assert_eq!(history.older(""), Some("two"));
    }
}
