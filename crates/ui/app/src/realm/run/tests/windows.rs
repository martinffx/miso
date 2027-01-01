//! The UI over a long Session, of which it holds the end.

use super::child_inspector::key_in_view;
use super::harness::UiHarness;
use super::*;
use miso_core::types::{UserTurn, UserTurnStatus};
use tuirealm::event::Key;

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

    assert_eq!(rows(&harness.frame()), before);
    let held = harness.model.agent.borrow().root().unwrap().clone();
    assert!(
        held.turns().len() > 50,
        "the turns around the view and the end"
    );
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
