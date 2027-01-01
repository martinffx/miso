//! Tab and Shift+Tab in the Command Picker.

use super::commands::types;
use super::ranking::{offered, with_skills};
use super::*;
use crate::PickStores;
use chrono::Utc;
use miso_core::frecency::Frecency;

const SPEC: &[(&str, &str)] = &[
    ("spec-brainstorm", "Design first"),
    ("spec-loop", "Run it"),
    ("spec-plan", "Write it"),
];

/// The draft after Tab.
fn tab(fixture: &mut Fixture) -> String {
    fixture.forwards(PickerKey::Complete);
    fixture.draft()
}

/// The preview of `row`, which is drawn as its name behind a `/`.
fn preview(row: &str) -> String {
    format!("{row} ")
}

/// A Picker with the `spec-*` Skills, its `/` picker open on `/query`.
fn browsing(query: &str) -> Fixture {
    let mut fixture = fixture();
    with_skills(&mut fixture, SPEC);
    fixture.opens_after("/");
    types(&mut fixture, query);
    fixture
}

#[test]
fn tab_extends_to_the_shared_start_and_then_shows_each_row_wrapping() {
    let mut fixture = browsing("sp");

    assert_eq!(tab(&mut fixture), "/spec-");
    assert_eq!(fixture.cursor(), 6);
    assert!(fixture.is_open());

    let rows = offered(&mut fixture);
    assert_eq!(rows[..3], ["/spec-loop", "/spec-plan", "/spec-brainstorm"]);
    for row in rows.iter().chain(&rows[..1]) {
        assert_eq!(tab(&mut fixture), preview(row));
    }
    assert!(fixture.is_open());
    assert!(fixture.sent.try_recv().is_err(), "nothing is sent");
}

#[test]
fn shift_tab_goes_back() {
    let mut fixture = browsing("sp");
    tab(&mut fixture);
    let rows = offered(&mut fixture);
    tab(&mut fixture);
    tab(&mut fixture);

    fixture.forwards(PickerKey::Previous);

    assert_eq!(fixture.draft(), preview(&rows[0]));
}

#[test]
fn extending_keeps_the_draft_that_followed_the_command() {
    let mut fixture = fixture();
    with_skills(&mut fixture, SPEC);
    fixture.opens_after("/foo");
    types(&mut fixture, "sp");

    assert_eq!(tab(&mut fixture), "/spec- foo");
    assert_eq!(fixture.cursor(), 6);
}

#[test]
fn a_query_typed_over_a_preview_can_be_extended_again() {
    let mut fixture = browsing("sp");
    fixture.forwards(PickerKey::Next);

    let cursor = fixture.cursor();
    let typed = format!("{}e", fixture.draft());
    fixture.edits(&typed, cursor + 2);
    assert_eq!(fixture.draft(), "/spe");

    assert_eq!(tab(&mut fixture), "/spec-");
}

#[test]
fn the_top_row_previewed_again_by_down_and_up_is_not_extended() {
    let mut fixture = browsing("sp");
    let rows = offered(&mut fixture);
    fixture.forwards(PickerKey::Next);
    fixture.forwards(PickerKey::Previous);
    assert_eq!(fixture.draft(), preview(&rows[0]));

    assert_eq!(tab(&mut fixture), preview(&rows[1]));
}

#[test]
fn a_query_extended_to_an_exact_name_previews_next() {
    let mut fixture = fixture();
    fixture.opens_after("/");
    types(&mut fixture, "mod");

    assert_eq!(tab(&mut fixture), "/mode");
    assert_eq!(tab(&mut fixture), "/mode ");
    assert_eq!(tab(&mut fixture), "/model ");
    assert!(fixture.sent.try_recv().is_err());
}

#[test]
fn a_top_row_that_does_not_begin_with_the_query_is_previewed_at_once() {
    let mut fixture = fixture();
    with_skills(
        &mut fixture,
        &[("code-review", "Review it"), ("gfreview", "Read it")],
    );
    fixture.opens_after("/");
    types(&mut fixture, "rev");

    assert_eq!(tab(&mut fixture), "/code-review ");
    assert_eq!(tab(&mut fixture), "/gfreview ");
}

#[test]
fn the_rows_are_previewed_in_the_order_the_picks_give() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = fixture();
    with_skills(&mut fixture, SPEC);
    let picks = PickStores {
        commands: Frecency::at(dir.path().join("command-picks.json")),
        files: Frecency::at(dir.path().join("file-picks.json")),
    };
    picks.commands.record("spec-plan", Utc::now());
    let skills = fixture.picker.skills.clone();
    let startup = StartupSelectionMetadata {
        picks: Some(picks),
        ..StartupSelectionMetadata::default()
    };
    fixture.picker.reload(skills, startup, Arc::default());
    fixture.opens_after("/");
    types(&mut fixture, "spl");

    assert_eq!(tab(&mut fixture), "/spec-plan ");
    assert_eq!(tab(&mut fixture), "/spec-loop ");
}

#[test]
fn the_only_skill_is_accepted_and_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let picks = PickStores {
        commands: Frecency::at(dir.path().join("command-picks.json")),
        files: Frecency::at(dir.path().join("file-picks.json")),
    };
    let mut fixture = fixture();
    let skills = fixture.picker.skills.clone();
    let startup = StartupSelectionMetadata {
        picks: Some(picks.clone()),
        ..StartupSelectionMetadata::default()
    };
    fixture.picker.reload(skills, startup, Arc::default());
    fixture.opens_after("/foo");
    types(&mut fixture, "rev");

    assert_eq!(tab(&mut fixture), "/review foo");

    assert_eq!(fixture.cursor(), 8);
    assert!(!fixture.is_open());
    assert!(fixture.sent.try_recv().is_err(), "nothing is sent");
    assert!(picks.commands.scores(Utc::now()).of("review") > 0.0);
}

#[test]
fn the_only_built_in_is_previewed_and_enter_then_runs_it() {
    let mut fixture = fixture();
    fixture.opens_after("/foo");
    types(&mut fixture, "cle");
    assert_eq!(offered(&mut fixture), ["/clear"]);

    for _ in 0..2 {
        assert_eq!(tab(&mut fixture), "/clear foo");
        assert!(fixture.is_open());
        assert!(fixture.sent.try_recv().is_err(), "Tab sends nothing");
    }

    fixture.forwards(PickerKey::Select);

    assert!(fixture.sent.try_recv().is_ok(), "the built-in is run");
    assert_eq!(fixture.draft(), "foo");
}

#[test]
fn plan_is_previewed_like_any_built_in() {
    let mut fixture = fixture();
    fixture.opens_after("/");
    types(&mut fixture, "plan");
    assert_eq!(offered(&mut fixture), ["/plan"]);

    assert_eq!(tab(&mut fixture), "/plan ");

    assert!(fixture.is_open());
    assert!(fixture.sent.try_recv().is_err());
}

#[test]
fn a_skill_found_by_its_description_alone_is_accepted() {
    let mut fixture = fixture();
    with_skills(&mut fixture, &[("zeta", "Tidy the changelog")]);
    fixture.opens_after("/");
    types(&mut fixture, "changelog");

    assert_eq!(tab(&mut fixture), "/zeta ");
    assert!(!fixture.is_open());
}

#[test]
fn rows_found_by_description_are_previewed_in_turn() {
    let mut fixture = fixture();
    with_skills(
        &mut fixture,
        &[("alpha", "zebra one"), ("beta", "zebra two")],
    );
    fixture.opens_after("/");
    types(&mut fixture, "zebra");

    assert_eq!(tab(&mut fixture), "/alpha ");
    assert_eq!(tab(&mut fixture), "/beta ");
}

#[test]
fn tab_does_nothing_without_a_match() {
    let mut fixture = browsing("zzz");

    assert_eq!(tab(&mut fixture), "/zzz");

    assert!(fixture.is_open());
    assert!(fixture.sent.try_recv().is_err());
}

#[test]
fn tab_does_nothing_in_the_file_reference_picker_or_a_modal() {
    let mut fixture = fixture();
    fixture.opens_files_after("");
    fixture.finds(&["a.rs"]);
    assert_eq!(tab(&mut fixture), "@");
    assert!(fixture.is_open());

    fixture
        .ui
        .borrow_mut()
        .dispatch(UiAction::OpenPicker(PickerRequest::Themes));
    fixture.event();
    assert_eq!(tab(&mut fixture), "@");
    assert!(fixture.is_open());
}
