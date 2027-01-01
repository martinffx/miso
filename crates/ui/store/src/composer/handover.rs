//! What the Composer Store hands to the Miso that replaces this one: every unsent draft and
//! Composer History, as a value serde can write and read back. The reader may be a newer build,
//! so unknown fields are ignored and missing ones take their default.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{ComposerStore, DraftKind};

/// It holds the user's private text, so it has no `Debug`.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ComposerHandover {
    drafts: Vec<HandedDraft>,
    /// Composer History, oldest first.
    history: Vec<HandedEntry>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct HandedDraft {
    /// `None` is main.
    agent: Option<Uuid>,
    kind: DraftKind,
    text: String,
    /// Char offset in `text`.
    cursor: usize,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct HandedEntry {
    kind: DraftKind,
    text: String,
}

impl ComposerStore {
    /// Every unsent draft and Composer History. While history is browsed, main's draft is the
    /// one set aside, not the entry recalled.
    pub fn export(&self) -> ComposerHandover {
        let parked = self.parked.iter().map(|(agent, draft)| (*agent, draft));
        let drafts = std::iter::once((self.viewed, &self.shown))
            .chain(parked)
            .filter_map(|(agent, draft)| {
                let set_aside = match agent {
                    None => self.history.set_aside(draft.kind, &draft.text),
                    Some(_) => None,
                };
                let (kind, text, cursor) = match set_aside {
                    // History keeps no cursor for it: Down puts it at the end.
                    Some((kind, text)) => (*kind, text.as_str(), text.chars().count()),
                    None => (draft.kind, &*draft.text, draft.cursor),
                };
                // An empty Shell Draft is open, so it is handed over.
                (!text.is_empty() || kind == DraftKind::Shell).then(|| HandedDraft {
                    agent,
                    kind,
                    text: text.to_string(),
                    cursor,
                })
            })
            .collect();
        let history = self
            .history
            .entries()
            .map(|(kind, text)| HandedEntry {
                kind: *kind,
                text: text.clone(),
            })
            .collect();
        ComposerHandover { drafts, history }
    }

    /// Takes over what another store exported. For a store nothing has been written in.
    pub fn import(&mut self, handover: ComposerHandover) {
        for entry in handover.history {
            if !entry.text.is_empty() {
                self.history.record(entry.kind, &entry.text);
            }
        }
        for draft in handover.drafts {
            self.acting_on(draft.agent, |store| {
                store.shown.kind = draft.kind;
                store.apply(&draft.text, draft.cursor);
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composer::CursorPlacement;
    use std::sync::Arc;

    fn store() -> ComposerStore {
        ComposerStore::new(Arc::default())
    }

    /// What the successor holds: `old`'s drafts and history, by way of the written form.
    fn relaunched(old: &ComposerStore) -> ComposerStore {
        read(&serde_json::to_string(&old.export()).unwrap())
    }

    fn read(json: &str) -> ComposerStore {
        let mut new = store();
        new.import(serde_json::from_str(json).unwrap());
        new
    }

    fn shown(store: &ComposerStore) -> (DraftKind, &str, usize) {
        (store.draft_kind(), store.draft(), store.cursor())
    }

    fn accept(store: &mut ComposerStore, kind: DraftKind, text: &str) {
        store.settle(None, text, kind);
    }

    #[test]
    fn every_draft_comes_back_with_its_text_cursor_and_kind() {
        let (first, second) = (Uuid::new_v4(), Uuid::new_v4());
        let mut old = store();
        old.edit("fix the\nparser é", 3);
        old.view(Some(first));
        old.edit("for the child", 13);
        old.view(Some(second));
        old.edit("!ls -l", 3);

        let mut new = relaunched(&old);

        assert_eq!(new.viewed(), None, "a fresh TUI views main");
        assert_eq!(shown(&new), (DraftKind::Prompt, "fix the\nparser é", 3));
        new.view(Some(first));
        assert_eq!(shown(&new), (DraftKind::Prompt, "for the child", 13));
        new.view(Some(second));
        assert_eq!(shown(&new), (DraftKind::Shell, "ls -l", 2));
    }

    #[test]
    fn an_empty_shell_draft_stays_open() {
        let mut old = store();
        old.edit("!", 1);

        assert_eq!(shown(&relaunched(&old)), (DraftKind::Shell, "", 0));
    }

    #[test]
    fn composer_history_comes_back_in_order_with_its_kinds() {
        let mut old = store();
        accept(&mut old, DraftKind::Prompt, "first");
        accept(&mut old, DraftKind::Shell, "ls");

        let mut new = relaunched(&old);

        assert!(new.older());
        assert_eq!(shown(&new), (DraftKind::Shell, "ls", 2));
        assert!(new.older());
        assert_eq!(shown(&new), (DraftKind::Prompt, "first", 5));
        assert!(!new.older());
    }

    #[test]
    fn browsing_history_hands_over_the_draft_set_aside() {
        let mut old = store();
        accept(&mut old, DraftKind::Prompt, "sent");
        old.edit("unsent", 2);
        old.older();

        let mut new = relaunched(&old);

        // Composer History keeps no cursor for the draft: Down puts it at the end, as here.
        assert_eq!(shown(&new), (DraftKind::Prompt, "unsent", 6));
        assert!(new.older());
        assert_eq!(&**new.draft(), "sent");

        old.view(Some(Uuid::new_v4()));
        assert_eq!(&**relaunched(&old).draft(), "unsent", "main is parked");
    }

    #[test]
    fn a_blank_draft_set_aside_comes_back_blank() {
        let mut old = store();
        accept(&mut old, DraftKind::Prompt, "sent");
        old.older();

        assert_eq!(&**relaunched(&old).draft(), "");
    }

    #[test]
    fn a_recalled_entry_since_replaced_is_the_draft() {
        let mut old = store();
        accept(&mut old, DraftKind::Prompt, "sent");
        old.edit("unsent", 6);
        old.older();
        old.preview("/review ", CursorPlacement::End);

        assert_eq!(&**relaunched(&old).draft(), "/review ");
    }

    #[test]
    fn unknown_and_missing_fields_and_a_cursor_past_the_text_are_tolerated() {
        let new = read(
            r#"{"later":1,"drafts":[{"text":"né","cursor":99,"later":true}],
                "history":[{"text":"sent","later":[]},{}]}"#,
        );

        assert_eq!(shown(&new), (DraftKind::Prompt, "né", 2));
        let mut new = new;
        assert!(new.older());
        assert_eq!(&**new.draft(), "sent");
        assert!(!new.older(), "an entry with no text is nothing to recall");

        assert_eq!(shown(&read("{}")), (DraftKind::Prompt, "", 0));
    }

    #[test]
    fn the_argument_hint_is_read_from_the_successors_skills() {
        let root = tempfile::tempdir().unwrap();
        let skills = Arc::new(crate::test_support::skill_catalog(
            root.path(),
            &[("review", "argument-hint: <path>\n")],
        ));
        let mut old = ComposerStore::new(skills.clone());
        old.edit("/review ", 8);

        let mut new = ComposerStore::new(skills);
        new.import(old.export());

        assert_eq!(new.argument_hint(), "<path>");
    }
}
