use super::*;
use crate::realm::frame_clock::FrameBusy;

#[test]
fn the_cursor_cell_alternates_every_500_ms_of_clock_time() {
    let mut harness = UiHarness::new();
    assert!(cursor_shown(&mut harness.model));

    harness.advance(Duration::from_millis(250));
    assert!(cursor_shown(&mut harness.model));

    harness.advance(Duration::from_millis(250));
    assert!(!cursor_shown(&mut harness.model));

    harness.advance(Duration::from_millis(250));
    assert!(!cursor_shown(&mut harness.model));

    harness.advance(Duration::from_millis(250));
    assert!(cursor_shown(&mut harness.model));
}

#[test]
fn an_idle_run_draws_once_per_frame_tick() {
    let mut harness = UiHarness::new();
    harness.model.draw();
    let before = harness.model.terminal.as_ref().unwrap().draws;

    for _ in 0..120 {
        harness.advance(FRAME_INTERVAL);
        harness.model.frame_or_wake(vec![UiMsg::Tick]).unwrap();
    }

    let draws = harness.model.terminal.as_ref().unwrap().draws - before;
    assert_eq!(draws, 120, "one draw per frame Tick, 120 a second");
}

#[test]
fn ticks_queued_during_a_slow_draw_merge_into_it() {
    let mut harness = UiHarness::with_draw_cost(FRAME_INTERVAL * 3);
    harness.advance(FRAME_INTERVAL);
    harness.model.frame_or_wake(vec![UiMsg::Tick]).unwrap();
    let before = draws(&harness);

    // The Ticks sent during the draw are dispatched the moment it ends.
    for _ in 0..3 {
        harness.model.frame_or_wake(vec![UiMsg::Tick]).unwrap();
    }

    assert_eq!(
        draws(&harness) - before,
        0,
        "the frame is timed from its end"
    );
    harness.advance(FRAME_INTERVAL);
    harness.model.frame_or_wake(vec![UiMsg::Tick]).unwrap();
    assert_eq!(draws(&harness) - before, 1, "the next spaced Tick draws");
}

#[test]
fn a_tick_soon_after_a_frame_that_fits_the_interval_still_draws() {
    let cost = Duration::from_millis(7);
    let mut harness = UiHarness::with_draw_cost(cost);
    harness.advance(FRAME_INTERVAL);
    harness.model.frame_or_wake(vec![UiMsg::Tick]).unwrap();
    let before = draws(&harness);

    // Every Tick comes one interval after the last, so 1.3 ms after its 7 ms frame ended.
    for _ in 0..10 {
        harness.advance(FRAME_INTERVAL - cost);
        harness.model.frame_or_wake(vec![UiMsg::Tick]).unwrap();
    }

    assert_eq!(
        draws(&harness) - before,
        10,
        "every Tick draws while frames fit"
    );
}

#[test]
fn ticks_stacked_behind_a_slow_frame_draw_once() {
    let mut harness = UiHarness::new();
    harness.advance(FRAME_INTERVAL);
    harness.model.frame_or_wake(vec![UiMsg::Tick]).unwrap();
    let before = draws(&harness);

    // The listener queued Ticks while that frame ran; they arrive with no time between them.
    for _ in 0..10 {
        harness.model.frame_or_wake(vec![UiMsg::Tick]).unwrap();
    }

    assert_eq!(
        draws(&harness) - before,
        0,
        "the backlog merges into the frame"
    );
    harness.advance(FRAME_INTERVAL);
    harness.model.frame_or_wake(vec![UiMsg::Tick]).unwrap();
    assert_eq!(draws(&harness) - before, 1, "the next spaced Tick draws");
}

#[test]
fn a_key_queued_behind_stacked_ticks_is_handled_and_drawn_by_the_next_frame() {
    let mut harness = UiHarness::new();
    harness.advance(FRAME_INTERVAL);
    harness.model.frame_or_wake(vec![UiMsg::Tick]).unwrap();
    let before = draws(&harness);

    for _ in 0..5 {
        harness.model.frame_or_wake(vec![UiMsg::Tick]).unwrap();
    }
    for ch in "xyzzy".chars() {
        harness.key(tuirealm::event::Key::Char(ch));
    }
    for _ in 0..5 {
        harness.model.frame_or_wake(vec![UiMsg::Tick]).unwrap();
    }

    assert_eq!(
        harness.model.composer_text(),
        "xyzzy",
        "the keys are handled"
    );
    assert_eq!(
        draws(&harness) - before,
        0,
        "without a frame per queued Tick"
    );
    assert!(!harness.last_frame().contains("xyzzy"));
    harness.advance(FRAME_INTERVAL);
    harness.model.frame_or_wake(vec![UiMsg::Tick]).unwrap();
    assert_eq!(draws(&harness) - before, 1);
    assert!(
        harness.last_frame().contains("xyzzy"),
        "the next frame shows them"
    );
}

#[test]
fn a_streaming_run_draws_at_most_once_per_frame() {
    let mut harness = UiHarness::new();
    harness.model.draw();
    let before = harness.model.terminal.as_ref().unwrap().draws;

    for frame in 0..20_usize {
        // Events queued before the frame Tick are handled without drawing.
        for _ in 0..5 {
            // No messages: an event that produced none, such as a key.
            harness.model.frame_or_wake(Vec::new()).unwrap();
            // The one streaming turn grows.
            let text = format!("more {frame}");
            harness.model.update_published_unsynced(|session| {
                let mut turns = session.turns_mut_for_test();
                turns.clear();
                turns.push(assistant_turn(&text, TurnStatus::Streaming));
            });
        }
        assert_eq!(
            harness.model.terminal.as_ref().unwrap().draws - before,
            frame,
            "no draw before the frame Tick"
        );
        harness.advance(FRAME_INTERVAL);
        harness.model.frame_or_wake(vec![UiMsg::Tick]).unwrap();
    }

    assert_eq!(harness.model.terminal.as_ref().unwrap().draws - before, 20);
}

#[test]
fn the_cursor_does_not_flicker_when_frames_come_faster_than_the_blink() {
    let mut harness = UiHarness::new();
    for _ in 0..59 {
        harness.advance(FRAME_INTERVAL);
        assert!(cursor_shown(&mut harness.model), "inside the first period");
    }
    // 59 frames is just under 492 ms; the cursor hides only once 500 ms have passed.
    harness.advance(FRAME_INTERVAL * 2);
    assert!(!cursor_shown(&mut harness.model));
}

#[test]
fn a_cleared_composer_keeps_a_hidden_cursor_hidden() {
    let mut harness = UiHarness::new();
    harness.key(tuirealm::event::Key::Char('x'));
    harness.advance(Duration::from_millis(500));
    assert!(!cursor_shown(&mut harness.model));

    harness.model.composer_store.borrow_mut().clear();

    assert!(!cursor_shown(&mut harness.model));
}

#[test]
fn a_polled_event_without_a_message_still_moves_focus_to_the_derived_screen() {
    let mut harness = UiHarness::new();
    harness.open_permissions();
    // A decision the stores hold but that no message announced: the keys moved off the panel.
    harness.model.app.active(&Id::Composer).unwrap();
    assert_eq!(harness.focus(), Some(Id::Composer));

    harness.model.frame_or_wake(vec![]).unwrap();

    assert_eq!(harness.focus(), Some(Id::Permissions));
}

#[test]
fn only_a_frame_that_changed_the_screen_is_busy() {
    let busy = FrameBusy::default();
    let clock = FakeClock::new();
    let terminal = FakeTerminal {
        screen_height: Some(24),
        ..Default::default()
    };
    let mut harness = UiHarness::build_with(terminal, clock.clock(), |mut opts| {
        opts.frame_busy = busy.clone();
        opts
    });
    let frame = |harness: &mut UiHarness| {
        clock.advance(FRAME_INTERVAL);
        harness.model.frame_or_wake(vec![UiMsg::Tick]).unwrap();
        busy.take()
    };
    assert!(frame(&mut harness), "the first frame");
    assert!(!frame(&mut harness), "an unchanged frame");

    harness.key(tuirealm::event::Key::Char('x'));

    assert!(frame(&mut harness), "the typed key is drawn");
}
