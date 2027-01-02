//! Copying, jumping and printing across turns that are not loaded.

use super::mouse::deliver;
use super::selection::{Fake, with_clipboard};
use super::*;
use miso_client::{ClientCall, ServerResult};
use miso_core::config::{ConfigState, SavedDefaults};
use miso_core::find::{Found, Pattern, Query, TurnMatches};
use miso_core::types::Session;
use miso_ui_store::agent::remote::fake::FakeConnection;
use miso_ui_store::test_support::answered;
use miso_ui_store::ui::{TranscriptMode, UiAction};
use std::sync::Arc;
use std::time::Duration;
use tuirealm::event::{Event, KeyEvent};

/// A root with answers `0..100`, of which the UI holds the end. Answer 005 has a needle.
fn long_history() -> UiHarness {
    let mut harness = UiHarness::new();
    let mut root = Session::new();
    for n in 0..100 {
        let needle = if n == 5 { " needle" } else { "" };
        root.turns_mut_for_test().push(assistant_turn(
            &format!("answer {n:03}{needle}"),
            TurnStatus::Finalized,
        ));
    }
    harness.root(root);
    harness.frame();
    harness
}

fn wire(harness: &UiHarness) -> FakeConnection {
    harness.model.publisher.as_ref().unwrap().wire.clone()
}

fn settle(harness: &mut UiHarness) -> String {
    for _ in 0..80 {
        harness.tick();
        harness.frame();
    }
    harness.frame()
}

fn held(harness: &UiHarness) -> usize {
    harness.model.agent.borrow().root().unwrap().turns().len()
}

fn press_key(harness: &mut UiHarness, code: Key) -> String {
    deliver(harness, Event::Keyboard(KeyEvent::from(code)));
    harness.tick();
    harness.frame()
}

fn select_mode(harness: &mut UiHarness) {
    harness
        .model
        .ui
        .borrow_mut()
        .dispatch(UiAction::TranscriptMode(Some(TranscriptMode::Select)));
    harness.frame();
}

/// Marks the end of the last answer and moves up far enough that turns between are dropped.
fn select_far_back(harness: &mut UiHarness) {
    select_mode(harness);
    press_key(harness, Key::End);
    press_key(harness, Key::Char(' '));
    for _ in 0..12 {
        press_key(harness, Key::PageUp);
        harness.advance(Duration::from_secs(10));
        settle(harness);
    }
    press_key(harness, Key::Home);
    harness.advance(Duration::from_secs(61));
    settle(harness);
}

#[test]
fn a_selection_over_dropped_turns_copies_the_same_text_as_when_all_were_loaded() {
    let (mut harness, clipboard): (UiHarness, Fake) = with_clipboard(long_history());
    select_far_back(&mut harness);
    let held_before = held(&harness);

    press_key(&mut harness, Key::Enter);
    settle(&mut harness);

    let copied = clipboard.copied();
    assert_eq!(copied.len(), 1, "{copied:?}");
    let first: usize = copied[0]
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|n| n.parse().ok())
        .unwrap();
    let expected: Vec<String> = (first..100)
        .map(|n| {
            let needle = if n == 5 { " needle" } else { "" };
            format!("answer {n:03}{needle}")
        })
        .collect();
    assert_eq!(copied[0], expected.join("\n\n"));
    assert!(
        held_before < 100 - first,
        "the selection held {held_before} of {} turns",
        100 - first
    );
}

#[test]
fn a_copy_whose_turns_cannot_be_loaded_says_so_and_copies_nothing() {
    let (mut harness, clipboard): (UiHarness, Fake) = with_clipboard(long_history());
    select_far_back(&mut harness);
    wire(&harness).refuses_turns(true);

    press_key(&mut harness, Key::Enter);
    let failed = settle(&mut harness);

    assert!(failed.contains("Copy failed"), "{failed}");
    assert_eq!(clipboard.copied(), Vec::<String>::new());
}

fn open_find(harness: &mut UiHarness, query: &str) {
    press_key(harness, Key::Function(3));
    for ch in query.chars() {
        press_key(harness, Key::Char(ch));
    }
}

/// Answers the `find` sent with what the Daemon holds.
fn answer_find(harness: &mut UiHarness, query: &str) {
    harness.advance(Duration::from_millis(150));
    harness.tick();
    harness.frame();
    let id = wire(harness)
        .sent()
        .into_iter()
        .rev()
        .find(|message| matches!(message.call, ClientCall::Find(_)))
        .expect("a find was sent")
        .id;
    let session = harness.model.publisher.as_ref().unwrap().live.session();
    let pattern = Pattern::new(&Query::try_from(query.to_string()).unwrap());
    let turns: Vec<_> = session
        .turns()
        .iter()
        .map(|turn| TurnMatches::of(turn, &pattern))
        .collect();
    let found = Found::of(turns.iter().map(|turn| (turn.id(), turn)));
    wire(harness).arrive(answered(id, ServerResult::Found(found)));
}

#[test]
fn a_find_match_in_an_unloaded_turn_loads_and_shows_and_esc_returns() {
    let mut harness = long_history();
    for _ in 0..8 {
        press_key(&mut harness, Key::PageUp);
    }
    settle(&mut harness);
    harness.advance(Duration::from_secs(61));
    let before = settle(&mut harness);

    open_find(&mut harness, "needle");
    answer_find(&mut harness, "needle");
    let shown = settle(&mut harness);
    assert!(shown.contains("answer 005 needle"), "{shown}");

    // The starting place has been dropped by now.
    harness.advance(Duration::from_secs(61));
    settle(&mut harness);
    press_key(&mut harness, Key::Esc);
    let after = settle(&mut harness);
    let rows = |frame: &str| {
        frame
            .lines()
            .filter(|line| line.contains("answer "))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    assert_eq!(rows(&after), rows(&before), "{after}");
}

fn publish_flush(harness: &mut UiHarness) {
    let mut state = ConfigState::for_test(Default::default(), std::path::Path::new("/cfg"));
    state.saved = Arc::new(SavedDefaults {
        flush_on_exit: true,
        ..(*state.saved).clone()
    });
    harness.model.update_published(|session| {
        session.live_mut().set_config(Arc::new(state));
    });
    harness.frame();
}

fn printed(harness: &mut UiHarness) -> String {
    let mut rows = Vec::new();
    harness
        .model
        .exit_transcript(&mut |part| {
            rows.extend(part.iter().map(ToString::to_string));
            Ok(())
        })
        .unwrap();
    rows.join("\n")
}

fn answers(text: &str) -> Vec<usize> {
    text.lines()
        .filter_map(|row| {
            let at = row.find("answer ")?;
            row[at + 7..at + 10].parse().ok()
        })
        .collect()
}

#[test]
fn flush_on_exit_prints_a_long_session_in_full_and_in_order_without_holding_it() {
    let mut harness = long_history();
    publish_flush(&mut harness);

    let rows = printed(&mut harness);

    assert_eq!(answers(&rows), (0..100).collect::<Vec<_>>(), "{rows}");
    assert!(!rows.contains("Earlier history is missing"), "{rows}");
    assert_eq!(held(&harness), 30);
}

#[test]
fn flush_on_exit_without_a_daemon_prints_the_loaded_part_and_says_what_is_missing() {
    let mut harness = long_history();
    publish_flush(&mut harness);
    wire(&harness).stop();

    let rows = printed(&mut harness);

    assert_eq!(answers(&rows), (70..100).collect::<Vec<_>>(), "{rows}");
    assert_eq!(rows.matches("Earlier history is missing").count(), 1);
}
