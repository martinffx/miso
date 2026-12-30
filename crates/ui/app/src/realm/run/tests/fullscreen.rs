//! Fullscreen Mode: the root Transcript, keyboard scrolling and the follow control.

use super::child_inspector::key_in_view;
use super::rendering::inserted_text;
use super::*;
use miso_core::tool::{GateRequest, ToolOutput, ToolResult};
use miso_core::types::event::SessionDraft;
use miso_core::types::{InterruptCause, RunOutcome, apply_decider};
use miso_ui_components::transcript::position::Position;
use miso_ui_store::agent::awaiting;
use miso_ui_store::composer::DraftKind;
use miso_ui_store::screen::Keys;
use miso_ui_store::ui::{DisplayMode, picker_open, transcript_position};
use tuirealm::event::{Key, KeyModifiers};

mod exit_flush;
mod find;
mod mouse;
mod selection;
mod verbosity;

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
fn scrolling_again_keeps_the_new_activity() {
    let mut harness = held(long_root(20));
    says(&mut harness, "something new");
    assert!(harness.frame().contains(NEW));

    key_in_view(&mut harness, Key::PageUp);

    assert!(harness.frame().contains(NEW));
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
        .dispatch(miso_ui_store::ui::UiAction::Theme(ThemeName::Dracula));
    assert!(harness.frame().contains(BACK));
    // A Daemon sends this as a Live Update, which leaves the turns as they were.
    harness
        .model
        .publisher
        .as_mut()
        .unwrap()
        .live_change(miso_core::types::LiveChange::Mode("plan".into()));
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
    let progress = |text: &str| miso_core::tool::context::ToolProgress {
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
    harness.model.publisher.as_mut().unwrap().stream(
        miso_core::types::event::LiveDelta::ToolProgress {
            item_id: tool_id,
            progress: progress("two"),
        },
    );
    harness.model.observe_sent();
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
            .select(miso_ui_store::ui::pending)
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

#[test]
fn shift_esc_leaves_a_held_view_held() {
    let mut harness = held(long_root(20));
    let held_at = position(&harness);

    harness.key_with_modifiers(Key::Esc, KeyModifiers::SHIFT);

    assert_eq!(position(&harness), held_at);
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

/// A list the plain projection draws as typed.
const MARKDOWN: &str = "**bold** and `code`\n\n- one";

#[test]
fn fullscreen_and_a_subagents_transcript_draw_formatted_answers() {
    for mode in [DisplayMode::Fullscreen, DisplayMode::Scrollback] {
        let mut harness = harness(mode, 20);
        let mut root = Session::new();
        root.turns_mut_for_test()
            .push(assistant_turn(MARKDOWN, TurnStatus::Finalized));
        let root_id = harness.root(root.clone());
        if mode == DisplayMode::Fullscreen {
            let frame = harness.frame();
            assert!(frame.contains("⏺ bold and code"), "{frame}");
            assert!(frame.contains("  • one"), "{frame}");
        }
        let mut child = viewport_child(&root, "Reviewer");
        child
            .turns_mut_for_test()
            .push(assistant_turn("**child** answer", TurnStatus::Finalized));
        harness.child(root_id, child);
        harness.inspect_first_agent();

        let frame = harness.frame();

        assert!(frame.contains("⏺ child answer"), "{mode:?}: {frame}");
    }
}

#[test]
fn scrollback_mode_draws_plain_answers() {
    let mut harness = harness(DisplayMode::Scrollback, 20);
    let mut root = Session::new();
    root.turns_mut_for_test()
        .push(assistant_turn(MARKDOWN, TurnStatus::Finalized));
    harness.root(root);
    harness.frame();

    let inserted = inserted_text(&harness.model);
    assert!(inserted.contains("⏺ **bold** and `code`"), "{inserted}");
    assert!(inserted.contains("  - one"), "{inserted}");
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

    // Then it leaves the list, and only then the child's view.
    harness.key(Key::Esc);
    assert_eq!(harness.model.screen().keys, Keys::Composer);
    assert!(harness.model.screen().viewed().is_some());

    harness.key(Key::Esc);
    assert!(harness.model.screen().viewed().is_none());
}

/// A re-attach answers with a Snapshot without the viewed child, as the Daemon sends for a
/// finished child whose Session Log it cannot read.
fn lose_the_child(harness: &mut UiHarness) {
    let root = harness.sessions[&harness.root.unwrap()].clone();
    harness.model.publisher.as_mut().unwrap().replace(&root);
}

#[test]
fn a_viewed_child_the_root_no_longer_lists_gives_way_to_main() {
    let mut harness = viewing_a_child(DisplayMode::Fullscreen);
    lose_the_child(&mut harness);

    let frame = harness.frame();

    assert!(harness.model.screen().viewed().is_none());
    assert!(
        frame.lines().any(|row| row.trim() == "line 40"),
        "the keys act on main, so main shows:\n{frame}"
    );
}

#[test]
fn the_permissions_panel_over_a_child_closes_onto_the_child() {
    let mut harness = viewing_a_child(DisplayMode::Fullscreen);
    harness.open_permissions();
    harness.frame();

    harness.key(Key::Esc);

    assert!(harness.model.screen().viewed().is_some());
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
    harness.key(Key::Enter);
    let back = harness.frame();
    assert!(harness.model.screen().viewed().is_none());
    assert_eq!(position(&harness), main);
    assert_eq!(back.lines().next().unwrap(), top);
    assert!(back.contains(NEW), "{back}");

    harness.inspect_first_agent();
    assert!(harness.frame().contains("child line 40"));
}

#[test]
fn a_child_held_does_not_make_the_roots_output_new() {
    let mut harness = viewing_a_child(DisplayMode::Fullscreen);
    // Back to main, held there, over to the child, held there too, and back.
    harness.key(Key::Esc);
    assert!(harness.model.screen().viewed().is_none());
    let mut harness = held(harness);
    harness.inspect_first_agent();
    let mut harness = held(harness);

    harness.key(Key::Down);
    harness.key(Key::Up);
    harness.key(Key::Enter);
    let back = harness.frame();

    assert!(harness.model.screen().viewed().is_none());
    assert!(back.contains(BACK) && !back.contains(NEW), "{back}");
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
    let mut harness = fullscreen(21);
    let mut root = Session::new();
    let call = ToolItem::fixture(
        "shell",
        r#"{"command":"seq"}"#,
        ToolItemStatus::Completed,
        Some(miso_core::types::fixture_tool_result(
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

    // Returning from verbose to normal puts the held row in the last view.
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
fn a_shell_command_follows_again() {
    let mut harness = held(long_root(20));
    for ch in "!ls".chars() {
        harness.key(Key::Char(ch));
    }

    harness.key(Key::Enter);

    assert_eq!(position(&harness), Position::Latest);
}

#[test]
fn scrollback_modes_held_child_stays_held_when_a_picker_sends_a_message() {
    let mut harness = held(viewing_a_child(DisplayMode::Scrollback));
    let held_at = position(&harness);

    harness
        .model
        .submit("/compact".into(), SubmissionSource::Picker);

    assert_eq!(position(&harness), held_at);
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

/// Adds `command` to the open turn as a `shell` call that has run.
fn ran(draft: &mut SessionDraft, command: &str) {
    let arguments = serde_json::json!({ "command": command });
    let id = draft
        .apply_decider(|s| {
            s.append_provider_tool_call(
                format!("fc_{command}"),
                format!("call_{command}"),
                "shell",
                arguments.to_string(),
            )
        })
        .unwrap();
    draft
        .apply_decider(|s| s.prepare_provider_tool(id, GateRequest::new(arguments)))
        .unwrap();
    draft
        .apply_decider(|s| s.start_provider_tool_item(id))
        .unwrap();
    let result = ToolResult::from_execution(Ok(ToolOutput::from("ok")), true);
    draft
        .apply_decider(|s| s.settle_provider_tool(id, result))
        .unwrap();
}

#[test]
fn a_result_keeps_its_row_and_mains_later_steps_are_drawn_below_it() {
    let mut harness = fullscreen(60);
    let mut draft = SessionDraft::new(Session::new());
    draft.start_assistant_turn().unwrap();
    ran(&mut draft, "echo before");
    draft.apply_certain_decider(Session::await_tool_response);
    let mut child = viewport_child_labeled(draft.session(), "Scout", None, "Inspection".into());
    apply_decider(&mut child, |s| {
        s.settle_delegation(RunOutcome::Completed {
            response: "done".into(),
        })
    })
    .unwrap();
    draft.apply_certain_decider(|s| s.import_child_result(&child));
    harness.root(draft.session().clone());
    let arrived = harness.frame();
    let row = row_of(&arrived, "Inspection");
    assert!(row_of(&arrived, "echo before") < row, "{arrived}");

    draft.settle_turn(InterruptCause::Steering);
    harness.root(draft.session().clone());
    assert_eq!(row_of(&harness.frame(), "Inspection"), row);
    draft
        .accept_submitting_turn_on_first_provider_event()
        .unwrap();
    for command in ["echo first", "echo second"] {
        ran(&mut draft, command);
        harness.root(draft.session().clone());
        let frame = harness.frame();
        assert_eq!(row_of(&frame, "Inspection"), row, "{frame}");
        assert!(row_of(&frame, command) > row, "{frame}");
    }
    let frame = harness.frame();
    assert!(row_of(&frame, "echo first") > row, "{frame}");
}
