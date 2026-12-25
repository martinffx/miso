//! Fullscreen Mode: the wheel and the click.

use super::*;
use tuirealm::event::{Event, KeyEvent, MouseButton, MouseEvent, MouseEventKind, NoUserEvent};
use tuirealm::listener::{EventListenerCfg, Poll, PortResult};

/// A terminal's input with one event in it.
struct Input(Option<Event<NoUserEvent>>);

impl Poll<NoUserEvent> for Input {
    fn poll(&mut self) -> PortResult<Option<Event<NoUserEvent>>> {
        Ok(self.0.take())
    }
}

/// An event as the Application delivers it, to the focused component and the subscribed ones.
pub(super) fn deliver(harness: &mut UiHarness, event: Event<NoUserEvent>) {
    let listener = EventListenerCfg::default().add_port(
        Box::new(Input(Some(event))),
        std::time::Duration::from_millis(1),
        1,
    );
    harness.model.app.restart_listener(listener).unwrap();
    let messages = harness
        .model
        .app
        .tick(tuirealm::application::PollStrategy::BlockCollectUpTo(1))
        .unwrap();
    harness.model.handle_event(messages);
}

pub(super) fn mouse(harness: &mut UiHarness, kind: MouseEventKind, column: u16, row: usize) {
    let event = MouseEvent {
        kind,
        modifiers: KeyModifiers::NONE,
        column,
        row: u16::try_from(row).unwrap(),
    };
    deliver(harness, Event::Mouse(event));
}

pub(super) const LEFT: MouseEventKind = MouseEventKind::Down(MouseButton::Left);

pub(super) fn wheel_up(harness: &mut UiHarness, row: usize) {
    mouse(harness, MouseEventKind::ScrollUp, 5, row);
}

pub(super) fn wheel_down(harness: &mut UiHarness, row: usize) {
    mouse(harness, MouseEventKind::ScrollDown, 5, row);
}

/// The number of the answer's line on the frame's first row.
pub(super) fn top_line(frame: &str) -> usize {
    let row = frame.lines().next().unwrap();
    row.split_whitespace()
        .last()
        .and_then(|word| word.parse().ok())
        .unwrap_or_else(|| panic!("no line number on {row:?} of:\n{frame}"))
}

#[test]
fn the_wheel_up_holds_three_rows_and_the_wheel_to_the_end_follows() {
    let mut harness = long_root(20);
    let latest = harness.frame();

    wheel_up(&mut harness, 0);
    let held = harness.frame();
    assert_eq!(top_line(&held), top_line(&latest) - 3, "{latest}\n{held}");
    assert_ne!(position(&harness), Position::Latest);
    assert!(held.contains(BACK), "{held}");

    // Two events before the next draw move six rows.
    wheel_up(&mut harness, 0);
    wheel_up(&mut harness, 0);
    assert_eq!(top_line(&harness.frame()), top_line(&latest) - 9);
    says(&mut harness, "something new");
    assert!(harness.frame().contains(NEW));

    for _ in 0..5 {
        wheel_down(&mut harness, 0);
    }
    let end = settle(&mut harness);
    assert_eq!(position(&harness), Position::Latest);
    assert!(end.contains("something new"), "{end}");
}

#[test]
fn a_click_on_the_follow_control_follows() {
    let mut harness = long_root(20);
    let following = harness.frame();

    wheel_up(&mut harness, 0);
    let held = harness.frame();
    let control = row_of(&held, BACK);
    // The row over the control is the transcript's.
    mouse(&mut harness, LEFT, 40, control - 1);
    mouse(&mut harness, LEFT, 40, control + 1);
    assert_ne!(position(&harness), Position::Latest);

    // The whole width of the row, not only its words.
    mouse(&mut harness, LEFT, 79, control);
    assert_eq!(position(&harness), Position::Latest);
    assert_eq!(harness.frame(), following);

    wheel_up(&mut harness, 0);
    harness.frame();
    says(&mut harness, "something new");
    let control = row_of(&harness.frame(), NEW);
    mouse(&mut harness, LEFT, 0, control);
    assert_eq!(position(&harness), Position::Latest);
}

#[test]
fn a_blank_follow_control_row_takes_no_click() {
    let mut harness = long_root(20);
    let control = {
        let mut held = long_root(20);
        held.frame();
        wheel_up(&mut held, 0);
        row_of(&held.frame(), BACK)
    };
    harness.frame();
    wheel_up(&mut harness, 0);
    // The draw shows the end again, so the row is blank while the Position is still held.
    harness.model.terminal.as_mut().unwrap().screen_height = Some(80);
    harness.frame();
    let held_at = position(&harness);
    assert_ne!(held_at, Position::Latest);

    // The control's row has moved with the window.
    mouse(&mut harness, LEFT, 0, control + 60);

    assert_eq!(position(&harness), held_at);
}

#[test]
fn the_wheel_and_the_click_work_while_the_composer_is_locked_or_a_prompt_has_the_keys() {
    let mut harness = long_root(24);
    for ch in "hello".chars() {
        harness.key(Key::Char(ch));
    }
    harness.key(Key::Enter);
    assert!(awaiting(harness.model.agent.borrow().state()).is_some());
    harness.frame();
    wheel_up(&mut harness, 0);
    let control = row_of(&harness.frame(), BACK);
    mouse(&mut harness, LEFT, 0, control);
    assert_eq!(position(&harness), Position::Latest);

    let mut harness = long_root(24);
    let root = harness.root.unwrap();
    harness.waiting(
        root,
        vec![simple_call(uuid::Uuid::new_v4(), "Approval test")],
    );
    let prompting = harness.frame();
    assert_eq!(harness.focus(), Some(Id::Approval));
    wheel_up(&mut harness, 0);
    let held = harness.frame();
    assert_eq!(
        top_line(&held),
        top_line(&prompting) - 3,
        "{prompting}\n{held}"
    );
    mouse(&mut harness, LEFT, 0, row_of(&held, BACK));
    assert_eq!(position(&harness), Position::Latest);
    assert_eq!(harness.focus(), Some(Id::Approval));
    assert!(harness.commands().is_empty());
}

#[test]
fn mouse_events_outside_the_transcript_and_other_buttons_do_nothing() {
    let mut harness = long_root(20);
    let latest = harness.frame();
    let composer = latest.lines().position(|row| row.starts_with('>')).unwrap();

    wheel_up(&mut harness, composer);
    wheel_up(&mut harness, 19);
    wheel_up(&mut harness, 500);
    for kind in [
        LEFT,
        MouseEventKind::Down(MouseButton::Right),
        MouseEventKind::Down(MouseButton::Middle),
        MouseEventKind::Drag(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
        MouseEventKind::ScrollLeft,
        MouseEventKind::ScrollRight,
        MouseEventKind::Moved,
    ] {
        mouse(&mut harness, kind, 5, 0);
    }
    assert_eq!(position(&harness), Position::Latest);
    assert_eq!(harness.frame(), latest);

    // Held, none of them follows from the control either.
    wheel_up(&mut harness, 0);
    let held = harness.frame();
    let control = row_of(&held, BACK);
    for kind in [
        MouseEventKind::Down(MouseButton::Right),
        MouseEventKind::Down(MouseButton::Middle),
        MouseEventKind::Drag(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
    ] {
        mouse(&mut harness, kind, 5, control);
    }
    wheel_down(&mut harness, composer);
    assert_eq!(harness.frame(), held);
}

#[test]
fn the_wheel_does_nothing_under_a_modal_or_the_permissions_panel() {
    let mut harness = long_root(30);
    harness.frame();

    harness.open_picker(PickerKind::Help);
    harness.frame();
    wheel_up(&mut harness, 0);
    assert_eq!(position(&harness), Position::Latest);
    harness.key(Key::Esc);

    harness.frame();
    harness.open_permissions();
    harness.frame();
    wheel_up(&mut harness, 0);
    assert_eq!(position(&harness), Position::Latest);
    harness.key(Key::Esc);

    harness.frame();
    wheel_up(&mut harness, 0);
    assert_ne!(position(&harness), Position::Latest);
}

#[test]
fn the_wheel_does_nothing_under_a_prompt_that_fills_the_frame() {
    let mut harness = long_root(8);
    harness.frame();
    let root = harness.root.unwrap();
    harness.waiting(
        root,
        vec![simple_call(uuid::Uuid::new_v4(), "Approval test")],
    );
    let frame = harness.frame();
    assert!(!frame.contains("line 40"), "{frame}");

    wheel_up(&mut harness, 0);

    assert_eq!(position(&harness), Position::Latest);
}

#[test]
fn the_wheel_scrolls_the_viewed_childs_transcript() {
    let mut harness = viewing_a_child(DisplayMode::Fullscreen);
    let latest = harness.frame();

    wheel_up(&mut harness, 0);
    let held = harness.frame();

    assert_eq!(top_line(&held), top_line(&latest) - 3, "{latest}\n{held}");
    assert!(held.contains("child line"), "{held}");
    mouse(&mut harness, LEFT, 0, row_of(&held, BACK));
    assert_eq!(harness.frame(), latest);
}

#[test]
fn scrollback_modes_child_view_takes_no_mouse() {
    let mut harness = viewing_a_child(DisplayMode::Scrollback);
    let latest = harness.frame();

    wheel_up(&mut harness, 0);

    assert_eq!(harness.frame(), latest);
}

#[test]
fn scrollback_modes_child_view_takes_no_modified_page_key() {
    let mut harness = viewing_a_child(DisplayMode::Scrollback);
    let latest = harness.frame();
    let page_up = |harness: &mut UiHarness, modifiers| {
        deliver(
            harness,
            Event::Keyboard(KeyEvent::new(Key::PageUp, modifiers)),
        );
        harness.frame()
    };

    for modifiers in [
        KeyModifiers::CONTROL,
        KeyModifiers::ALT,
        KeyModifiers::SHIFT,
    ] {
        assert_eq!(page_up(&mut harness, modifiers), latest, "{modifiers:?}");
    }

    assert_ne!(page_up(&mut harness, KeyModifiers::NONE), latest);
}

#[test]
fn a_mouse_event_leaves_a_pending_key_sequence_and_the_exit_confirmation() {
    let mouse_all = |harness: &mut UiHarness| {
        for kind in [LEFT, MouseEventKind::ScrollUp, MouseEventKind::ScrollDown] {
            mouse(harness, kind, 5, 0);
        }
    };
    let mut harness = long_root(20);
    harness.frame();
    harness.key_with_modifiers(Key::Char('x'), KeyModifiers::CONTROL);
    let pending = |harness: &UiHarness| {
        harness
            .model
            .ui
            .borrow()
            .select(crate::ui::store::ui::pending)
            .is_some()
    };
    assert!(pending(&harness));
    mouse_all(&mut harness);
    assert!(pending(&harness));
    harness.key(Key::Esc);

    harness.ctrl_c();
    let armed = harness.frame();
    assert!(armed.contains("again to exit"), "{armed}");
    mouse_all(&mut harness);
    let after = settle(&mut harness);
    assert!(after.contains("again to exit"), "{after}");
    harness.ctrl_c();
    assert!(harness.model.quit());
}
