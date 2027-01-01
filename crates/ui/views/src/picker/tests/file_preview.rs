//! The File Reference picker's preview: the highlighted row written over the `@` token, and what
//! each key and edit then does to the draft.

use super::*;
use crate::PickStores;
use chrono::DateTime;
use miso_core::definitions::AgentCatalog;
use miso_core::frecency::Frecency;
use std::path::Path;

const LIMIT: usize = miso_core::input_limits::MAX_USER_INPUT_CHARS;

fn picks_in(dir: &Path) -> PickStores {
    PickStores {
        commands: Frecency::at(dir.join("command-picks.json")),
        files: Frecency::at(dir.join("file-picks.json")),
    }
}

/// A Picker that remembers its Picks in `dir`, with the `general` Agent when `agents`.
pub(super) fn previewing(dir: &Path, agents: bool) -> Fixture {
    let mut fixture = fixture().with_startup(StartupSelectionMetadata {
        picks: Some(picks_in(dir)),
        ..StartupSelectionMetadata::default()
    });
    if agents {
        fixture
            .picker
            .set_agent_catalog(Arc::new(AgentCatalog::default()));
    }
    fixture
}

pub(super) fn picked(dir: &Path, name: &str) -> f64 {
    picks_in(dir).files.scores(DateTime::UNIX_EPOCH).of(name)
}

impl Fixture {
    /// Opens the picker on an `@` typed between `before` and `after`.
    fn opens_between(&mut self, before: &str, after: &str) {
        self.edits(
            &format!("{before}@{after}"),
            before.chars().count() + '@'.len_utf8(),
        );
        self.ui
            .borrow_mut()
            .dispatch(UiAction::OpenPicker(PickerRequest::Files));
        self.event();
    }

    /// The Composer types `typed` at the cursor.
    pub(super) fn types_at_cursor(&mut self, typed: &str) {
        let (draft, cursor) = (self.draft(), self.cursor());
        let head: String = draft.chars().take(cursor).collect();
        let tail: String = draft.chars().skip(cursor).collect();
        self.edits(
            &format!("{head}{typed}{tail}"),
            cursor + typed.chars().count(),
        );
    }

    fn backspaces(&mut self) {
        let (draft, cursor) = (self.draft(), self.cursor());
        let Some(at) = cursor.checked_sub(1) else {
            return;
        };
        let text: String = draft
            .chars()
            .enumerate()
            .filter_map(|(index, ch)| (index != at).then_some(ch))
            .collect();
        self.edits(&text, at);
    }

    pub(super) fn down(&mut self) -> String {
        self.forwards(PickerKey::Next);
        self.draft()
    }

    pub(super) fn up(&mut self) -> String {
        self.forwards(PickerKey::Previous);
        self.draft()
    }

    pub(super) fn tabs(&mut self) -> String {
        self.forwards(PickerKey::Complete);
        self.draft()
    }
}

#[test]
fn every_highlight_move_previews_the_row_and_esc_puts_the_query_back() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = previewing(dir.path(), false);
    fixture.opens_files_after("open ");
    fixture.finds(&["a.rs", "b.rs", "c.rs"]);

    assert_eq!(fixture.down(), "open @b.rs");
    assert_eq!(fixture.cursor(), 10);
    assert_eq!(fixture.down(), "open @c.rs");
    assert_eq!(fixture.down(), "open @a.rs");
    assert_eq!(fixture.up(), "open @c.rs");
    assert!(fixture.is_open());

    fixture.forwards(PickerKey::Close);

    assert_eq!(fixture.draft(), "open @");
    assert_eq!(fixture.cursor(), 6);
    assert!(!fixture.is_open());
    assert!(!dir.path().join("file-picks.json").exists());
    assert!(fixture.sent.try_recv().is_err());
}

#[test]
fn down_then_enter_or_esc_keeps_the_lines_below() {
    let dir = tempfile::tempdir().unwrap();
    let below = "\nsecond\nthird";
    let mut fixture = previewing(dir.path(), false);
    fixture.opens_between("see ", below);
    fixture.finds(&["a.rs", "b.rs", "c.rs"]);
    fixture.down();
    assert_eq!(fixture.down(), format!("see @c.rs{below}"));
    assert_eq!(fixture.cursor(), 9);
    fixture.forwards(PickerKey::Select);
    assert_eq!(fixture.draft(), format!("see @c.rs {below}"));
    assert_eq!(fixture.cursor(), 10);
    assert!(picked(dir.path(), "c.rs") > 0.0);

    fixture.edits("", 0);
    fixture.opens_between("see ", below);
    fixture.finds(&["a.rs", "b.rs"]);
    fixture.down();
    fixture.down();
    fixture.forwards(PickerKey::Close);
    assert_eq!(fixture.draft(), format!("see @{below}"));
    assert_eq!(fixture.cursor(), 5);
}

#[test]
fn text_right_after_the_cursor_is_kept_apart_from_the_preview() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = previewing(dir.path(), false);
    fixture.opens_between("see ", "now");
    fixture.finds(&["a.rs", "b.rs"]);

    assert_eq!(fixture.down(), "see @b.rs now");
    assert_eq!(fixture.cursor(), 9);
    assert_eq!(fixture.down(), "see @a.rs now");
    fixture.forwards(PickerKey::Close);
    assert_eq!(fixture.draft(), "see @now");

    fixture.edits("", 0);
    fixture.opens_between("see ", "now");
    fixture.finds(&["a.rs"]);
    fixture.down();
    fixture.types_at_cursor(" ");
    assert_eq!(fixture.draft(), "see @a.rs now");
    assert_eq!(fixture.cursor(), 10);
}

#[test]
fn a_space_over_a_preview_accepts_it_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = previewing(dir.path(), false);
    fixture.opens_files_after("open ");
    fixture.finds(&["a.rs", "b.rs"]);
    fixture.down();

    fixture.types_at_cursor(" ");

    assert_eq!(fixture.draft(), "open @b.rs ");
    assert_eq!(fixture.cursor(), 11);
    assert!(!fixture.is_open());
    assert_eq!(picked(dir.path(), "b.rs"), picked_once());
}

#[test]
fn a_space_over_a_preview_leaves_one_space_before_the_text_after_it() {
    for (after, expected) in [
        (" now", "see @a.rs now"),
        ("\tnow", "see @a.rs\tnow"),
        ("\nbelow", "see @a.rs \nbelow"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut fixture = previewing(dir.path(), false);
        fixture.opens_between("see ", after);
        fixture.finds(&["a.rs"]);
        fixture.down();

        fixture.types_at_cursor(" ");

        assert_eq!(fixture.draft(), expected);
        assert_eq!(fixture.cursor(), 10, "{after:?}");
        assert!(!fixture.is_open(), "{after:?}");
    }
}

#[test]
fn a_prompt_taking_the_screen_puts_the_typed_query_back() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = previewing(dir.path(), false);
    fixture.opens_files_after("open ");
    fixture.finds(&["a.rs", "b.rs"]);
    fixture.down();

    // What the Frame Step for a prompt asks of the Picker.
    fixture.ui.borrow_mut().dispatch(UiAction::ClosePicker);
    fixture.event();

    assert_eq!(fixture.draft(), "open @");
    assert_eq!(fixture.cursor(), 6);
    assert!(!fixture.is_open());
    assert!(!dir.path().join("file-picks.json").exists());
}

/// The score of a file picked once just now.
fn picked_once() -> f64 {
    let dir = tempfile::tempdir().unwrap();
    picks_in(dir.path()).files.record("x", DateTime::UNIX_EPOCH);
    picked(dir.path(), "x")
}

#[test]
fn enter_after_a_preview_records_one_pick() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = previewing(dir.path(), false);
    fixture.opens_files_after("");
    fixture.finds(&["a.rs", "b.rs"]);
    fixture.down();

    fixture.forwards(PickerKey::Select);

    assert_eq!(fixture.draft(), "@b.rs ");
    assert_eq!(fixture.cursor(), 6);
    assert_eq!(picked(dir.path(), "b.rs"), picked_once());
}

#[test]
fn a_space_while_the_draft_shows_the_query_is_part_of_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = previewing(dir.path(), false);
    fixture.opens_files_after("");
    fixture.finds(&["tests/picker.rs", "src/picker.rs"]);
    fixture.types_at_cursor("picker tests");

    assert!(fixture.is_open());
    assert_eq!(fixture.down(), "@tests/picker.rs");
}

#[test]
fn a_letter_or_backspace_over_a_preview_edits_the_typed_query() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = previewing(dir.path(), false);
    fixture.opens_between("x ", "\nbelow");
    fixture.types_at_cursor("s");
    fixture.finds(&["src/a.rs", "src/b.rs"]);
    fixture.down();

    fixture.types_at_cursor("r");
    assert_eq!(fixture.draft(), "x @sr\nbelow");
    assert_eq!(fixture.cursor(), 5);

    fixture.down();
    fixture.backspaces();
    assert_eq!(fixture.draft(), "x @s\nbelow");
    assert_eq!(fixture.cursor(), 4);

    fixture.backspaces();
    fixture.down();
    fixture.backspaces();
    assert_eq!(fixture.draft(), "x \nbelow", "the `@` itself is deleted");
    assert_eq!(fixture.cursor(), 2);
    assert!(!fixture.is_open());
    assert!(!dir.path().join("file-picks.json").exists());
}

#[test]
fn any_other_edit_over_a_preview_keeps_the_draft_and_records_the_row() {
    type Edit = fn(&mut Fixture);
    let edits: [(Edit, &str); 4] = [
        (|f| f.types_at_cursor("pasted"), "@b.rspasted"),
        (|f| f.types_at_cursor("\n"), "@b.rs\n"),
        (
            |f| {
                f.composer.borrow_mut().restore("queued");
                f.event();
            },
            "queued\n\n@b.rs",
        ),
        (|f| f.edits("pre @b.rs", 9), "pre @b.rs"),
    ];
    for (edit, expected) in edits {
        let dir = tempfile::tempdir().unwrap();
        let mut fixture = previewing(dir.path(), false);
        fixture.opens_files_after("");
        fixture.finds(&["a.rs", "b.rs"]);
        fixture.down();

        edit(&mut fixture);

        assert_eq!(fixture.draft(), expected);
        assert!(!fixture.is_open(), "{expected}");
        assert_eq!(picked(dir.path(), "b.rs"), picked_once(), "{expected}");
    }
}

#[test]
fn an_agent_accepted_by_a_space_or_another_edit_is_not_recorded() {
    for typed in [" ", "pasted"] {
        let dir = tempfile::tempdir().unwrap();
        let mut fixture = previewing(dir.path(), true);
        fixture.opens_files_after("");
        fixture.finds(&["a.rs"]);
        fixture.tabs();

        fixture.types_at_cursor(typed);

        assert_eq!(fixture.draft(), format!("@general{typed}"));
        assert!(!fixture.is_open());
        assert!(!dir.path().join("file-picks.json").exists());
    }
}

#[test]
fn restored_text_over_the_query_closes_the_picker() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = previewing(dir.path(), false);
    fixture.opens_between("abc ", "");
    fixture.finds(&["a.rs"]);

    fixture.composer.borrow_mut().restore("hey @ you");
    fixture.event();

    assert_eq!(fixture.draft(), "hey @ you\n\nabc @");
    assert!(!fixture.is_open());
}

#[test]
fn a_path_holding_an_at_is_replaced_whole() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = previewing(dir.path(), false);
    fixture.opens_between("see ", "\nbelow");
    fixture.finds(&["a @b.rs", "c.rs"]);
    assert_eq!(fixture.down(), "see @c.rs\nbelow");
    assert_eq!(fixture.down(), "see @\"a @b.rs\"\nbelow");
    assert_eq!(fixture.down(), "see @c.rs\nbelow");
    assert_eq!(fixture.up(), "see @\"a @b.rs\"\nbelow");

    fixture.forwards(PickerKey::Select);

    assert_eq!(fixture.draft(), "see @\"a @b.rs\" \nbelow");
}

#[test]
fn offsets_count_characters_in_wide_and_combining_text() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = previewing(dir.path(), false);
    let (before, after) = ("日本 e\u{301} ", "\n後");
    fixture.opens_between(before, after);
    fixture.finds(&["ファイル e\u{301}.rs", "z.rs"]);
    fixture.types_at_cursor("e\u{301}");
    let reference = "@\"ファイル e\u{301}.rs\"";

    assert_eq!(fixture.down(), format!("{before}{reference}{after}"));
    assert_eq!(
        fixture.cursor(),
        format!("{before}{reference}").chars().count()
    );
    fixture.forwards(PickerKey::Close);
    assert_eq!(fixture.draft(), format!("{before}@e\u{301}{after}"));
}

#[test]
fn a_letter_then_esc_after_a_quoted_preview_leaves_the_typed_query() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = previewing(dir.path(), false);
    fixture.opens_between("see ", "\n後");
    fixture.finds(&["ファ イル.rs", "z.rs"]);
    fixture.down();
    assert_eq!(fixture.down(), "see @z.rs\n後");
    assert_eq!(fixture.down(), "see @\"ファ イル.rs\"\n後");

    fixture.types_at_cursor("ル");
    assert_eq!(fixture.draft(), "see @ル\n後");
    fixture.down();
    fixture.forwards(PickerKey::Close);

    assert_eq!(fixture.draft(), "see @ル\n後");
    assert_eq!(fixture.cursor(), 6);
}

/// A draft of `LIMIT - spare` characters ending in the `@` that opened the picker.
fn near_the_limit(fixture: &mut Fixture, spare: usize) -> String {
    let before = format!("{} ", "x".repeat(LIMIT - spare - 2));
    fixture.opens_files_after(&before);
    before
}

#[test]
fn a_preview_past_the_input_limit_leaves_the_draft() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = previewing(dir.path(), false);
    let before = near_the_limit(&mut fixture, 5);
    fixture.finds(&["a.rs", "long-name.rs", "z.rs"]);

    assert_eq!(fixture.down(), format!("{before}@"), "from the query");
    assert_eq!(fixture.down(), format!("{before}@z.rs"));
    assert_eq!(fixture.down(), format!("{before}@a.rs"));
    assert_eq!(fixture.down(), format!("{before}@a.rs"), "from a preview");
    assert!(fixture.is_open());

    // The draft still shows `a.rs`, so that is what a space accepts.
    fixture.types_at_cursor(" ");
    assert_eq!(fixture.draft(), format!("{before}@a.rs "));
    assert!(picked(dir.path(), "a.rs") > 0.0);
    assert_eq!(picked(dir.path(), "long-name.rs"), 0.0);
}

#[test]
fn over_a_row_that_did_not_fit_enter_refuses_and_esc_and_tab_carry_on() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = previewing(dir.path(), false);
    let before = near_the_limit(&mut fixture, 5);
    fixture.finds(&["a.rs", "long-name.rs"]);
    fixture.down();
    fixture.down();
    fixture.down();

    assert_eq!(fixture.tabs(), format!("{before}@a.rs"), "Tab wraps on");
    fixture.down();
    fixture.forwards(PickerKey::Close);
    assert_eq!(fixture.draft(), format!("{before}@"));

    fixture.edits("", 0);
    let before = near_the_limit(&mut fixture, 5);
    fixture.finds(&["a.rs", "long-name.rs"]);
    fixture.down();
    fixture.down();
    fixture.down();
    fixture.forwards(PickerKey::Select);

    assert_eq!(fixture.draft(), format!("{before}@a.rs"));
    assert!(!fixture.is_open());
    assert!(!dir.path().join("file-picks.json").exists());
}

#[test]
fn extending_past_the_input_limit_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = previewing(dir.path(), false);
    let before = near_the_limit(&mut fixture, 3);
    fixture.types_at_cursor("d");
    fixture.finds(&["dir/a.rs", "dir/b.rs"]);
    let typed = format!("{before}@d");

    for _ in 0..2 {
        assert_eq!(fixture.tabs(), typed);
        assert_eq!(fixture.cursor(), typed.chars().count());
    }
    assert!(fixture.is_open());
    assert!(!dir.path().join("file-picks.json").exists());

    // The query is still `d`, over both files, and typing goes on from it.
    let rows = fixture.drawn();
    assert!(
        rows.contains("dir/a.rs") && rows.contains("dir/b.rs"),
        "{rows}"
    );
    fixture.types_at_cursor("b");
    assert_eq!(fixture.draft(), format!("{typed}b"));
    assert!(!fixture.drawn().contains("dir/a.rs"));
    fixture.forwards(PickerKey::Close);
    assert_eq!(fixture.draft(), format!("{typed}b"));
}

#[test]
fn a_letter_over_a_preview_is_refused_when_the_typed_query_would_pass_the_limit() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = previewing(dir.path(), false);
    let before = near_the_limit(&mut fixture, 8);
    fixture.types_at_cursor("a b c d ");
    let typed = format!("{before}@a b c d ");
    assert_eq!(typed.chars().count(), LIMIT);
    fixture.finds(&["abcd"]);
    fixture.down();
    assert_eq!(fixture.draft(), format!("{before}@abcd"));

    fixture.types_at_cursor("d");

    assert_eq!(fixture.draft(), typed);
    assert!(fixture.is_open());
}

/// No sequence of keys loses the text around the `@` token.
#[test]
fn no_key_sequence_loses_the_text_around_the_token() {
    const BEFORE: &str = "keep me @x\nline ";
    const AFTER: &str = "\ntail one\ntail two";
    const KEYS: [&str; 10] = [
        "down", "up", "tab", "o", "space", "newline", "back", "enter", "esc", "files",
    ];
    let mut fixture = None;
    let sequences = KEYS.len().pow(4);
    for sequence in 0..sequences {
        // A fresh Agent now and then: its connection keeps every call it was sent.
        if sequence % 100 == 0 {
            let mut fresh = self::fixture();
            fresh
                .picker
                .set_agent_catalog(Arc::new(AgentCatalog::default()));
            fixture = Some(fresh);
        }
        let fixture = fixture.as_mut().unwrap();
        fixture.edits("", 0);
        fixture.opens_between(BEFORE, AFTER);
        let mut pressed = Vec::new();
        for place in 0..4 {
            let key = KEYS[sequence / KEYS.len().pow(place) % KEYS.len()];
            pressed.push(key);
            match key {
                "down" => drop(fixture.down()),
                "up" => drop(fixture.up()),
                "tab" => drop(fixture.tabs()),
                "space" => fixture.types_at_cursor(" "),
                "newline" => fixture.types_at_cursor("\n"),
                "back" => fixture.backspaces(),
                "enter" => fixture.forwards(PickerKey::Select),
                "esc" => fixture.forwards(PickerKey::Close),
                "files" => fixture.finds(&["on one.rs", "or.rs", "two.rs"]),
                typed => fixture.types_at_cursor(typed),
            }
            let draft = fixture.draft();
            let token = draft
                .strip_prefix(BEFORE)
                .and_then(|rest| rest.strip_suffix(AFTER))
                .unwrap_or_else(|| panic!("{pressed:?}: {draft:?}"));
            assert!(
                token.is_empty() || token.starts_with('@'),
                "{pressed:?}: {draft:?}"
            );
            if !fixture.is_open() {
                // Esc leaves what was typed, never a reference that was only previewed.
                if key == "esc" {
                    assert!(
                        token.chars().all(|ch| "@o \n".contains(ch)),
                        "{pressed:?}: {draft:?}"
                    );
                }
                // From here the keys are ordinary editing, which may delete anything.
                break;
            }
        }
    }
}
