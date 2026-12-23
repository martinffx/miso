//! Fullscreen Mode: the root Transcript, keyboard scrolling and the follow control.

use super::child_inspector::key_in_view;
use super::*;
use crate::ui::store::agent::awaiting;
use crate::ui::store::composer::DraftKind;
use crate::ui::store::screen::Keys;
use crate::ui::store::ui::{DisplayMode, picker_open, transcript_position};
use crate::ui::views::transcript::position::Position;
use tuirealm::event::{
    Event, Key, KeyModifiers, MouseButton, MouseEvent, MouseEventKind, NoUserEvent,
};
use tuirealm::listener::{EventListenerCfg, Poll, PortResult};

const BACK: &str = "↓ Back to bottom";
const NEW: &str = "New activity";

/// A harness `height` rows tall in `mode`, with its banner placed as the run loop places it.
fn harness(mode: DisplayMode, height: u16) -> UiHarness {
    let fake = FakeClock::new();
    let mut harness = UiHarness::build_with(
        FakeTerminal {
            screen_height: Some(height),
            ..Default::default()
        },
        fake.clock(),
        |mut opts| {
            opts.selection_metadata.display_mode = mode;
            opts.wall_clock = fixed_wall_clock();
            opts
        },
    );
    harness.fake_clock = Some(fake);
    harness.model.insert_startup_banner_once();
    harness
}

fn fullscreen(height: u16) -> UiHarness {
    harness(DisplayMode::Fullscreen, height)
}

fn numbered(prefix: &str, count: usize) -> String {
    (1..=count)
        .map(|line| format!("{prefix} {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// A harness whose root has a finished answer of 40 lines.
fn long_root(height: u16) -> UiHarness {
    let mut harness = fullscreen(height);
    let mut root = Session::new();
    root.turns_mut_for_test()
        .push(assistant_turn(&numbered("line", 40), TurnStatus::Finalized));
    harness.root(root);
    harness
}

fn says(harness: &mut UiHarness, text: &str) {
    harness.model.update_published(|session| {
        session
            .turns_mut_for_test()
            .push(assistant_turn(text, TurnStatus::Finalized));
    });
}

fn position(harness: &UiHarness) -> Position {
    harness.model.ui.borrow().select(transcript_position)
}

/// The frame's Tick and the next frame: a held view that reached the end follows.
fn settle(harness: &mut UiHarness) -> String {
    harness.frame();
    harness.tick();
    harness.frame()
}

fn row_of(frame: &str, needle: &str) -> usize {
    frame
        .lines()
        .position(|row| row.contains(needle))
        .unwrap_or_else(|| panic!("no {needle:?} in:\n{frame}"))
}

/// The rows above the follow control, which is the row under the Transcript.
fn transcript_rows(frame: &str, control: usize) -> Vec<&str> {
    frame.lines().take(control).collect()
}

#[test]
fn the_banner_is_the_first_entry_and_scrolls_away_with_the_rest() {
    let mut harness = fullscreen(40);
    harness.root(Session::new());

    let empty = harness.frame();
    assert!(empty.contains("version: "), "{empty}");
    assert!(empty.contains("cwd: ."), "{empty}");

    says(&mut harness, "first answer");
    let frame = harness.frame();
    // The banner's own blank row is the only one before the first turn.
    let answer = row_of(&frame, "first answer");
    assert_eq!(answer - row_of(&frame, "unsandboxed"), 2, "{frame}");

    says(&mut harness, &numbered("line", 60));
    assert!(!harness.frame().contains("version: "));
    for _ in 0..5 {
        key_in_view(&mut harness, Key::PageUp);
    }
    assert!(harness.frame().contains("version: "));
}

#[test]
fn the_root_holds_and_follows_with_the_follow_control_under_it() {
    let mut harness = long_root(20);
    let following = harness.frame();
    assert!(following.contains("line 40"), "{following}");
    assert!(!following.contains(BACK), "{following}");

    key_in_view(&mut harness, Key::PageUp);
    let held = harness.frame();
    let control = row_of(&held, BACK);
    assert!(!held.contains("line 40"), "{held}");

    says(&mut harness, "something new");
    let after = harness.frame();
    assert_eq!(row_of(&after, NEW), control, "{after}");
    assert_eq!(
        transcript_rows(&after, control),
        transcript_rows(&held, control),
        "the held text stays"
    );
    assert_eq!(harness.frame(), after, "drawing again changes nothing");

    for _ in 0..3 {
        key_in_view(&mut harness, Key::PageDown);
    }
    let end = settle(&mut harness);
    assert!(end.contains("something new"), "{end}");
    assert!(!end.contains(BACK) && !end.contains(NEW), "{end}");
    assert_eq!(position(&harness), Position::Latest);

    // Held again, only what arrives from now on is new.
    key_in_view(&mut harness, Key::PageUp);
    assert!(harness.frame().contains(BACK));
}

#[test]
fn a_page_is_the_height_of_the_view_less_two_rows() {
    let mut harness = long_root(20);
    let latest = harness.frame();
    key_in_view(&mut harness, Key::PageUp);
    let held = harness.frame();

    let height = row_of(&held, BACK);
    // The two rows at the top of the latest view are at the bottom a page up.
    assert_eq!(
        transcript_rows(&held, height)[height - 2..],
        transcript_rows(&latest, height)[..2],
        "{latest}\n{held}"
    );
}

#[test]
fn a_redraw_that_brings_no_output_is_not_new_activity() {
    let mut harness = fullscreen(20);
    let mut root = Session::new();
    root.turns_mut_for_test()
        .push(assistant_turn(&numbered("line", 40), TurnStatus::Finalized));
    root.turns_mut_for_test().push(assistant_turn_with_thinking(
        "pondering",
        "",
        TurnStatus::Streaming,
    ));
    harness.root(root);
    harness.frame();
    key_in_view(&mut harness, Key::PageUp);
    key_in_view(&mut harness, Key::PageUp);
    assert!(harness.frame().contains(BACK));

    // The thinking pulse, a narrower terminal, Verbose Mode, a theme and a mode change.
    harness.advance(std::time::Duration::from_millis(500));
    assert!(harness.frame().contains(BACK));
    harness.model.terminal.as_mut().unwrap().width = 60;
    assert!(harness.frame().contains(BACK));
    harness.key_with_modifiers(Key::Char('o'), KeyModifiers::CONTROL);
    assert!(harness.frame().contains(BACK));
    harness
        .model
        .ui
        .borrow_mut()
        .dispatch(crate::ui::store::ui::UiAction::Theme(Box::new(
            ActiveTheme::named("dracula"),
        )));
    assert!(harness.frame().contains(BACK));
    // A Daemon sends this as a Live Update, which leaves the turns as they were.
    harness
        .model
        .publisher
        .as_mut()
        .unwrap()
        .live_change(crate::agent::types::LiveChange::Mode("plan".into()));
    harness.model.observe_sent();
    let frame = harness.frame();
    assert!(frame.contains("plan mode"), "{frame}");
    assert!(frame.contains(BACK), "{frame}");
}

#[test]
fn a_running_shell_shows_its_timer_and_its_output_is_new_activity() {
    let tool_id = uuid::Uuid::new_v4();
    let base = Session::new();
    let mut session = session_with_tool(&base, "shell", tool_id, true);
    let shell = session.turns_mut_for_test().pop().unwrap();
    session
        .turns_mut_for_test()
        .push(assistant_turn(&numbered("line", 40), TurnStatus::Finalized));
    session.turns_mut_for_test().push(shell);
    let progress = |text: &str| crate::tool::context::ToolProgress {
        started_at: Some(timestamp() - chrono::Duration::seconds(7)),
        text: text.into(),
        data: None,
    };
    let mut harness = fullscreen(20);
    harness.root(session);
    harness.model.update_published(|session| {
        session
            .live_mut()
            .set_tool_progress(tool_id, progress("one"))
    });
    harness.key_with_modifiers(Key::Char('o'), KeyModifiers::CONTROL);
    let running = harness.frame();
    assert!(running.contains("one"), "{running}");
    assert!(running.contains("7s"), "{running}");

    key_in_view(&mut harness, Key::PageUp);
    assert!(harness.frame().contains(BACK));
    harness.model.update_published(|session| {
        session
            .live_mut()
            .set_tool_progress(tool_id, progress("two"))
    });
    assert!(harness.frame().contains(NEW));
}

/// Root held a page up, with the frame drawn.
fn held(mut harness: UiHarness) -> UiHarness {
    harness.frame();
    key_in_view(&mut harness, Key::PageUp);
    assert_ne!(position(&harness), Position::Latest);
    harness.frame();
    harness
}

fn cancels(sent: &[Action]) -> bool {
    sent.iter()
        .any(|action| matches!(action, Action::Cancel { .. }))
}

#[test]
fn esc_follows_a_held_view_before_it_cancels_a_running_turn() {
    let mut harness = long_root(20);
    harness.model.update_published(|session| {
        session
            .turns_mut_for_test()
            .push(assistant_turn("working", TurnStatus::Streaming));
    });
    let mut harness = held(harness);

    harness.key(Key::Esc);
    assert_eq!(position(&harness), Position::Latest);
    assert!(harness.commands().is_empty());

    harness.key(Key::Esc);
    assert!(cancels(&harness.commands()));
}

#[test]
fn esc_follows_a_held_view_while_the_composer_is_locked() {
    let mut harness = long_root(20);
    for ch in "hello".chars() {
        harness.key(Key::Char(ch));
    }
    harness.key(Key::Enter);
    harness.commands();
    assert!(awaiting(harness.model.agent.borrow().state()).is_some());
    let mut harness = held(harness);

    harness.key(Key::Esc);
    assert_eq!(position(&harness), Position::Latest);
    assert!(harness.commands().is_empty());

    harness.key(Key::Esc);
    assert!(cancels(&harness.commands()));
}

#[test]
fn an_open_composer_picker_and_a_pending_key_sequence_keep_their_own_esc() {
    let mut harness = held(long_root(20));
    harness.key(Key::Char('/'));
    assert!(harness.model.ui.borrow().select(picker_open).is_some());

    harness.key(Key::Esc);
    assert!(harness.model.ui.borrow().select(picker_open).is_none());
    assert_ne!(position(&harness), Position::Latest);

    harness.key(Key::Backspace);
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
    harness.key(Key::Esc);
    assert!(!pending(&harness));
    assert_ne!(position(&harness), Position::Latest);

    // A Modal has the keys, so Esc closes it and the view stays.
    harness.open_picker(PickerKind::Help);
    harness.key(Key::Esc);
    assert!(harness.model.ui.borrow().select(picker_open).is_none());
    assert_ne!(position(&harness), Position::Latest);

    harness.key(Key::Esc);
    assert_eq!(position(&harness), Position::Latest);
}

#[test]
fn esc_follows_before_it_closes_a_shell_draft() {
    let mut harness = held(long_root(20));
    harness.key(Key::Char('!'));
    let kind = |harness: &UiHarness| harness.model.composer_store.borrow().draft_kind();
    assert_eq!(kind(&harness), DraftKind::Shell);

    harness.key(Key::Esc);
    assert_eq!(position(&harness), Position::Latest);
    assert_eq!(kind(&harness), DraftKind::Shell);

    harness.key(Key::Esc);
    assert_eq!(kind(&harness), DraftKind::Prompt);
}

/// A harness whose root and running child each have a long transcript, the child viewed.
fn viewing_a_child(mode: DisplayMode) -> UiHarness {
    let mut harness = harness(mode, 20);
    let mut root = Session::new();
    root.turns_mut_for_test()
        .push(assistant_turn(&numbered("line", 40), TurnStatus::Finalized));
    let root_id = harness.root(root.clone());
    let mut child = viewport_child(&root, "Reviewer");
    child.turns_mut_for_test().push(assistant_turn(
        &numbered("child line", 40),
        TurnStatus::Finalized,
    ));
    harness.child(root_id, child);
    harness.inspect_first_agent();
    harness
}

#[test]
fn esc_in_a_held_child_view_follows_before_the_agent_list_and_main() {
    let mut harness = held(viewing_a_child(DisplayMode::Fullscreen));
    assert!(harness.last_frame().contains(BACK));
    // Down from the child's empty Composer gives the Agent List the keys.
    harness.key(Key::Down);
    assert_eq!(harness.model.screen().keys, Keys::AgentList);

    harness.key(Key::Esc);
    assert_eq!(position(&harness), Position::Latest);
    assert_eq!(harness.model.screen().keys, Keys::AgentList);
    assert!(harness.model.screen().viewed().is_some());

    harness.key(Key::Esc);
    assert!(harness.model.screen().viewed().is_none());
}

#[test]
fn scrollback_mode_keeps_its_child_view() {
    let mut harness = viewing_a_child(DisplayMode::Scrollback);
    let latest = harness.frame();
    key_in_view(&mut harness, Key::PageUp);
    let up = harness.frame();
    assert!(!up.contains(BACK), "{up}");
    // A page is ten rows.
    assert_eq!(
        row_of(&up, "child line 25"),
        row_of(&latest, "child line 35"),
        "{latest}\n{up}"
    );

    harness.key(Key::Esc);
    assert!(
        harness.model.screen().viewed().is_none(),
        "straight to main"
    );
}

#[test]
fn a_visit_to_a_child_keeps_the_roots_place_and_the_child_opens_at_the_latest() {
    let mut harness = fullscreen(20);
    let mut root = Session::new();
    root.turns_mut_for_test()
        .push(assistant_turn(&numbered("line", 40), TurnStatus::Finalized));
    let root_id = harness.root(root.clone());
    let mut child = viewport_child(&root, "Reviewer");
    child.turns_mut_for_test().push(assistant_turn(
        &numbered("child line", 40),
        TurnStatus::Finalized,
    ));
    harness.child(root_id, child);
    let mut harness = held(harness);
    let main = position(&harness);
    let top = harness.last_frame().lines().next().unwrap().to_owned();

    harness.inspect_first_agent();
    let opened = harness.frame();
    assert!(opened.contains("child line 40"), "{opened}");
    assert_eq!(position(&harness), Position::Latest);
    key_in_view(&mut harness, Key::PageUp);
    // Main goes on meanwhile.
    says(&mut harness, "meanwhile");
    harness.frame();

    harness.key(Key::Down);
    harness.key(Key::Up);
    let back = harness.frame();
    assert!(harness.model.screen().viewed().is_none());
    assert_eq!(position(&harness), main);
    assert_eq!(back.lines().next().unwrap(), top);
    assert!(back.contains(NEW), "{back}");

    harness.key(Key::Enter);
    harness.inspect_first_agent();
    assert!(harness.frame().contains("child line 40"));
}

/// Held, then `bring` shows the end: the view follows, and the next Esc interrupts.
fn esc_interrupts_once_the_end_shows(bring: impl FnOnce(&mut UiHarness)) {
    let mut harness = long_root(20);
    harness.model.update_published(|session| {
        session
            .turns_mut_for_test()
            .push(assistant_turn("working", TurnStatus::Streaming));
    });
    let mut harness = held(harness);

    bring(&mut harness);
    settle(&mut harness);
    assert_eq!(position(&harness), Position::Latest);

    harness.commands();
    harness.key(Key::Esc);
    assert!(cancels(&harness.commands()));
}

#[test]
fn a_larger_window_that_shows_the_end_follows_again() {
    esc_interrupts_once_the_end_shows(|harness| {
        harness.model.terminal.as_mut().unwrap().screen_height = Some(80);
    });
}

#[test]
fn verbosity_that_shows_the_end_follows_again() {
    let body = numbered("output", 30);
    let mut harness = fullscreen(20);
    let mut root = Session::new();
    let call = ToolItem::fixture(
        "shell",
        r#"{"command":"seq"}"#,
        ToolItemStatus::Completed,
        Some(crate::agent::types::fixture_tool_result(
            ToolItemStatus::Completed,
            body,
        )),
    );
    root.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Finalized,
        vec![Item::Tool(call)],
    ));
    root.turns_mut_for_test()
        .push(assistant_turn("working", TurnStatus::Streaming));
    harness.root(root);
    harness.key_with_modifiers(Key::Char('o'), KeyModifiers::CONTROL);
    let mut harness = held(harness);

    // Quiet Mode shortens the transcript until the held row is in the last view.
    harness.key_with_modifiers(Key::Char('o'), KeyModifiers::CONTROL);
    settle(&mut harness);

    assert_eq!(position(&harness), Position::Latest);
    harness.commands();
    harness.key(Key::Esc);
    assert!(cancels(&harness.commands()));
}

#[test]
fn a_new_session_reads_both_views_from_the_latest() {
    let mut harness = held(viewing_a_child(DisplayMode::Fullscreen));
    let ui = harness.model.ui.clone();
    let mut next = Session::new();
    next.turns_mut_for_test()
        .push(assistant_turn("working", TurnStatus::Streaming));

    harness.root(next);
    harness.frame();

    assert_eq!(ui.borrow().select(transcript_position), Position::Latest);
    harness.commands();
    harness.key(Key::Esc);
    assert!(cancels(&harness.commands()));
}

#[test]
fn sending_a_message_follows_again() {
    let mut harness = held(long_root(20));
    for ch in "hello".chars() {
        harness.key(Key::Char(ch));
    }
    assert_ne!(position(&harness), Position::Latest, "typing does not");

    harness.key(Key::Enter);

    assert_eq!(position(&harness), Position::Latest);
}

#[test]
fn a_message_sent_by_a_picker_follows_again() {
    let mut harness = held(long_root(20));

    harness
        .model
        .submit("/compact".into(), SubmissionSource::Picker);

    assert_eq!(position(&harness), Position::Latest);
}

#[test]
fn a_prompt_and_the_permissions_panel_leave_the_held_view_where_it_was() {
    let mut harness = held(long_root(24));
    let held_at = position(&harness);
    let top = harness.last_frame().lines().next().unwrap().to_owned();
    let root = harness.root.unwrap();

    harness.waiting(
        root,
        vec![simple_call(uuid::Uuid::new_v4(), "Approval test")],
    );
    let prompting = harness.frame();
    assert_eq!(harness.focus(), Some(Id::Approval));
    assert_eq!(prompting.lines().next().unwrap(), top, "{prompting}");
    // The prompt owns the keys.
    key_in_view_of_prompt(&mut harness, Key::PageUp);
    assert_eq!(position(&harness), held_at);
    harness.clear_waiting(root);
    assert_eq!(harness.frame().lines().next().unwrap(), top);

    harness.open_permissions();
    let panel = harness.frame();
    assert!(!panel.contains(BACK) && !panel.contains(NEW), "{panel}");
    harness.key(Key::Esc);
    assert_eq!(position(&harness), held_at, "the panel keeps its Esc");
    assert_eq!(harness.frame().lines().next().unwrap(), top);
}

/// A key while a prompt has the keys, which the Application also hands the Transcript.
fn key_in_view_of_prompt(harness: &mut UiHarness, code: Key) {
    harness.frame();
    key_in_view(harness, code);
}

#[test]
fn a_very_short_terminal_keeps_the_composer_then_the_follow_control() {
    let mut harness = held(long_root(20));
    let size = |harness: &mut UiHarness, width: u16, height: u16| {
        let terminal = harness.model.terminal.as_mut().unwrap();
        terminal.width = width;
        terminal.screen_height = Some(height);
        harness.frame()
    };
    // Three rows are the Composer's; the fourth is the follow control's.
    let four = size(&mut harness, 80, 4);
    let rows: Vec<_> = four.lines().collect();
    assert!(rows[0].contains(BACK), "{four}");
    assert!(rows[2].starts_with('>'), "{four}");
    let five = size(&mut harness, 80, 5);
    assert!(five.lines().nth(1).unwrap().contains(BACK), "{five}");

    let root = harness.root.unwrap();
    harness.waiting(
        root,
        vec![simple_call(uuid::Uuid::new_v4(), "Approval test")],
    );
    for width in [0, 1, 2, 10, 80] {
        for height in 0..16 {
            size(&mut harness, width, height);
        }
    }
    harness.clear_waiting(root);
    for width in [0, 1, 2, 10, 80] {
        for height in 0..16 {
            size(&mut harness, width, height);
            key_in_view(&mut harness, Key::PageUp);
            key_in_view(&mut harness, Key::PageDown);
        }
    }
}

#[test]
fn nothing_reaches_native_scrollback_over_a_whole_run() {
    let mut harness = fullscreen(20);
    let flag = Arc::new(std::sync::atomic::AtomicBool::new(true));
    harness.model.set_external_quit(flag);
    harness.root(Session::new());
    harness.frame();
    says(&mut harness, &numbered("line", 40));
    harness.model.update_published(|session| {
        session
            .turns_mut_for_test()
            .push(assistant_turn("streaming", TurnStatus::Streaming));
    });
    harness.frame();
    // `/clear` answers with a new Session.
    let mut next = Session::new();
    next.turns_mut_for_test()
        .push(assistant_turn(&numbered("next", 40), TurnStatus::Finalized));
    let next_id = harness.root(next);
    harness.frame();
    harness.waiting(next_id, vec![simple_call(uuid::Uuid::new_v4(), "Approval")]);
    harness.frame();
    harness.clear_waiting(next_id);
    harness.frame();

    // The run loop quits at once, then restores the terminal.
    harness.model.run().unwrap();

    let terminal = harness.model.terminal.as_ref().unwrap();
    assert!(terminal.restored);
    assert!(terminal.inserted.is_empty(), "{:?}", terminal.inserted);
}

/// A terminal's input with one mouse event in it.
struct Pointer(Option<MouseEvent>);

impl Poll<NoUserEvent> for Pointer {
    fn poll(&mut self) -> PortResult<Option<Event<NoUserEvent>>> {
        Ok(self.0.take().map(Event::Mouse))
    }
}

/// A mouse event as the Application delivers it, to the focused component and the subscribed
/// ones.
fn mouse(harness: &mut UiHarness, kind: MouseEventKind, column: u16, row: usize) {
    let event = MouseEvent {
        kind,
        modifiers: KeyModifiers::NONE,
        column,
        row: u16::try_from(row).unwrap(),
    };
    let listener = EventListenerCfg::default().add_port(
        Box::new(Pointer(Some(event))),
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

const LEFT: MouseEventKind = MouseEventKind::Down(MouseButton::Left);

fn wheel_up(harness: &mut UiHarness, row: usize) {
    mouse(harness, MouseEventKind::ScrollUp, 5, row);
}

fn wheel_down(harness: &mut UiHarness, row: usize) {
    mouse(harness, MouseEventKind::ScrollDown, 5, row);
}

/// The number of the answer's line on the frame's first row.
fn top_line(frame: &str) -> usize {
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
