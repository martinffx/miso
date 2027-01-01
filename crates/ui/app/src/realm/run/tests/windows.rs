//! The UI over a long Session, of which it holds the end.

use super::child_inspector::key_in_view;
use super::harness::UiHarness;
use super::*;
use miso_core::types::{UserTurn, UserTurnStatus};
use miso_ui_components::transcript::position::Position;
use miso_ui_store::ui::{TranscriptMode, UiAction};
use miso_ui_views::Transcript;
use std::time::Duration;
use tuirealm::component::AppComponent;
use tuirealm::event::{Event, Key, KeyEvent};

fn answer(n: usize) -> Turn {
    assistant_turn(&format!("answer {n:03}"), TurnStatus::Finalized)
}

/// A Session with answers `0..count`.
fn long_session(count: usize) -> Session {
    let mut session = Session::default();
    (0..count).for_each(|n| session.turns_mut_for_test().push(answer(n)));
    session
}

#[test]
fn opening_a_long_session_draws_its_end_and_prints_that_earlier_history_is_missing() {
    let mut harness = UiHarness::new();
    harness.root(long_session(40));

    let frame = harness.frame();

    assert!(frame.contains("answer 039"), "{frame}");
    let held = harness.model.agent.borrow().root().unwrap().clone();
    assert_eq!(held.turns().len(), 30);
    let printed = line_texts(&harness.model.exit_rows());
    assert!(
        printed[0].contains("Earlier history is missing"),
        "{printed:?}"
    );
    let printed = printed.join("\n");
    assert!(!printed.contains("answer 009"), "{printed}");
    assert!(printed.contains("answer 010"), "{printed}");
}

#[test]
fn an_unopened_running_subagent_of_a_long_session_shows_its_row() {
    let mut harness = UiHarness::new();
    let root = Session::default();
    let root_id = harness.root(root.clone());
    let mut child = viewport_child(&root, "Reviewer");
    (0..40).for_each(|n| child.turns_mut_for_test().push(answer(n)));
    // A message starts the Current Run, so the live end is short.
    child
        .turns_mut_for_test()
        .push(Turn::User(UserTurn::for_test(
            uuid::Uuid::new_v4(),
            timestamp(),
            &["carry on"],
            UserTurnStatus::Ready,
        )));
    let turn = assistant_turn("combing", TurnStatus::Streaming);
    let turn_id = turn.id();
    child.turns_mut_for_test().push(turn);
    child.live_mut().start_turn_output(turn_id);
    child.live_mut().record_output(345);

    let id = harness.child(root_id, child);

    let frame = harness.frame();
    let row = frame.lines().find(|row| row.contains("Reviewer")).unwrap();
    assert!(row.contains("combing"), "{row}");
    assert!(
        row.contains("0s ↓ 345"),
        "the elapsed time and tokens: {row}"
    );

    let store = harness.model.agent.borrow();
    let held = store.copies().get(id).expect("its live end is held");
    assert_eq!(held.turns().len(), 30);
}

#[test]
fn a_lag_while_scrolled_back_keeps_the_same_rows_on_screen() {
    let mut harness = UiHarness::new();
    let mut session = long_session(40);
    let root_id = harness.root(session.clone());
    for _ in 0..3 {
        key_in_view(&mut harness, Key::PageUp);
    }
    let rows = |frame: &str| frame.lines().take(8).map(str::to_owned).collect::<Vec<_>>();
    let before = rows(&harness.frame());
    assert!(!before.iter().any(|row| row.contains("answer 039")));
    // The top line stands for the turns before the view, and is the only one that may change.

    // The Client falls behind, and the Session has grown by more than is asked for again.
    harness
        .model
        .publisher
        .as_ref()
        .unwrap()
        .wire
        .arrive(miso_client::Inbound::Message(
            miso_client::ServerMessage::SessionUpdate {
                session_id: root_id,
                update: miso_client::Update::Lagged,
            },
        ));
    (40..90).for_each(|n| session.turns_mut_for_test().push(answer(n)));
    harness.model.publish(session);

    assert_eq!(rows(&harness.frame())[1..], before[1..]);
    let held = harness.model.agent.borrow().root().unwrap().clone();
    let held: String = serde_json::to_string(held.turns()).unwrap();
    assert!(held.contains("answer 010"), "the turns around the view");
    assert!(held.contains("answer 089"), "and the end");
}

#[test]
fn a_turn_too_large_to_be_sent_draws_as_too_large() {
    let mut harness = UiHarness::new();
    harness
        .model
        .publisher
        .as_ref()
        .unwrap()
        .wire
        .replies_within(16 * 1024);
    let mut session = long_session(1);
    session.turns_mut_for_test().push(assistant_turn(
        &"x".repeat(32 * 1024),
        TurnStatus::Finalized,
    ));

    session.turns_mut_for_test().pop();
    harness.root(session.clone());
    session.turns_mut_for_test().push(assistant_turn(
        &"x".repeat(32 * 1024),
        TurnStatus::Finalized,
    ));
    harness.model.publish(session);

    let frame = harness.frame();
    assert!(frame.contains("This turn is too large to show."), "{frame}");
}

/// Two frames as the Runtime makes them, the Transcript seeing each Tick first: what it asks for
/// is answered by the fake Daemon and drawn.
fn settle(harness: &mut UiHarness) -> String {
    let mut frame = String::new();
    for _ in 0..2 {
        harness
            .model
            .component_mut::<Transcript>(Id::Transcript)
            .unwrap()
            .on(&Event::Tick);
        frame = harness.frame();
    }
    frame
}

fn held(harness: &UiHarness) -> Vec<uuid::Uuid> {
    let root = harness.model.agent.borrow().root().unwrap().clone();
    root.turns().iter().map(|turn| turn.id()).collect()
}

/// The numbers of the answers in `frame`.
fn answers(frame: &str) -> Vec<usize> {
    frame
        .lines()
        .filter_map(|row| row.split("answer ").nth(1))
        .filter_map(|rest| rest.get(..3)?.parse().ok())
        .collect()
}

fn page(harness: &mut UiHarness, code: Key) -> String {
    key_in_view(harness, code);
    settle(harness)
}

#[test]
fn pgup_reaches_the_first_turn_of_a_long_session_and_pgdn_returns_to_its_end() {
    let mut harness = UiHarness::new();
    harness.root(long_session(200));
    let mut seen = std::collections::BTreeSet::new();
    seen.extend(answers(&harness.frame()));

    // A key that is held down: no press waits for turns.
    for _ in 0..40 {
        seen.extend(answers(&page(&mut harness, Key::PageUp)));
        harness.advance(Duration::from_secs(10));
        assert!(held(&harness).len() <= 120, "{}", held(&harness).len());
    }
    assert!(settle(&mut harness).contains("answer 000"));
    assert_eq!(seen, (0..200).collect(), "no turn was skipped");

    harness.advance(Duration::from_secs(61));
    settle(&mut harness);
    assert!(held(&harness).len() < 80, "{}", held(&harness).len());

    seen.clear();
    seen.extend(answers(&harness.frame()));
    for _ in 0..40 {
        seen.extend(answers(&page(&mut harness, Key::PageDown)));
        harness.advance(Duration::from_secs(10));
        assert!(held(&harness).len() <= 120, "{}", held(&harness).len());
    }
    assert_eq!(seen, (0..200).collect(), "no turn was skipped");
    assert!(harness.frame().contains("answer 199"));
}

#[test]
fn drawn_rows_do_not_move_when_turns_load_or_drop_on_a_resize_or_a_verbosity_change() {
    let mut harness = UiHarness::new();
    harness.root(long_session(100));
    let text = |frame: &str| {
        frame
            .lines()
            .take(12)
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    for _ in 0..2 {
        page(&mut harness, Key::PageUp);
    }
    // To the oldest turn held, its marker in view.
    key_in_view(&mut harness, Key::PageUp);
    let before = harness.frame();
    let count = held(&harness).len();

    let after = settle(&mut harness);

    assert!(held(&harness).len() > count, "older turns loaded");
    let moved = answers(&before);
    assert!(!moved.is_empty(), "{before}");
    let row = |frame: &str, n: usize| {
        frame
            .lines()
            .position(|row| row.contains(&format!("answer {n:03}")))
    };
    assert_eq!(row(&before, moved[0]), row(&after, moved[0]), "{after}");

    let before = settle(&mut harness);
    let count = held(&harness).len();
    harness.advance(Duration::from_secs(61));
    let after = settle(&mut harness);
    assert!(held(&harness).len() < count, "distant turns dropped");
    assert_eq!(text(&after), text(&before));

    harness
        .model
        .ui
        .borrow_mut()
        .dispatch(UiAction::Verbosity(Verbosity::Verbose));
    assert_eq!(text(&settle(&mut harness)), text(&before));

    harness.model.terminal.as_mut().unwrap().width = 60;
    let resized = settle(&mut harness);
    assert_eq!(answers(&resized)[0], answers(&before)[0], "{resized}");
}

#[test]
fn loading_older_turns_does_not_show_new_activity() {
    let mut harness = UiHarness::new();
    harness.root(long_session(100));
    let wire = harness.model.publisher.as_ref().unwrap().wire.clone();
    wire.refuses_turns(true);
    for _ in 0..4 {
        page(&mut harness, Key::PageUp);
    }
    let failed = settle(&mut harness);
    assert!(failed.contains("could not load turns"), "{failed}");
    let count = held(&harness).len();

    // Asked for again by the next scroll, not by a Tick.
    wire.refuses_turns(false);
    settle(&mut harness);
    assert_eq!(held(&harness).len(), count);
    let loaded = page(&mut harness, Key::PageUp);
    assert!(held(&harness).len() > count, "{loaded}");

    assert!(loaded.contains("Back to bottom"), "{loaded}");
    assert!(!loaded.contains("New activity"), "{loaded}");
    for _ in 0..12 {
        page(&mut harness, Key::PageUp);
    }
    harness.advance(Duration::from_secs(61));
    let dropped = settle(&mut harness);
    assert!(!dropped.contains("New activity"), "{dropped}");

    // Back to bottom crosses the gap the drop left.
    harness
        .model
        .ui
        .borrow_mut()
        .dispatch(UiAction::ReadFrom(Position::Latest));
    let bottom = settle(&mut harness);
    assert!(bottom.contains("answer 099"), "{bottom}");
}

#[test]
fn turns_on_screen_selected_or_in_the_live_end_are_not_dropped() {
    let mut harness = UiHarness::new();
    harness.root(long_session(100));
    for _ in 0..5 {
        page(&mut harness, Key::PageUp);
    }
    let frame = settle(&mut harness);
    let on_screen = answers(&frame);
    let ids = held(&harness);
    let id_of = |harness: &UiHarness, n: usize| {
        let root = harness.model.agent.borrow().root().unwrap().clone();
        root.turns()
            .iter()
            .find(|turn| {
                serde_json::to_string(turn)
                    .unwrap()
                    .contains(&format!("answer {n:03}"))
            })
            .map(|turn| turn.id())
    };
    let shown: Vec<_> = on_screen
        .iter()
        .map(|&n| id_of(&harness, n).unwrap())
        .collect();
    let last = *ids.last().unwrap();

    harness.advance(Duration::from_secs(61));
    settle(&mut harness);
    let left = held(&harness);
    assert!(left.len() < ids.len(), "distant turns dropped");
    assert!(shown.iter().all(|id| left.contains(id)));
    assert!(left.contains(&last));

    // A mark in select mode, and the cursor far from it.
    harness
        .model
        .ui
        .borrow_mut()
        .dispatch(UiAction::TranscriptMode(Some(TranscriptMode::Select)));
    for code in [Key::Char(' ')].into_iter().chain([Key::PageDown; 6]) {
        harness
            .model
            .component_mut::<Transcript>(Id::Transcript)
            .unwrap()
            .on(&Event::Keyboard(KeyEvent::from(code)));
        settle(&mut harness);
    }
    let selected = answers(&harness.frame());
    harness.advance(Duration::from_secs(61));
    settle(&mut harness);
    let first = *on_screen.last().unwrap();
    for n in first..=selected[0] {
        assert!(
            id_of(&harness, n).is_some(),
            "selected answer {n} was dropped"
        );
    }
}
