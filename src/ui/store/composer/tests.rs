use super::*;
use std::sync::Arc;

fn store() -> ComposerStore {
    ComposerStore::new(Arc::default())
}

fn store_with_skills() -> (ComposerStore, tempfile::TempDir) {
    let root = tempfile::tempdir().unwrap();
    for (name, extra) in [
        ("review", "argument-hint: <path>\n"),
        ("help", ""),
        ("hidden", "user-invocable: false\n"),
    ] {
        let package = root.path().join(".agents/skills").join(name);
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(
            package.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: Review code\n{extra}---\nBody"),
        )
        .unwrap();
    }
    let skills = crate::skills::SkillCatalog::discover(
        None,
        root.path(),
        None,
        &crate::config::ToolLimits::default(),
    );
    (ComposerStore::new(Arc::new(skills)), root)
}

fn typed(store: &mut ComposerStore, text: &str) {
    store.edit(text, text.chars().count());
}

/// Submits `text` as the draft and settles it accepted, as an Agent acceptance does.
fn accept(store: &mut ComposerStore, text: &str) {
    typed(store, text);
    assert!(store.settle(text));
}

#[test]
fn edit_sets_the_draft_and_cursor_and_counts_lines() {
    let mut store = store();
    assert_eq!(&**store.draft(), "");
    assert_eq!(store.line_count(), 1);

    store.edit("one\ntwo", 2);

    assert_eq!(&**store.draft(), "one\ntwo");
    assert_eq!(store.cursor(), 2);
    assert_eq!(store.line_count(), 2);
}

#[test]
fn an_edit_to_the_same_text_keeps_the_same_draft() {
    let mut store = store();
    store.edit("same", 4);
    let before = store.draft().clone();

    store.edit("same", 4);
    assert!(
        Arc::ptr_eq(&before, store.draft()),
        "no-op republishes nothing"
    );

    store.edit("same", 1);
    assert!(
        !Arc::ptr_eq(&before, store.draft()),
        "a moved cursor is published, so the editor follows it"
    );
    assert_eq!(store.cursor(), 1);
}

#[test]
fn write_places_the_cursor() {
    let mut store = store();
    store.write("/review ", CursorPlacement::AfterToken(7));
    assert_eq!(store.cursor(), 7);
    store.write("/review", CursorPlacement::Start);
    assert_eq!(store.cursor(), 0);
    store.write("/review", CursorPlacement::End);
    assert_eq!(store.cursor(), 7);
}

#[test]
fn settle_clears_only_an_unchanged_draft_and_records_history() {
    let mut store = store();
    typed(&mut store, "hello");
    assert!(store.settle("hello"), "unchanged draft is cleared");
    assert_eq!(&**store.draft(), "");
    assert_eq!(store.cursor(), 0);

    typed(&mut store, "second");
    typed(&mut store, "second, then edited");
    assert!(!store.settle("second"), "an edited draft is kept");
    assert_eq!(&**store.draft(), "second, then edited");

    store.clear();
    assert!(store.older());
    assert_eq!(
        &**store.draft(),
        "second",
        "both accepted drafts were recorded"
    );
    assert!(store.older());
    assert_eq!(&**store.draft(), "hello");
}

#[test]
fn older_walks_newest_first_and_stops_at_the_oldest() {
    let mut store = store();
    accept(&mut store, "one");
    accept(&mut store, "two");

    assert!(store.older());
    assert_eq!(&**store.draft(), "two");
    assert_eq!(store.cursor(), 3, "the cursor goes to the end");
    assert!(store.older());
    assert_eq!(&**store.draft(), "one");
    assert!(!store.older());
    assert_eq!(&**store.draft(), "one");
}

#[test]
fn newer_walks_back_and_returns_the_draft_the_user_had() {
    for draft in ["half typed", ""] {
        let mut store = store();
        accept(&mut store, "one");
        accept(&mut store, "two");
        typed(&mut store, draft);

        assert!(store.older());
        assert!(store.older());
        assert_eq!(&**store.draft(), "one");
        assert!(store.newer());
        assert_eq!(&**store.draft(), "two");
        assert!(store.newer());
        assert_eq!(&**store.draft(), draft);
        assert!(!store.newer(), "not browsing, nothing newer");
    }
}

#[test]
fn history_with_no_entries_does_nothing() {
    let mut store = store();
    typed(&mut store, "typed");
    assert!(!store.older());
    assert!(!store.newer());
    assert_eq!(&**store.draft(), "typed");
}

#[test]
fn the_same_text_accepted_twice_in_a_row_is_stored_once() {
    let mut store = store();
    accept(&mut store, "same");
    accept(&mut store, "same");

    assert!(store.older());
    assert!(!store.older());
    assert_eq!(&**store.draft(), "same");
}

#[test]
fn editing_a_recalled_entry_makes_it_an_ordinary_draft() {
    let mut store = store();
    accept(&mut store, "one");
    accept(&mut store, "two");
    assert!(store.older());

    store.edit("two, edited", 11);

    assert!(!store.newer(), "the stashed draft is gone");
    assert!(store.older());
    assert_eq!(
        &**store.draft(),
        "two",
        "browsing starts over at the newest"
    );
}

#[test]
fn clearing_a_recalled_entry_starts_the_history_over() {
    let mut store = store();
    accept(&mut store, "one");
    accept(&mut store, "two");
    typed(&mut store, "half typed");
    assert!(store.older());

    store.clear();

    assert_eq!(&**store.draft(), "");
    assert!(!store.newer(), "the old draft is not restored");
    assert!(store.older());
    assert_eq!(
        &**store.draft(),
        "two",
        "the newest entry, not the one before it"
    );
}

#[test]
fn history_survives_clear() {
    let mut store = store();
    accept(&mut store, "keep");
    store.clear();
    assert!(store.older());
    assert_eq!(&**store.draft(), "keep");
}

#[test]
fn restore_merges_ahead_of_the_draft() {
    let mut store = store();
    typed(&mut store, "typing");

    store.restore("restored one\n\nrestored two");

    assert_eq!(&**store.draft(), "restored one\n\nrestored two\n\ntyping");
    assert_eq!(store.cursor(), store.draft().chars().count());
}

#[test]
fn restore_into_an_empty_draft_is_just_the_restored_text() {
    let mut store = store();
    store.restore("restored");
    assert_eq!(&**store.draft(), "restored");
    assert_eq!(store.cursor(), 8);
}

#[test]
fn restore_of_nothing_changes_nothing() {
    let mut store = store();
    typed(&mut store, "typing");
    let before = store.draft().clone();
    store.restore("");
    assert!(Arc::ptr_eq(&before, store.draft()));
}

#[test]
fn hint_follows_a_skill_command() {
    let (mut store, _root) = store_with_skills();
    assert_eq!(store.argument_hint(), "");

    typed(&mut store, "/review ");
    assert_eq!(store.argument_hint(), "<path>");

    typed(&mut store, "/help ");
    assert_eq!(
        store.argument_hint(),
        "",
        "a Skill without a hint shows none"
    );

    typed(&mut store, "/review ");
    typed(&mut store, "plain text");
    assert_eq!(store.argument_hint(), "");

    typed(&mut store, "/review ");
    typed(&mut store, "/hidden ");
    assert_eq!(
        store.argument_hint(),
        "",
        "a Skill the user cannot invoke shows none"
    );
}

#[test]
fn a_write_hides_the_hint_until_the_next_edit() {
    let (mut store, _root) = store_with_skills();
    typed(&mut store, "/review ");

    store.write("/review ", CursorPlacement::End);
    assert_eq!(store.argument_hint(), "");

    store.edit("/review ", 8);
    assert_eq!(store.argument_hint(), "<path>");
}

#[test]
fn clear_hides_the_hint() {
    let (mut store, _root) = store_with_skills();
    typed(&mut store, "/review ");
    store.clear();
    assert_eq!(store.argument_hint(), "");
}

#[test]
fn the_same_text_and_cursor_keep_the_draft_and_a_new_cursor_replaces_it() {
    let mut store = store();
    store.edit("abc", 3);
    let first = store.draft().clone();

    store.edit("abc", 3);
    assert!(Arc::ptr_eq(&first, store.draft()), "a true no-op");

    store.edit("abc", 1);
    assert!(
        !Arc::ptr_eq(&first, store.draft()),
        "a moved cursor is a change"
    );
    assert_eq!(&**store.draft(), "abc");
    assert_eq!(store.cursor(), 1);
}

#[test]
fn recalling_an_entry_equal_to_the_draft_still_moves_the_cursor_to_the_end() {
    let mut store = store();
    accept(&mut store, "same");
    store.edit("same", 1);
    let before = store.draft().clone();

    assert!(store.older());

    assert_eq!(store.cursor(), 4);
    assert!(!Arc::ptr_eq(&before, store.draft()));
}

#[test]
fn restored_text_ends_browsing_and_goes_ahead_of_the_shown_entry() {
    let mut store = store();
    accept(&mut store, "entry");
    assert!(store.older());

    store.restore("r");

    assert!(!store.newer(), "the restoration ended the browsing");
    assert_eq!(&**store.draft(), "r\n\nentry");
}

#[test]
fn the_line_count_follows_the_draft() {
    let mut store = store();
    assert_eq!(store.line_count(), 1);
    store.edit("a\nb\n", 4);
    assert_eq!(store.line_count(), 3);
    store.clear();
    assert_eq!(store.line_count(), 1);
}
