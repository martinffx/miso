use super::*;
use std::sync::Arc;

fn store() -> ComposerStore {
    ComposerStore::new(Arc::default())
}

fn store_with_skills() -> (ComposerStore, tempfile::TempDir) {
    let root = tempfile::tempdir().unwrap();
    let skills = crate::test_support::skill_catalog(
        root.path(),
        &[
            ("review", "argument-hint: <path>\n"),
            ("help", ""),
            ("hidden", "user-invocable: false\n"),
        ],
    );
    (ComposerStore::new(Arc::new(skills)), root)
}

fn typed(store: &mut ComposerStore, text: &str) {
    store.edit(text, text.chars().count());
}

/// Submits `text` as the draft and settles it accepted, as an Agent acceptance does.
fn accept(store: &mut ComposerStore, text: &str) {
    typed(store, text);
    assert!(store.settle(None, text, DraftKind::Prompt));
}

#[test]
fn edit_sets_the_draft_and_cursor() {
    let mut store = store();
    assert_eq!(&**store.draft(), "");

    store.edit("one\ntwo", 2);

    assert_eq!(&**store.draft(), "one\ntwo");
    assert_eq!(store.cursor(), 2);

    store.clear();
    assert_eq!(&**store.draft(), "");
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
fn preview_places_the_cursor() {
    let mut store = store();
    store.preview("/review ", CursorPlacement::AfterToken(7));
    assert_eq!(store.cursor(), 7);
    store.preview("/review", CursorPlacement::Start);
    assert_eq!(store.cursor(), 0);
    store.preview("/review", CursorPlacement::End);
    assert_eq!(store.cursor(), 7);
}

#[test]
fn the_cursor_is_always_a_position_in_the_draft() {
    let mut store = store();

    store.edit("ab", 99);
    assert_eq!(store.cursor(), 2, "an edit past the end lands on the end");

    store.preview("ab", CursorPlacement::AfterToken(99));
    assert_eq!(store.cursor(), 2, "a token longer than the text is clamped");

    store.preview("a\nb", CursorPlacement::Start);
    assert_eq!(
        store.cursor(),
        3,
        "multi-line text always ends with the cursor at the end"
    );
    store.preview("a\nb", CursorPlacement::AfterToken(1));
    assert_eq!(store.cursor(), 3);
}

#[test]
fn settle_clears_only_an_unchanged_draft_and_records_history() {
    let mut store = store();
    typed(&mut store, "hello");
    assert!(
        store.settle(None, "hello", DraftKind::Prompt),
        "unchanged draft is cleared"
    );
    assert_eq!(&**store.draft(), "");
    assert_eq!(store.cursor(), 0);

    typed(&mut store, "second");
    typed(&mut store, "second, then edited");
    assert!(
        !store.settle(None, "second", DraftKind::Prompt),
        "an edited draft is kept"
    );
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

    typed(&mut store, "/review src");
    assert_eq!(store.argument_hint(), "", "an argument replaces the hint");
    typed(&mut store, "/review \n ");
    assert_eq!(store.argument_hint(), "<path>", "blank arguments are none");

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
fn a_preview_hides_the_hint_until_the_next_edit() {
    let (mut store, _root) = store_with_skills();
    typed(&mut store, "/review ");

    store.preview("/review ", CursorPlacement::End);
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

/// Types `text` into the draft the way the Composer does: the whole text so far, cursor at the end.
fn shell_draft(store: &mut ComposerStore, command: &str) {
    typed(store, &format!("!{command}"));
    assert_eq!(store.draft_kind(), DraftKind::Shell);
}

#[test]
fn a_bang_first_in_an_empty_draft_opens_a_shell_draft_typed_or_pasted() {
    let mut typed_bang = store();
    assert_eq!(typed_bang.draft_kind(), DraftKind::Prompt);
    let before = typed_bang.draft().clone();
    typed(&mut typed_bang, "!");
    assert_eq!(typed_bang.draft_kind(), DraftKind::Shell);
    assert_eq!(&**typed_bang.draft(), "", "the bang is consumed");
    assert!(
        !Arc::ptr_eq(&before, typed_bang.draft()),
        "the draft is published as changed, so the editor drops its bang"
    );
    typed(&mut typed_bang, "ls");
    assert_eq!(&**typed_bang.draft(), "ls");
    assert_eq!(typed_bang.draft_kind(), DraftKind::Shell);

    let mut pasted = store();
    pasted.edit("!git status", 11);
    assert_eq!(pasted.draft_kind(), DraftKind::Shell);
    assert_eq!(&**pasted.draft(), "git status");
    assert_eq!(pasted.cursor(), 10, "the cursor follows the text it was in");
}

#[test]
fn a_bang_anywhere_else_is_ordinary_text() {
    let mut store = store();
    typed(&mut store, "a");
    typed(&mut store, "a!");
    assert_eq!(store.draft_kind(), DraftKind::Prompt);
    assert_eq!(&**store.draft(), "a!");

    let mut in_shell = self::store();
    shell_draft(&mut in_shell, "echo");
    typed(&mut in_shell, "echo !");
    assert_eq!(&**in_shell.draft(), "echo !");
    in_shell.clear();
    in_shell.edit("!", 1); // opens the Shell Draft
    in_shell.edit("!", 1);
    assert_eq!(
        &**in_shell.draft(),
        "!",
        "a bang typed into a Shell Draft is part of the command"
    );
}

#[test]
fn a_shell_draft_parses_no_skill_arguments() {
    let (mut store, _root) = store_with_skills();
    typed(&mut store, "!/review ");
    assert_eq!(store.draft_kind(), DraftKind::Shell);
    assert_eq!(store.argument_hint(), "");
}

#[test]
fn closing_a_shell_draft_keeps_its_text_as_a_prompt_draft() {
    let (mut store, _root) = store_with_skills();
    shell_draft(&mut store, "/review ");

    store.close_shell();

    assert_eq!(store.draft_kind(), DraftKind::Prompt);
    assert_eq!(&**store.draft(), "/review ");
    assert_eq!(store.cursor(), 8);
    assert_eq!(store.argument_hint(), "<path>", "now an ordinary draft");

    let before = store.draft().clone();
    store.close_shell();
    assert!(
        Arc::ptr_eq(&before, store.draft()),
        "closing a prompt is a no-op"
    );
}

#[test]
fn settling_a_shell_draft_returns_to_a_prompt_and_records_it_as_a_shell_entry() {
    let mut store = store();
    shell_draft(&mut store, "ls -la");

    assert!(store.settle(None, "ls -la", DraftKind::Shell));

    assert_eq!(store.draft_kind(), DraftKind::Prompt);
    assert_eq!(&**store.draft(), "");
    assert!(store.older());
    assert_eq!(
        store.draft_kind(),
        DraftKind::Shell,
        "history holds a Shell Draft entry"
    );
    assert_eq!(&**store.draft(), "ls -la");
}

#[test]
fn a_shell_submission_settles_only_a_draft_that_is_still_that_shell_draft() {
    let mut store = store();
    shell_draft(&mut store, "ls");
    store.close_shell();

    assert!(
        !store.settle(None, "ls", DraftKind::Shell),
        "the prompt `ls` is not the shell draft that was sent"
    );
    assert_eq!(&**store.draft(), "ls");
}

#[test]
fn recalling_a_shell_entry_reopens_a_shell_draft_and_stays_browsing() {
    let mut store = store();
    accept(&mut store, "prompt one");
    shell_draft(&mut store, "ls");
    assert!(store.settle(None, "ls", DraftKind::Shell));
    accept(&mut store, "prompt two");

    assert!(store.older());
    assert_eq!(store.draft_kind(), DraftKind::Prompt);
    assert_eq!(&**store.draft(), "prompt two");
    assert!(store.older());
    assert_eq!(store.draft_kind(), DraftKind::Shell);
    assert_eq!(&**store.draft(), "ls");
    assert_eq!(store.cursor(), 2);
    assert!(
        store.older(),
        "still browsing: Up goes on to the older entry"
    );
    assert_eq!(store.draft_kind(), DraftKind::Prompt);
    assert_eq!(&**store.draft(), "prompt one");
    assert!(store.newer());
    assert_eq!(store.draft_kind(), DraftKind::Shell);
    assert_eq!(&**store.draft(), "ls");
}

#[test]
fn browsing_away_from_a_shell_draft_and_back_restores_it() {
    let mut store = store();
    accept(&mut store, "older");
    shell_draft(&mut store, "half typed");

    assert!(store.older());
    assert_eq!(store.draft_kind(), DraftKind::Prompt);
    assert_eq!(&**store.draft(), "older");
    assert!(store.newer());

    assert_eq!(store.draft_kind(), DraftKind::Shell);
    assert_eq!(&**store.draft(), "half typed");
}

#[test]
fn closing_or_editing_a_recalled_shell_entry_ends_browsing() {
    let mut closed = store();
    shell_draft(&mut closed, "ls");
    assert!(closed.settle(None, "ls", DraftKind::Shell));
    assert!(closed.older());
    closed.close_shell();
    assert!(!closed.newer(), "`ls` is no longer the entry shown");

    let mut edited = store();
    shell_draft(&mut edited, "ls");
    assert!(edited.settle(None, "ls", DraftKind::Shell));
    assert!(edited.older());
    edited.edit("ls -a", 5);
    assert!(!edited.newer());
    assert_eq!(edited.draft_kind(), DraftKind::Shell);
}

#[test]
fn clearing_a_shell_draft_returns_to_a_prompt() {
    let mut store = store();
    shell_draft(&mut store, "ls");
    store.clear();
    assert_eq!(store.draft_kind(), DraftKind::Prompt);
    assert_eq!(&**store.draft(), "");
}

#[test]
fn restoring_prompt_text_closes_an_open_shell_draft_first() {
    let mut store = store();
    shell_draft(&mut store, "ls");

    store.restore("refused");

    assert_eq!(store.draft_kind(), DraftKind::Prompt);
    assert_eq!(&**store.draft(), "refused\n\nls");
}

#[test]
fn restoring_nothing_leaves_a_shell_draft_open_and_a_bang_in_restored_text_is_text() {
    let mut store = store();
    shell_draft(&mut store, "ls");
    store.restore("");
    assert_eq!(store.draft_kind(), DraftKind::Shell);

    let mut empty = self::store();
    empty.restore("!important");
    assert_eq!(empty.draft_kind(), DraftKind::Prompt);
    assert_eq!(&**empty.draft(), "!important");
}

#[test]
fn a_prompt_that_starts_with_a_bang_is_recalled_as_a_prompt() {
    let mut store = store();
    typed(&mut store, "abc");
    store.edit("!abc", 1);
    assert_eq!(store.draft_kind(), DraftKind::Prompt);
    assert!(store.settle(None, "!abc", DraftKind::Prompt));

    assert!(store.older());

    assert_eq!(store.draft_kind(), DraftKind::Prompt);
    assert_eq!(&**store.draft(), "!abc");
}

#[test]
fn browsing_away_from_a_prompt_that_starts_with_a_bang_and_back_restores_it() {
    let mut store = store();
    accept(&mut store, "older");
    typed(&mut store, "a");
    typed(&mut store, "!hello");
    assert_eq!(store.draft_kind(), DraftKind::Prompt);

    assert!(store.older());
    assert_eq!(&**store.draft(), "older");
    assert!(store.newer());

    assert_eq!(store.draft_kind(), DraftKind::Prompt);
    assert_eq!(&**store.draft(), "!hello");
}

fn subagent() -> Option<Uuid> {
    Some(Uuid::new_v4())
}

#[test]
fn switching_agents_keeps_each_draft_with_its_cursor_and_kind() {
    let (mut store, _root) = store_with_skills();
    let sub = subagent();
    store.edit("fix the parser", 3);
    let shell = subagent();

    store.view(sub);
    assert_eq!(&**store.draft(), "", "a Subagent starts with its own draft");
    store.edit("/review ", 8);
    assert_eq!(store.argument_hint(), "<path>");
    store.view(shell);
    shell_draft(&mut store, "ls -la");

    store.view(None);
    assert_eq!(&**store.draft(), "fix the parser");
    assert_eq!(store.cursor(), 3);
    assert_eq!(store.draft_kind(), DraftKind::Prompt);
    assert_eq!(store.argument_hint(), "");
    store.view(sub);
    assert_eq!(&**store.draft(), "/review ");
    assert_eq!(store.cursor(), 8);
    assert_eq!(
        store.argument_hint(),
        "<path>",
        "the hint is kept with its draft"
    );
    store.view(shell);
    assert_eq!(&**store.draft(), "ls -la");
    assert_eq!(store.draft_kind(), DraftKind::Shell);
    assert_eq!(store.viewed(), shell);
}

#[test]
fn a_draft_left_blank_is_not_kept_but_an_open_shell_draft_is() {
    let mut store = store();
    let (blank, open) = (subagent(), subagent());
    store.view(blank);
    store.edit("typed", 5);
    store.clear();
    store.view(open);
    store.edit("!", 1);

    store.view(None);

    store.view(blank);
    assert_eq!(
        (&**store.draft(), store.draft_kind()),
        ("", DraftKind::Prompt),
        "nothing written, nothing kept"
    );
    store.view(open);
    assert_eq!(
        store.draft_kind(),
        DraftKind::Shell,
        "an open Shell Draft is a draft"
    );
}

#[test]
fn a_late_acceptance_clears_the_draft_it_was_written_for_and_no_other() {
    let mut store = store();
    let sub = subagent();
    store.view(sub);
    store.edit("steer", 5);
    store.view(None);
    store.edit("steer", 5);

    assert!(store.settle(sub, "steer", DraftKind::Prompt));

    assert_eq!(
        &**store.draft(),
        "steer",
        "main's draft, the same text, stays"
    );
    store.view(sub);
    assert_eq!(
        &**store.draft(),
        "",
        "the Subagent's draft was the one cleared"
    );
}

#[test]
fn an_acceptance_settles_main_while_a_subagent_is_viewed() {
    let mut store = store();
    store.edit("hello", 5);
    let sub = subagent();
    store.view(sub);
    store.edit("other", 5);

    assert!(store.settle(None, "hello", DraftKind::Prompt));

    assert_eq!(&**store.draft(), "other");
    assert_eq!(store.viewed(), sub, "the view does not move");
    store.view(None);
    assert_eq!(&**store.draft(), "");
    assert!(store.older(), "main's history took it");
    assert_eq!(&**store.draft(), "hello");
}

#[test]
fn a_changed_draft_is_not_cleared_by_a_late_acceptance() {
    let mut store = store();
    let sub = subagent();
    store.view(sub);
    store.edit("steer", 5);
    store.view(None);

    assert!(!store.settle(sub, "other", DraftKind::Prompt));

    store.view(sub);
    assert_eq!(&**store.draft(), "steer");
}

#[test]
fn history_stays_with_main() {
    let mut store = store();
    accept(&mut store, "main one");
    let sub = subagent();
    store.view(sub);
    store.edit("to the sub", 10);

    assert!(!store.older(), "a Subagent recalls nothing");
    assert!(!store.newer());
    assert!(store.settle(sub, "to the sub", DraftKind::Prompt));

    store.view(None);
    assert!(store.older());
    assert_eq!(&**store.draft(), "main one");
    assert!(
        !store.older(),
        "what was sent to the Subagent is not in main's history"
    );
}

#[test]
fn restored_text_goes_to_mains_draft_whichever_agent_is_viewed() {
    let mut store = store();
    store.edit("later", 5);
    let sub = subagent();
    store.view(sub);
    store.edit("keep", 4);

    store.restore("restored");

    assert_eq!(
        &**store.draft(),
        "keep",
        "the Subagent's draft is untouched"
    );
    assert_eq!(store.viewed(), sub);
    store.view(None);
    assert_eq!(&**store.draft(), "restored\n\nlater");
    assert_eq!(store.cursor(), 15);
}

#[test]
fn forgetting_the_children_keeps_mains_draft_and_drops_every_subagents() {
    let mut store = store();
    let sub = subagent();
    store.edit("fix the parser", 3);
    store.view(sub);
    store.edit("for the child", 13);
    let other = subagent();
    store.view(other);
    store.edit("!ls", 3);

    store.forget_children();

    assert_eq!(store.viewed(), None);
    assert_eq!(&**store.draft(), "fix the parser");
    assert_eq!(store.cursor(), 3);
    store.view(sub);
    assert_eq!(&**store.draft(), "", "a Subagent's draft is gone");
    store.view(other);
    assert_eq!(store.draft_kind(), DraftKind::Prompt);
    assert_eq!(&**store.draft(), "");
}
