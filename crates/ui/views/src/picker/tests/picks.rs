//! Picks: what Enter on a row records, and how it orders the next open.

use super::commands::types;
use super::ranking::{offered, with_skills};
use super::*;
use crate::PickStores;
use chrono::{DateTime, TimeDelta};
use miso_core::frecency::Frecency;
use std::path::Path;

fn command_picks(dir: &Path) -> Frecency {
    Frecency::at(dir.join("command-picks.json"))
}

fn file_picks(dir: &Path) -> Frecency {
    Frecency::at(dir.join("file-picks.json"))
}

fn score(picks: &Frecency, name: &str) -> f64 {
    picks.scores(DateTime::UNIX_EPOCH).of(name)
}

fn remembering(dir: &Path) -> StartupSelectionMetadata {
    StartupSelectionMetadata {
        picks: Some(PickStores {
            commands: command_picks(dir),
            files: file_picks(dir),
        }),
        ..StartupSelectionMetadata::default()
    }
}

/// A Picker that remembers its Picks in `dir`, with the `spec-*` Skills and the `general` Agent.
fn picking(dir: &Path) -> Fixture {
    let mut fixture = fixture().with_startup(remembering(dir));
    with_skills(
        &mut fixture,
        &[("spec-loop", "Run a zebra"), ("spec-plan", "Feed a zebra")],
    );
    // `reload` replaces the startup metadata, so hand it over again.
    let skills = fixture.picker.skills.clone();
    fixture
        .picker
        .reload(skills, remembering(dir), Arc::default());
    fixture
}

/// Types `/query`, presses Enter on the top row and empties the draft.
fn picks_command(fixture: &mut Fixture, query: &str) {
    fixture.opens_after("/");
    types(fixture, query);
    fixture.forwards(PickerKey::Select);
    fixture.edits("", 0);
}

/// The file or Agent each drawn row offers, top first.
fn listed(fixture: &mut Fixture) -> Vec<String> {
    fixture
        .drawn()
        .lines()
        .filter_map(|row| {
            row.split_whitespace()
                .find(|word| *word != ">")
                .map(str::to_string)
        })
        .collect()
}

fn opens_files(fixture: &mut Fixture, found: &[&str]) {
    fixture.edits("", 0);
    fixture.opens_files_after("");
    fixture.finds(found);
}

#[test]
fn a_picked_skill_leads_a_bare_slash_and_its_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = picking(dir.path());

    picks_command(&mut fixture, "spec-plan");

    fixture.opens_after("/");
    assert_eq!(
        offered(&mut fixture)[..4],
        ["/spec-plan", "/help", "/clear", "/quit"],
        "the Pick, then catalogue order"
    );
    types(&mut fixture, "sp");
    assert_eq!(offered(&mut fixture)[..2], ["/spec-plan", "/spec-loop"]);
}

#[test]
fn a_picked_built_in_leads_too() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = picking(dir.path());

    picks_command(&mut fixture, "theme");

    assert!(score(&command_picks(dir.path()), "theme") > 0.0);
    fixture.opens_after("/");
    assert_eq!(offered(&mut fixture)[0], "/theme");
}

#[test]
fn rows_found_by_description_are_ordered_by_their_picks() {
    let dir = tempfile::tempdir().unwrap();
    command_picks(dir.path()).record("spec-plan", DateTime::UNIX_EPOCH);
    let mut fixture = picking(dir.path());
    fixture.opens_after("/");

    types(&mut fixture, "zebra");

    assert_eq!(offered(&mut fixture), ["/spec-plan", "/spec-loop"]);
}

#[test]
fn picks_are_scored_and_dated_by_the_frames_time() {
    let dir = tempfile::tempdir().unwrap();
    let now = DateTime::UNIX_EPOCH + TimeDelta::days(30);
    let before = now - TimeDelta::days(2);
    command_picks(dir.path()).record("spec-plan", now);
    file_picks(dir.path()).record("b.rs", now);
    for _ in 0..2 {
        command_picks(dir.path()).record("spec-loop", before);
        file_picks(dir.path()).record("a.rs", before);
    }
    let mut fixture = picking(dir.path());
    fixture
        .ui
        .borrow_mut()
        .dispatch(UiAction::Phase { phase: 0, now });

    fixture.opens_after("/");
    types(&mut fixture, "sp");
    assert_eq!(offered(&mut fixture)[..2], ["/spec-plan", "/spec-loop"]);
    fixture.forwards(PickerKey::Select);
    fixture.edits("", 0);

    opens_files(&mut fixture, &["a.rs", "b.rs"]);
    assert_eq!(listed(&mut fixture), ["general", "b.rs", "a.rs"]);
    fixture.forwards(PickerKey::Next);
    fixture.forwards(PickerKey::Select);

    // Two Picks each, the last one more than a week old.
    let later = now + TimeDelta::days(8);
    assert_eq!(command_picks(dir.path()).scores(later).of("spec-plan"), 0.5);
    assert_eq!(file_picks(dir.path()).scores(later).of("b.rs"), 0.5);
}

#[test]
fn scores_are_read_when_the_picker_opens() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = picking(dir.path());
    fixture.opens_after("/");

    command_picks(dir.path()).record("spec-plan", DateTime::UNIX_EPOCH);
    types(&mut fixture, "sp");

    assert_eq!(offered(&mut fixture)[..2], ["/spec-loop", "/spec-plan"]);
}

#[test]
fn the_disruptive_built_ins_are_never_recorded() {
    for name in ["clear", "quit", "exit", "restart", "yolo"] {
        let dir = tempfile::tempdir().unwrap();
        let mut fixture = picking(dir.path());

        picks_command(&mut fixture, name);

        assert_eq!(score(&command_picks(dir.path()), name), 0.0, "{name}");
    }
}

#[test]
fn a_skill_named_like_a_disruptive_built_in_is_recorded_under_its_row() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = fixture();
    with_skills(&mut fixture, &[("clear", "Tidy up")]);
    let skills = fixture.picker.skills.clone();
    fixture
        .picker
        .reload(skills, remembering(dir.path()), Arc::default());

    picks_command(&mut fixture, "skill:clear");

    assert!(score(&command_picks(dir.path()), "skill:clear") > 0.0);
    fixture.opens_after("/");
    assert_eq!(offered(&mut fixture)[0], "/skill:clear");
}

#[test]
fn an_unmatched_query_is_not_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = picking(dir.path());

    picks_command(&mut fixture, "zzz");

    assert!(!dir.path().join("command-picks.json").exists());
}

#[test]
fn a_picked_file_leads_the_next_open_and_survives_a_reload() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = picking(dir.path());
    opens_files(&mut fixture, &["a.rs", "b.rs"]);
    fixture.forwards(PickerKey::Next);
    fixture.forwards(PickerKey::Next);
    fixture.forwards(PickerKey::Select);
    assert_eq!(fixture.draft(), "@b.rs ");

    let skills = fixture.picker.skills.clone();
    fixture
        .picker
        .reload(skills, remembering(dir.path()), Arc::default());

    opens_files(&mut fixture, &["a.rs", "b.rs"]);
    assert_eq!(listed(&mut fixture), ["general", "b.rs", "a.rs"]);
}

#[test]
fn a_picked_file_the_scan_lacks_is_not_listed() {
    let dir = tempfile::tempdir().unwrap();
    file_picks(dir.path()).record("gone.rs", DateTime::UNIX_EPOCH);
    let mut fixture = picking(dir.path());

    opens_files(&mut fixture, &["a.rs"]);

    assert_eq!(listed(&mut fixture), ["general", "a.rs"]);
}

#[test]
fn file_scores_are_read_at_open_not_when_the_scan_lands() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = picking(dir.path());
    fixture.opens_files_after("");

    file_picks(dir.path()).record("b.rs", DateTime::UNIX_EPOCH);
    fixture.finds(&["a.rs", "b.rs"]);

    assert_eq!(listed(&mut fixture), ["general", "a.rs", "b.rs"]);
}

#[test]
fn a_hidden_picked_file_is_not_held_back() {
    let dir = tempfile::tempdir().unwrap();
    file_picks(dir.path()).record(".env", DateTime::UNIX_EPOCH);
    let mut fixture = picking(dir.path());
    opens_files(&mut fixture, &["src/env.rs", ".env"]);

    fixture.edits("@env", 4);

    assert_eq!(listed(&mut fixture), [".env", "src/env.rs"]);
}

#[test]
fn a_file_named_like_an_agent_is_recorded_by_its_path_and_gains_rank() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = picking(dir.path());
    opens_files(&mut fixture, &["alpha", "general"]);
    fixture.edits("@./general", 10);
    fixture.forwards(PickerKey::Select);
    assert_eq!(fixture.draft(), "@./general ");
    assert!(score(&file_picks(dir.path()), "general") > 0.0);

    opens_files(&mut fixture, &["alpha", "general"]);

    assert_eq!(listed(&mut fixture), ["general", "general", "alpha"]);
    assert!(
        fixture.drawn().lines().next().unwrap().contains("agent"),
        "the Agent stays above the picked file:\n{}",
        fixture.drawn()
    );
}

#[test]
fn an_agent_is_not_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = picking(dir.path());
    opens_files(&mut fixture, &["a.rs"]);

    fixture.forwards(PickerKey::Select);

    assert_eq!(fixture.draft(), "@general ");
    assert!(!dir.path().join("file-picks.json").exists());
}

#[test]
fn the_loading_row_and_no_match_are_not_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = picking(dir.path());
    fixture.opens_files_after("");
    fixture.forwards(PickerKey::Select);

    opens_files(&mut fixture, &["a.rs"]);
    fixture.edits("@zzzz", 5);
    fixture.forwards(PickerKey::Select);

    assert!(!dir.path().join("file-picks.json").exists());
}

#[test]
fn a_reference_refused_by_the_input_limit_is_not_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = picking(dir.path());
    let prefix = format!("{} ", "x".repeat(31_997));
    fixture.opens_files_after(&prefix);
    fixture.edits(&format!("{prefix}@a"), 32_000);
    fixture.finds(&["longer.rs"]);

    fixture.forwards(PickerKey::Select);

    assert_eq!(fixture.draft(), format!("{prefix}@a"));
    assert!(!dir.path().join("file-picks.json").exists());
}
