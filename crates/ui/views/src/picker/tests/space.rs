//! A space in the Command Picker: after a name it leaves room for the arguments, over a previewed
//! row it accepts it.

use super::commands::types;
use super::ranking::{offered, with_skills};
use super::*;
use crate::PickStores;
use chrono::DateTime;
use miso_core::frecency::Frecency;
use std::path::Path;

fn command_picks(dir: &Path) -> Frecency {
    Frecency::at(dir.join("command-picks.json"))
}

fn score(dir: &Path, name: &str) -> f64 {
    command_picks(dir).scores(DateTime::UNIX_EPOCH).of(name)
}

/// The fixture's Picker, remembering its Picks in `dir`.
fn remembering(dir: &Path) -> Fixture {
    let mut fixture = fixture();
    let skills = fixture.picker.skills.clone();
    let startup = StartupSelectionMetadata {
        picks: Some(PickStores {
            commands: command_picks(dir),
            files: Frecency::at(dir.join("file-picks.json")),
        }),
        ..StartupSelectionMetadata::default()
    };
    fixture.picker.reload(skills, startup, Arc::default());
    fixture
}

/// Moves the highlight down until the draft shows `/name`.
fn previews(fixture: &mut Fixture, name: &str) {
    let row = format!("/{name} ");
    for _ in 0..40 {
        fixture.forwards(PickerKey::Next);
        if fixture.draft().starts_with(&row) {
            return;
        }
    }
    panic!("no row {row:?}: {}", fixture.draft());
}

#[test]
fn a_space_over_a_previewed_skill_or_plan_accepts_it_and_records_a_pick() {
    for (name, hint) in [("review", "<path>"), ("skill:help", ""), ("plan", "")] {
        let dir = tempfile::tempdir().unwrap();
        let mut fixture = remembering(dir.path());
        fixture.opens_after("/");
        previews(&mut fixture, name);

        types(&mut fixture, " ");

        assert!(!fixture.is_open(), "{name}");
        assert_eq!(fixture.draft(), format!("/{name} "));
        assert_eq!(fixture.cursor(), fixture.draft().len());
        assert_eq!(fixture.composer.borrow().argument_hint(), hint);
        assert!(fixture.sent.try_recv().is_err(), "nothing is sent");
        assert!(fixture.ui.borrow().select(picker_open).is_none());
        assert!(score(dir.path(), name) > 0.0, "{name}");
    }
}

#[test]
fn a_space_over_a_preview_keeps_the_text_after_the_cursor_behind_one_space() {
    for opened_on in ["/foo", "/ foo"] {
        let mut fixture = fixture();
        fixture.opens_after(opened_on);
        previews(&mut fixture, "review");

        types(&mut fixture, " ");

        assert_eq!(fixture.draft(), "/review foo", "{opened_on}");
        assert_eq!(fixture.cursor(), 8, "{opened_on}");
        assert!(!fixture.is_open());
    }
}

#[test]
fn a_space_after_a_typed_name_leaves_one_space_before_the_draft() {
    for opened_on in ["/foo", "/ foo"] {
        for name in ["plan", "review"] {
            let mut fixture = fixture();
            fixture.opens_after(opened_on);

            types(&mut fixture, &format!("{name} "));

            assert!(!fixture.is_open(), "{opened_on} {name}");
            assert_eq!(fixture.draft(), format!("/{name} foo"), "{opened_on}");
            assert_eq!(fixture.cursor(), name.len() + 2, "{opened_on} {name}");
        }
    }
}

#[test]
fn a_space_over_another_previewed_built_in_edits_the_query() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = remembering(dir.path());
    fixture.opens_after("/");
    types(&mut fixture, "mod");
    previews(&mut fixture, "model");

    types(&mut fixture, " ");

    assert!(fixture.is_open());
    assert_eq!(fixture.draft(), "/mod ");
    assert!(!dir.path().join("command-picks.json").exists());
}

#[test]
fn a_space_typed_after_an_exact_name_records_the_row_of_that_name() {
    for (typed, row) in [
        ("review ", "review"),
        ("skill:review ", "review"),
        ("skill:help ", "skill:help"),
        ("plan ", "plan"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut fixture = remembering(dir.path());
        fixture.opens_after("/");

        types(&mut fixture, typed);

        assert!(!fixture.is_open(), "{typed}");
        assert!(score(dir.path(), row) > 0.0, "{typed}");
    }
}

#[test]
fn a_pasted_name_and_arguments_close_the_picker_without_a_pick() {
    for pasted in ["/review code", "/review ", "/plan add search"] {
        let dir = tempfile::tempdir().unwrap();
        let mut fixture = remembering(dir.path());
        fixture.opens_after("/");

        fixture.edits(pasted, pasted.len());

        assert!(!fixture.is_open(), "{pasted}");
        assert_eq!(fixture.draft(), pasted);
        assert!(!dir.path().join("command-picks.json").exists(), "{pasted}");
    }
}

#[test]
fn a_built_in_that_takes_no_argument_lets_a_space_separate_words() {
    let mut fixture = fixture();
    with_skills(
        &mut fixture,
        &[("mcp-builder", "Build one"), ("spec-loop", "Run it")],
    );
    for (typed, found) in [("mcp builder", "/mcp-builder"), ("loop spec", "/spec-loop")] {
        fixture.opens_after("/");

        types(&mut fixture, typed);

        assert!(fixture.is_open(), "{typed}");
        assert_eq!(offered(&mut fixture), [found], "{typed}");
        fixture.forwards(PickerKey::Close);
        fixture.edits("", 0);
    }
}

#[test]
fn model_and_a_space_ahead_of_a_draft_still_runs_on_enter_and_restores_it() {
    let mut fixture = fixture();
    fixture.opens_after("/foo");
    types(&mut fixture, "model ");
    assert!(fixture.is_open());

    fixture.forwards(PickerKey::Select);

    assert!(matches!(
        fixture.sent.try_recv().unwrap(),
        Action::SubmitComposer { text, .. } if text == "/model"
    ));
    assert_eq!(fixture.draft(), "foo");
}
