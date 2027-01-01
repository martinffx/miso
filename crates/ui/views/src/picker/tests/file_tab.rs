//! Tab in the File Reference picker, and what it and the other highlight moves may do while the
//! files are still being scanned.

use super::file_preview::{picked, previewing};
use super::*;

#[test]
fn tab_extends_to_the_shared_start_and_then_shows_each_row_wrapping() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = previewing(dir.path(), false);
    fixture.opens_files_after("");
    fixture.types_at_cursor("crates/ui/v");
    fixture.finds(&["crates/ui/views/a.rs", "crates/ui/views/b.rs", "x.rs"]);

    assert_eq!(fixture.tabs(), "@crates/ui/views/");
    assert_eq!(fixture.cursor(), 17);
    assert!(fixture.is_open());
    assert_eq!(fixture.tabs(), "@crates/ui/views/a.rs");
    assert_eq!(fixture.tabs(), "@crates/ui/views/b.rs");
    assert_eq!(fixture.tabs(), "@crates/ui/views/a.rs");
    assert_eq!(fixture.up(), "@crates/ui/views/b.rs", "Shift+Tab goes back");

    fixture.forwards(PickerKey::Close);

    assert_eq!(fixture.draft(), "@crates/ui/views/");
    assert!(fixture.sent.try_recv().is_err());
}

#[test]
fn tab_extends_through_an_accent_stored_as_a_separate_mark() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = previewing(dir.path(), false);
    fixture.opens_files_after("");
    fixture.types_at_cursor("caf");
    fixture.finds(&["cafe\u{301}-a.md", "cafe\u{301}-b.md"]);

    assert_eq!(fixture.tabs(), "@cafe\u{301}-");
    assert_eq!(fixture.tabs(), "@cafe\u{301}-a.md");
}

#[test]
fn extending_counts_every_match_not_only_those_listed() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = previewing(dir.path(), false);
    let mut paths: Vec<String> = (0..60).map(|at| format!("dir/aa-{at:02}.rs")).collect();
    paths.push("dir/b.rs".to_string());
    let found: Vec<&str> = paths.iter().map(String::as_str).collect();
    fixture.opens_files_after("");
    fixture.types_at_cursor("d");
    fixture.finds(&found);

    assert_eq!(fixture.tabs(), "@dir/", "the 61st match shares less");
}

#[test]
fn a_dot_slash_query_is_kept_when_extended() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = previewing(dir.path(), true);
    fixture.opens_files_after("");
    fixture.types_at_cursor("./gen");
    fixture.finds(&["gen/a.rs", "gen/b.rs"]);

    assert_eq!(fixture.tabs(), "@./gen/");
}

#[test]
fn agents_count_as_rows_when_extending() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = previewing(dir.path(), true);
    fixture.opens_files_after("");
    fixture.types_at_cursor("g");
    fixture.finds(&["genuine.rs"]);

    assert_eq!(fixture.tabs(), "@gen");
    assert_eq!(fixture.tabs(), "@general");
    assert_eq!(fixture.tabs(), "@genuine.rs");
}

#[test]
fn an_extension_that_needs_quoting_is_still_the_query() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = previewing(dir.path(), false);
    fixture.opens_files_after("");
    fixture.types_at_cursor("my");
    fixture.finds(&["my file a.rs", "my file b.rs"]);

    assert_eq!(fixture.tabs(), "@my file ");
    fixture.types_at_cursor("b");
    fixture.forwards(PickerKey::Select);

    assert_eq!(fixture.draft(), "@\"my file b.rs\" ");
}

#[test]
fn tab_accepts_the_only_file_and_records_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = previewing(dir.path(), false);
    fixture.opens_files_after("");
    fixture.finds(&["only.rs"]);

    assert_eq!(fixture.tabs(), "@only.rs ");

    assert!(!fixture.is_open());
    assert!(picked(dir.path(), "only.rs") > 0.0);
    assert!(fixture.sent.try_recv().is_err());
}

#[test]
fn tab_accepts_the_only_agent_and_records_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = previewing(dir.path(), true);
    fixture.opens_files_after("");
    fixture.finds(&[]);

    assert_eq!(fixture.tabs(), "@general ");

    assert!(!fixture.is_open());
    assert!(!dir.path().join("file-picks.json").exists());
}

#[test]
fn tab_does_nothing_when_the_scan_found_nothing_or_nothing_matches() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = previewing(dir.path(), false);
    fixture.opens_files_after("");
    fixture.finds(&[]);
    assert_eq!(fixture.tabs(), "@");
    assert_eq!(fixture.down(), "@");
    assert!(fixture.is_open());

    fixture.opens_files_after("");
    fixture.finds(&["a.rs"]);
    fixture.types_at_cursor("zz");
    assert_eq!(fixture.tabs(), "@zz");
    assert!(fixture.is_open());
}

#[test]
fn while_scanning_the_loading_row_is_never_previewed_or_picked() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = previewing(dir.path(), false);
    fixture.opens_files_after("");
    assert_eq!(fixture.tabs(), "@");
    assert_eq!(fixture.down(), "@");
    assert_eq!(fixture.up(), "@");
    fixture.types_at_cursor("a");
    assert!(fixture.drawn().contains("scanning files"));
    assert!(fixture.is_open());
    assert!(!dir.path().join("file-picks.json").exists());
}

#[test]
fn while_scanning_tab_only_previews_agents_and_the_highlight_passes_the_loading_row() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = previewing(dir.path(), true);
    fixture.opens_files_after("");
    fixture.types_at_cursor("gen");

    assert_eq!(fixture.tabs(), "@general", "neither accepted nor extended");
    assert_eq!(fixture.tabs(), "@general");
    assert_eq!(fixture.down(), "@general");
    assert_eq!(fixture.up(), "@general");
    assert!(fixture.is_open());
}

#[test]
fn files_that_arrive_during_a_preview_keep_the_row_and_the_draft() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = previewing(dir.path(), true);
    fixture.opens_files_after("");
    fixture.tabs();

    fixture.finds(&["a.rs"]);

    assert_eq!(fixture.draft(), "@general");
    assert!(fixture.drawn().lines().next().unwrap().starts_with('>'));
    assert!(!fixture.drawn().contains("scanning files"));
    assert_eq!(fixture.tabs(), "@a.rs");
    fixture.types_at_cursor("g");
    assert_eq!(fixture.draft(), "@g", "a letter edits the typed query");
}
