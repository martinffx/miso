//! Fullscreen Mode: the view Enter in find leaves, and what ends the hold.

use super::*;
use tuirealm::event::{MouseButton, MouseEventKind};

/// A Session still working, with the newest match in view at the end, and Enter pressed on it.
fn entered() -> (UiHarness, String) {
    let mut harness = searchable();
    harness.model.update_published(|session| {
        session
            .turns_mut_for_test()
            .push(assistant_turn("working", TurnStatus::Streaming));
    });
    harness.frame();
    open(&mut harness);
    typed(&mut harness, "needle");
    let frame = key(&mut harness, Key::Enter);
    assert_ne!(position(&harness), Position::Latest);
    (harness, frame)
}

#[track_caller]
fn follows(harness: &mut UiHarness) {
    let frame = settle(harness);
    assert_eq!(position(harness), Position::Latest, "{frame}");
    assert!(!frame.contains(BACK) && !frame.contains(NEW), "{frame}");
}

#[track_caller]
fn stays(harness: &mut UiHarness) {
    let frame = settle(harness);
    assert_ne!(position(harness), Position::Latest, "{frame}");
    assert!(frame.contains(BACK) || frame.contains(NEW), "{frame}");
}

#[test]
fn entering_at_the_end_stays_with_the_control_through_new_output() {
    let mut harness = searchable();
    open(&mut harness);
    typed(&mut harness, "needle");
    let query = row_of(&harness.last_frame(), "Find: ");

    let frame = key(&mut harness, Key::Enter);

    assert_eq!(row_of(&frame, BACK), query, "{frame}");
    stays(&mut harness);

    says(&mut harness, "arrived meanwhile");
    let frame = settle(&mut harness);
    assert_eq!(row_of(&frame, NEW), query, "{frame}");
    assert!(!frame.contains("arrived meanwhile"), "{frame}");
}

#[test]
fn a_larger_window_less_detail_and_ticks_keep_the_stay() {
    let (mut harness, _) = entered();
    harness.model.terminal.as_mut().unwrap().screen_height = Some(80);
    stays(&mut harness);

    ctrl(&mut harness, 'o');
    stays(&mut harness);
    ctrl(&mut harness, 'o');
    stays(&mut harness);
}

/// The window has grown, so the view's top row is no longer where the stay was.
fn entered_then_grown() -> UiHarness {
    let (mut harness, _) = entered();
    harness.model.terminal.as_mut().unwrap().screen_height = Some(80);
    stays(&mut harness);
    harness
}

#[test]
fn a_drag_in_a_grown_window_keeps_the_stay() {
    let mut harness = entered_then_grown();
    let row = row_of(&harness.last_frame(), "line 38");

    mouse(&mut harness, LEFT, 2, row);
    mouse(
        &mut harness,
        MouseEventKind::Drag(MouseButton::Left),
        8,
        row,
    );
    harness.frame();
    // Clears the selection, and nothing else.
    key(&mut harness, Key::Esc);

    stays(&mut harness);
}

#[test]
fn an_edge_drag_in_a_grown_window_keeps_the_stay() {
    let mut harness = entered_then_grown();
    let frame = harness.last_frame();
    let last = row_of(&frame, BACK) - 1;

    mouse(&mut harness, LEFT, 2, row_of(&frame, "line 38"));
    mouse(
        &mut harness,
        MouseEventKind::Drag(MouseButton::Left),
        8,
        last,
    );
    // A pointer resting on the last row scrolls on each Tick.
    settle(&mut harness);
    key(&mut harness, Key::Esc);

    stays(&mut harness);
}

#[test]
fn select_mode_in_a_grown_window_keeps_the_stay() {
    let mut harness = entered_then_grown();

    pressed(&mut harness, Key::Char(' '), KeyModifiers::CONTROL);
    assert_eq!(owner(&harness), Keys::Transcript);
    key(&mut harness, Key::Esc);

    stays(&mut harness);
}

#[test]
fn esc_follows_and_only_the_next_one_interrupts() {
    let (mut harness, _) = entered();
    stays(&mut harness);
    harness.commands();

    key(&mut harness, Key::Esc);

    assert!(!cancels(&harness.commands()));
    follows(&mut harness);
    key(&mut harness, Key::Esc);
    assert!(cancels(&harness.commands()));
}

#[test]
fn a_click_on_the_control_ends_the_stay() {
    let (mut harness, frame) = entered();

    mouse(&mut harness, LEFT, 0, row_of(&frame, BACK));

    follows(&mut harness);
}

#[test]
fn scrolling_down_at_the_end_ends_the_stay() {
    let (mut harness, _) = entered();
    wheel_down(&mut harness, 0);
    follows(&mut harness);

    let (mut harness, _) = entered();
    key(&mut harness, Key::PageDown);
    follows(&mut harness);
}

#[test]
fn a_stay_that_was_left_is_forgotten() {
    let (mut harness, _) = entered();
    key(&mut harness, Key::Esc);
    follows(&mut harness);

    // Select mode holds the view at the very place Enter had left it.
    pressed(&mut harness, Key::Char(' '), KeyModifiers::CONTROL);
    key(&mut harness, Key::Esc);

    follows(&mut harness);
}

#[test]
fn sending_a_message_ends_the_stay() {
    let (mut harness, _) = entered();
    for ch in "hello".chars() {
        harness.key(Key::Char(ch));
    }

    harness.key(Key::Enter);

    follows(&mut harness);
}

#[test]
fn a_find_cancelled_from_the_stayed_view_leaves_it_stayed() {
    let (mut harness, _) = entered();
    let place = position(&harness);
    open(&mut harness);
    typed(&mut harness, "needle");
    ctrl(&mut harness, 'p');
    harness.frame();

    key(&mut harness, Key::Esc);

    stays(&mut harness);
    assert_eq!(position(&harness), place);
}

#[test]
fn a_following_view_that_enter_never_moved_keeps_following() {
    let mut harness = searchable();
    open(&mut harness);
    typed(&mut harness, "qqq");

    key(&mut harness, Key::Enter);

    follows(&mut harness);
    says(&mut harness, "arrived meanwhile");
    assert!(harness.frame().contains("arrived meanwhile"));
}

#[test]
fn a_visit_to_a_child_keeps_the_roots_stay() {
    let (mut harness, _) = entered();
    let place = position(&harness);
    let root_id = harness.root.unwrap();
    let child = viewport_child(&harness.sessions[&root_id], "Reviewer");
    harness.child(root_id, child);
    harness.inspect_first_agent();
    settle(&mut harness);
    assert_eq!(position(&harness), Position::Latest);

    harness.key(Key::Down);
    harness.key(Key::Up);
    harness.key(Key::Enter);

    assert!(harness.model.screen().viewed().is_none());
    // The Agent Rows shortened main's view: only the stay holds it once the end shows.
    harness.model.terminal.as_mut().unwrap().screen_height = Some(80);
    stays(&mut harness);
    assert_eq!(position(&harness), place);
}

#[test]
fn a_new_session_is_not_left_stayed() {
    let (mut harness, _) = entered();
    let mut next = Session::new();
    next.turns_mut_for_test()
        .push(assistant_turn("anew", TurnStatus::Finalized));

    harness.root(next);

    follows(&mut harness);
}

#[test]
fn a_stay_whose_session_shrank_still_leaves_by_the_wheel() {
    let (mut harness, _) = entered();
    harness.model.update_published(|session| {
        session.turns_mut_for_test().clear();
    });
    harness.frame();

    wheel_down(&mut harness, 0);

    follows(&mut harness);
}
