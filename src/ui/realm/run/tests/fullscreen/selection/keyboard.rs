//! Fullscreen Mode: select mode, from Ctrl+Space to the copy or Esc.

use super::super::mouse::{deliver, wheel_down, wheel_up};
use super::*;
use crate::keymap::Keymap;
use crate::ui::store::screen::PromptKind;
use std::sync::Arc;
use tuirealm::event::{Event, KeyEvent};

const HINT: &str = "arrows move · space marks · enter copies · esc exits";

/// A key as the Application delivers it, then the next frame.
fn pressed(harness: &mut UiHarness, code: Key, modifiers: KeyModifiers) -> String {
    deliver(harness, Event::Keyboard(KeyEvent::new(code, modifiers)));
    harness.frame()
}

fn key(harness: &mut UiHarness, code: Key) -> String {
    pressed(harness, code, KeyModifiers::NONE)
}

fn keys(harness: &mut UiHarness, codes: &[Key]) -> String {
    for code in codes {
        key(harness, *code);
    }
    harness.last_frame()
}

fn start(harness: &mut UiHarness) -> String {
    pressed(harness, Key::Char(' '), KeyModifiers::CONTROL)
}

fn owner(harness: &UiHarness) -> Keys {
    harness.model.screen().keys
}

fn draft(harness: &UiHarness) -> String {
    harness.model.composer_store.borrow().draft().to_string()
}

/// A long root with a clipboard, in select mode.
fn selecting() -> (UiHarness, Fake) {
    let (mut harness, clipboard) = selectable();
    start(&mut harness);
    assert_eq!(owner(&harness), Keys::Transcript);
    (harness, clipboard)
}

/// Marks the last line, `line 40`, from start to end.
fn mark_the_last_line(harness: &mut UiHarness) -> String {
    keys(harness, &[Key::Char(' '), Key::End])
}

#[test]
fn ctrl_space_puts_a_cursor_on_the_last_row_and_takes_the_keys() {
    let (mut harness, _) = selectable();
    let idle = harness.last_frame();

    let frame = start(&mut harness);

    assert_eq!(owner(&harness), Keys::Transcript);
    assert_eq!(highlighted(&harness), "l", "{frame}");
    assert!(frame.contains(HINT), "{frame}");
    assert_eq!(top(&harness), idle.lines().next().unwrap());
    assert_eq!(harness.frame(), frame, "drawing again changes nothing");

    // Nothing typed or pasted reaches the draft.
    keys(&mut harness, &[Key::Char('x'), Key::Char('/'), Key::Tab]);
    harness
        .model
        .app
        .get_component_mut(&Id::Composer)
        .unwrap()
        .on(&Event::Paste("pasted".to_string()));
    assert_eq!(draft(&harness), "");
    assert!(harness.model.ui.borrow().select(picker_open).is_none());
    assert!(harness.commands().is_empty());
    assert_eq!(owner(&harness), Keys::Transcript);
}

#[test]
fn space_marks_and_enter_copies_and_leaves() {
    let (mut harness, clipboard) = selecting();

    let marked = mark_the_last_line(&mut harness);
    assert_eq!(highlighted(&harness), "line 40", "{marked}");
    assert!(clipboard.copied().is_empty());

    key(&mut harness, Key::Enter);
    assert_eq!(clipboard.copied(), ["line 40"]);
    assert_eq!(owner(&harness), Keys::Composer);

    let done = settle(&mut harness);
    assert_eq!(highlighted(&harness), "", "{done}");
    assert!(done.contains(COPIED), "{done}");
    settle(&mut harness);
    assert_eq!(position(&harness), Position::Latest, "nothing arrived");
    assert!(harness.commands().is_empty());
}

#[test]
fn enter_without_a_mark_leaves_and_copies_nothing() {
    let (mut harness, clipboard) = selecting();

    key(&mut harness, Key::Enter);

    assert!(clipboard.copied().is_empty());
    assert_eq!(owner(&harness), Keys::Composer);
    assert_eq!(highlighted(&harness), "");
}

#[test]
fn a_failed_copy_says_why_and_keeps_the_highlight_until_the_next_key() {
    let (mut harness, clipboard) = selecting();
    clipboard.0.borrow_mut().fails = true;
    mark_the_last_line(&mut harness);

    key(&mut harness, Key::Enter);
    let failed = settle(&mut harness);

    assert!(failed.contains("Copy failed: boom"), "{failed}");
    assert_eq!(highlighted(&harness), "line 40", "{failed}");
    assert_eq!(owner(&harness), Keys::Composer);

    harness.key(Key::Char('x'));
    harness.frame();
    assert_eq!(highlighted(&harness), "");
    assert_eq!(draft(&harness), "x");
}

#[test]
fn esc_leaves_and_does_nothing_else() {
    let (mut harness, clipboard) = working();
    start(&mut harness);
    keys(
        &mut harness,
        &[Key::Char(' '), Key::Up, Key::PageUp, Key::PageUp],
    );
    let selecting_top = top(&harness);

    let left = key(&mut harness, Key::Esc);

    assert_eq!(owner(&harness), Keys::Composer);
    assert_eq!(highlighted(&harness), "", "{left}");
    assert_eq!(top(&harness), selecting_top, "the same text stays");
    assert_ne!(position(&harness), Position::Latest);
    assert!(harness.commands().is_empty());
    assert!(clipboard.copied().is_empty());
}

#[test]
fn leaving_at_the_end_with_nothing_new_follows_again() {
    let (mut harness, _) = selecting();

    key(&mut harness, Key::Esc);
    settle(&mut harness);

    assert_eq!(position(&harness), Position::Latest);
}

#[test]
fn output_streaming_underneath_moves_nothing_and_is_new_activity() {
    let (mut harness, clipboard) = selecting();
    mark_the_last_line(&mut harness);
    let before = harness.last_frame();

    rewrite_the_answer(&mut harness);
    says(&mut harness, "arrived meanwhile");
    let after = harness.frame();

    assert!(after.contains(NEW), "{after}");
    assert!(!after.contains("changed"), "{after}");
    assert!(!after.contains("arrived meanwhile"), "{after}");
    assert_eq!(top(&harness), before.lines().next().unwrap());
    assert_eq!(highlighted(&harness), "line 40");
    key(&mut harness, Key::Enter);
    assert_eq!(clipboard.copied(), ["line 40"]);
    settle(&mut harness);
    assert_ne!(position(&harness), Position::Latest);
}

#[test]
fn a_wheel_turn_before_the_next_draw_leaves_select_mode_held() {
    let (mut harness, _) = selectable();

    let ctrl_space = KeyEvent::new(Key::Char(' '), KeyModifiers::CONTROL);
    deliver(&mut harness, Event::Keyboard(ctrl_space));
    // No frame in between.
    wheel_down(&mut harness, 0);

    assert_ne!(position(&harness), Position::Latest);
    says(&mut harness, "arrived meanwhile");
    let frame = harness.frame();
    assert!(frame.contains(NEW), "{frame}");
}

#[test]
fn ctrl_c_interrupts_as_always() {
    let (mut harness, _) = working();
    start(&mut harness);

    pressed(&mut harness, Key::Char('c'), KeyModifiers::CONTROL);

    assert!(cancels(&harness.commands()));
    assert_eq!(owner(&harness), Keys::Transcript);
}

#[test]
fn a_cancel_key_that_select_mode_uses_only_does_select_modes_part() {
    let (mut harness, _) = working();
    bind(&mut harness, "composer.cancel", "esc");
    start(&mut harness);

    key(&mut harness, Key::Esc);

    assert!(harness.commands().is_empty());
    assert_eq!(owner(&harness), Keys::Composer);
    settle(&mut harness);
    key(&mut harness, Key::Esc);
    assert!(cancels(&harness.commands()));
}

#[test]
fn a_cancel_key_that_select_mode_does_not_use_still_cancels_in_it() {
    let (mut harness, _) = working();
    bind(&mut harness, "composer.cancel", "f10");
    start(&mut harness);

    key(&mut harness, Key::Function(10));

    assert!(cancels(&harness.commands()));
    assert_eq!(owner(&harness), Keys::Transcript);
}

#[test]
fn ctrl_c_arms_the_exit_over_the_select_hint_and_a_second_one_quits() {
    let (mut harness, _) = selecting();

    let armed = pressed(&mut harness, Key::Char('c'), KeyModifiers::CONTROL);
    assert!(armed.contains("Press ctrl+c again to exit"), "{armed}");
    assert!(!harness.model.quit());

    pressed(&mut harness, Key::Char('c'), KeyModifiers::CONTROL);
    assert!(harness.model.quit());
}

#[test]
fn a_prompt_takes_the_keys_and_select_mode_returns_after_it() {
    for height in [20, 8] {
        let (mut harness, _) = with_clipboard(long_root(height));
        start(&mut harness);
        key(&mut harness, Key::Char(' '));
        key(&mut harness, Key::Right);
        assert_eq!(highlighted(&harness), "li");
        let root = harness.root.unwrap();

        harness.waiting(
            root,
            vec![simple_call(uuid::Uuid::new_v4(), "Approval test")],
        );
        harness.frame();
        assert_eq!(owner(&harness), Keys::Prompt(PromptKind::Approval));
        // The prompt's keys are not the cursor's.
        keys(&mut harness, &[Key::Right, Key::Down]);

        harness.clear_waiting(root);
        let back = harness.frame();
        assert_eq!(owner(&harness), Keys::Transcript, "{back}");
        assert_eq!(highlighted(&harness), "li", "{height}: {back}");
    }
}

#[test]
fn a_modal_takes_the_keys_and_select_mode_returns_after_it() {
    let (mut harness, _) = selecting();

    harness.open_picker(PickerKind::Help);
    harness.frame();
    assert_eq!(owner(&harness), Keys::Picker);

    key(&mut harness, Key::Esc);
    assert_eq!(owner(&harness), Keys::Transcript);
    assert_eq!(highlighted(&harness), "l");
}

#[test]
fn a_mouse_press_in_select_mode_ends_it_and_selects_with_the_mouse() {
    let (mut harness, clipboard) = selecting();
    mark_the_last_line(&mut harness);

    let dragging = select(&mut harness, "line 37", "line 37");

    assert_eq!(owner(&harness), Keys::Composer);
    assert_eq!(highlighted(&harness), "line 37", "{dragging}");
    let end = after(&harness, "line 37");
    release(&mut harness, end);
    assert_eq!(clipboard.copied(), ["line 37"]);
}

#[test]
fn select_mode_replaces_a_mouse_selection() {
    let (mut harness, clipboard) = selectable();
    select(&mut harness, "line 37", "line 38");

    start(&mut harness);

    assert_eq!(owner(&harness), Keys::Transcript);
    assert_eq!(highlighted(&harness), "l", "the cursor alone");
    // The button that was held selects nothing more.
    let end = after(&harness, "line 35");
    drag(&mut harness, end);
    release(&mut harness, end);
    assert!(clipboard.copied().is_empty());
    assert_eq!(owner(&harness), Keys::Transcript);
}

#[test]
fn the_wheel_scrolls_without_leaving_and_the_next_motion_returns_to_the_cursor() {
    let (mut harness, _) = selecting();

    for _ in 0..4 {
        wheel_up(&mut harness, 2);
    }
    let away = harness.frame();
    assert_eq!(owner(&harness), Keys::Transcript);
    assert!(!away.contains("line 40"), "{away}");
    assert_eq!(highlighted(&harness), "");

    key(&mut harness, Key::End);
    assert_eq!(highlighted(&harness), "0", "{}", harness.last_frame());
}

#[test]
fn the_follow_control_ends_select_mode_and_follows() {
    let (mut harness, _) = selecting();
    says(&mut harness, "arrived meanwhile");
    harness.frame();

    let control = at(&harness, NEW);
    click(&mut harness, control);
    harness.frame();

    assert_eq!(owner(&harness), Keys::Composer);
    assert_eq!(position(&harness), Position::Latest);
    assert!(harness.last_frame().contains("arrived meanwhile"));
}

#[test]
fn a_resize_and_a_very_short_terminal_keep_the_cursor_reachable() {
    let (mut harness, _) = selecting();
    keys(&mut harness, &[Key::PageUp, Key::Home]);
    assert_eq!(highlighted(&harness), "l");

    harness.model.terminal.as_mut().unwrap().width = 40;
    harness.model.terminal.as_mut().unwrap().screen_height = Some(9);
    harness.frame();
    let frame = key(&mut harness, Key::Right);

    assert_eq!(highlighted(&harness), "i", "{frame}");
}

#[test]
fn a_terminal_with_no_row_for_the_transcript_starts_nothing() {
    let (mut harness, _) = with_clipboard(long_root(3));

    let frame = start(&mut harness);

    assert_eq!(owner(&harness), Keys::Composer, "{frame}");
}

#[test]
fn a_viewed_child_selects_too_and_leaving_its_view_ends_it() {
    let (mut harness, clipboard) = with_clipboard(viewing_a_child(DisplayMode::Fullscreen));
    start(&mut harness);
    keys(&mut harness, &[Key::Char(' '), Key::End, Key::Enter]);
    assert_eq!(clipboard.copied(), ["child line 40"]);

    settle(&mut harness);
    start(&mut harness);
    lose_the_child(&mut harness);
    harness.frame();

    assert!(harness.model.screen().viewed().is_none());
    assert_eq!(owner(&harness), Keys::Composer);
}

/// Binds `id` to `keys`.
fn bind(harness: &mut UiHarness, id: &str, keys: &str) {
    let table: toml::Table = [(id.to_string(), toml::Value::String(keys.to_string()))]
        .into_iter()
        .collect();
    let keymap = Arc::new(Keymap::parse(Some(&table)).unwrap());
    harness
        .model
        .ui
        .borrow_mut()
        .dispatch(crate::ui::store::ui::UiAction::Keymap(keymap));
}

/// A fullscreen harness with `id` bound to `keys`.
fn rebound(mode: DisplayMode, id: &str, keys: &str) -> UiHarness {
    let mut harness = harness(mode, 20);
    bind(&mut harness, id, keys);
    let mut root = Session::new();
    root.turns_mut_for_test()
        .push(assistant_turn(&numbered("line", 40), TurnStatus::Finalized));
    harness.root(root);
    harness.frame();
    harness
}

#[test]
fn the_select_key_works_while_the_composer_is_locked() {
    let (mut harness, _) = selectable();
    for ch in "hello".chars() {
        harness.key(Key::Char(ch));
    }
    harness.key(Key::Enter);
    harness.frame();
    assert_eq!(draft(&harness), "hello", "locked until the Agent answers");

    start(&mut harness);

    assert_eq!(owner(&harness), Keys::Transcript);
}

#[test]
fn a_rebound_select_key_starts_it_and_the_default_no_longer_does() {
    let mut harness = rebound(DisplayMode::Fullscreen, "transcript.select", "<leader>v");

    start(&mut harness);
    assert_eq!(owner(&harness), Keys::Composer);

    pressed(&mut harness, Key::Char('x'), KeyModifiers::CONTROL);
    key(&mut harness, Key::Char('v'));
    assert_eq!(owner(&harness), Keys::Transcript);
}

#[test]
fn in_scrollback_mode_the_action_does_nothing_and_its_key_is_not_swallowed() {
    let mut harness = rebound(DisplayMode::Scrollback, "transcript.select", "s");

    key(&mut harness, Key::Char('s'));

    assert_eq!(owner(&harness), Keys::Composer);
    assert_eq!(draft(&harness), "s");
}
