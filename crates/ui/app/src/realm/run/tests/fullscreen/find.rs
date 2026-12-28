//! Fullscreen Mode: find in the Transcript, from F3 to Enter or Esc.

use super::mouse::{LEFT, deliver, mouse, wheel_down, wheel_up};
use super::verbosity::tool_turn;
use super::*;
use miso_core::keymap::Keymap;
use miso_ui_store::screen::PromptKind;
use miso_ui_store::ui::UiAction;
use ratatui::style::{Color, Modifier};
use std::sync::Arc;
use tuirealm::event::{Event, KeyEvent, NoUserEvent};

mod enter;

const HINT: &str = "ctrl+n newer · ctrl+p older · enter stays · esc returns";

/// An event as the Application delivers it, then the frame's Tick and the frame.
fn event(harness: &mut UiHarness, event: Event<NoUserEvent>) -> String {
    deliver(harness, event);
    harness.tick();
    harness.frame()
}

fn pressed(harness: &mut UiHarness, code: Key, modifiers: KeyModifiers) -> String {
    event(harness, Event::Keyboard(KeyEvent::new(code, modifiers)))
}

fn key(harness: &mut UiHarness, code: Key) -> String {
    pressed(harness, code, KeyModifiers::NONE)
}

fn ctrl(harness: &mut UiHarness, ch: char) -> String {
    pressed(harness, Key::Char(ch), KeyModifiers::CONTROL)
}

fn open(harness: &mut UiHarness) -> String {
    key(harness, Key::Function(3))
}

fn typed(harness: &mut UiHarness, text: &str) -> String {
    for ch in text.chars() {
        key(harness, Key::Char(ch));
    }
    harness.last_frame()
}

fn paste(harness: &mut UiHarness, text: &str) -> String {
    event(harness, Event::Paste(text.to_string()))
}

fn owner(harness: &UiHarness) -> Keys {
    harness.model.screen().keys
}

fn finding(harness: &UiHarness) -> bool {
    owner(harness) == Keys::Transcript
}

fn draft(harness: &UiHarness) -> String {
    harness.model.composer_store.borrow().draft().to_string()
}

/// 40 lines, with a needle on lines 3, 20 and 38.
fn haystack() -> String {
    (1..=40)
        .map(|line| match line {
            3 | 20 | 38 => format!("line {line} needle"),
            _ => format!("line {line}"),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn with_answer(mode: DisplayMode, height: u16, text: &str) -> UiHarness {
    let mut harness = harness(mode, height);
    let mut root = Session::new();
    root.turns_mut_for_test()
        .push(assistant_turn(text, TurnStatus::Finalized));
    harness.root(root);
    harness.frame();
    harness
}

fn searchable() -> UiHarness {
    with_answer(DisplayMode::Fullscreen, 20, &haystack())
}

/// The row under the Transcript that holds the query.
#[track_caller]
fn query_row(harness: &UiHarness) -> String {
    let frame = harness.last_frame();
    let row = frame.lines().find(|row| row.starts_with("Find: "));
    row.unwrap_or_else(|| panic!("no query row in:\n{frame}"))
        .trim_end()
        .to_string()
}

fn count(harness: &UiHarness) -> String {
    let row = query_row(harness);
    row.rsplit("  ").next().unwrap().trim().to_string()
}

/// The lit text of each Transcript row, and whether it is the current match's.
fn lit(harness: &UiHarness) -> Vec<(String, bool)> {
    let frame = harness.last_frame();
    let buffer = harness
        .model
        .terminal
        .as_ref()
        .unwrap()
        .buffer
        .as_ref()
        .unwrap();
    let end = row_of(&frame, "Find: ");
    (0..end)
        .filter_map(|row| {
            let cells: Vec<_> = (0..buffer.area.width)
                .map(|column| &buffer[(column, row as u16)])
                .filter(|cell| cell.modifier.contains(Modifier::REVERSED))
                .collect();
            let current = cells.first()?.fg == Color::Cyan;
            let line = frame.lines().nth(row).unwrap().trim();
            assert_eq!(
                cells.iter().map(|cell| cell.symbol()).collect::<String>(),
                "needle"
            );
            Some((line.trim_start_matches("⏺ ").to_string(), current))
        })
        .collect()
}

/// The line of the current match.
#[track_caller]
fn current(harness: &UiHarness) -> String {
    let lit = lit(harness);
    let current: Vec<_> = lit.iter().filter(|(_, current)| *current).collect();
    assert_eq!(current.len(), 1, "{lit:?}\n{}", harness.last_frame());
    current[0].0.clone()
}

/// Rows with a cursor or highlight under the Transcript.
fn cursor_rows(harness: &UiHarness) -> Vec<usize> {
    let frame = harness.last_frame();
    let buffer = harness
        .model
        .terminal
        .as_ref()
        .unwrap()
        .buffer
        .as_ref()
        .unwrap();
    (row_of(&frame, "Find: ")..usize::from(buffer.area.height))
        .filter(|row| {
            (0..buffer.area.width).any(|column| {
                buffer[(column, *row as u16)]
                    .modifier
                    .contains(Modifier::REVERSED)
            })
        })
        .collect()
}

fn bind(harness: &mut UiHarness, id: &str, keys: &str) {
    let table: toml::Table = [(id.to_string(), toml::Value::String(keys.to_string()))]
        .into_iter()
        .collect();
    let keymap = Arc::new(Keymap::parse(Some(&table)).unwrap());
    harness
        .model
        .ui
        .borrow_mut()
        .dispatch(UiAction::Keymap(keymap));
}

#[test]
fn open_type_paste_next_and_previous() {
    let mut harness = searchable();

    let opened = open(&mut harness);
    assert_eq!(owner(&harness), Keys::Transcript);
    assert!(opened.contains(HINT), "{opened}");
    assert_eq!(query_row(&harness), "Find:");
    assert_eq!(cursor_rows(&harness), [row_of(&opened, "Find: ")]);

    let typed = typed(&mut harness, "NEE");
    assert!(query_row(&harness).starts_with("Find: NEE "), "{typed}");
    let pasted = paste(&mut harness, "DLE");
    assert_eq!(count(&harness), "3/3", "{pasted}");
    assert_eq!(current(&harness), "line 38 needle");
    assert_eq!(cursor_rows(&harness), [row_of(&pasted, "Find: ")]);
    assert_eq!(harness.frame(), pasted, "drawing again changes nothing");

    ctrl(&mut harness, 'p');
    assert_eq!(count(&harness), "2/3");
    assert_eq!(current(&harness), "line 20 needle");
    ctrl(&mut harness, 'p');
    assert_eq!(current(&harness), "line 3 needle");
    ctrl(&mut harness, 'n');
    assert_eq!(current(&harness), "line 20 needle");

    assert_eq!(draft(&harness), "");
    assert!(harness.commands().is_empty());
    assert!(finding(&harness));
}

#[test]
fn the_query_is_edited_as_a_draft_is() {
    let mut harness = searchable();
    open(&mut harness);
    typed(&mut harness, "xneedlex");

    key(&mut harness, Key::Backspace);
    key(&mut harness, Key::Home);
    key(&mut harness, Key::Delete);

    assert_eq!(count(&harness), "3/3", "{}", harness.last_frame());
    ctrl(&mut harness, 'e');
    ctrl(&mut harness, 'u');
    assert_eq!(query_row(&harness), "Find:");
    assert!(lit(&harness).is_empty());
}

#[test]
fn a_line_break_neither_breaks_the_row_nor_kills_the_query() {
    let mut harness = with_answer(DisplayMode::Fullscreen, 20, "one two\nthree");
    open(&mut harness);

    paste(&mut harness, "\r\none\r\ntwo\n");
    assert_eq!(
        query_row(&harness).split("  ").next(),
        Some("Find: one two")
    );
    assert_eq!(count(&harness), "1/1");

    pressed(&mut harness, Key::Enter, KeyModifiers::SHIFT);
    assert!(finding(&harness));
    assert_eq!(count(&harness), "1/1", "{}", harness.last_frame());
}

#[test]
fn esc_returns_to_following() {
    let mut harness = searchable();
    let before = harness.last_frame();
    open(&mut harness);
    typed(&mut harness, "needle");
    ctrl(&mut harness, 'p');
    ctrl(&mut harness, 'p');
    assert_ne!(position(&harness), Position::Latest);

    let left = key(&mut harness, Key::Esc);

    assert_eq!(owner(&harness), Keys::Composer);
    assert_eq!(position(&harness), Position::Latest);
    assert_eq!(left, before);
    says(&mut harness, "arrived meanwhile");
    assert!(harness.frame().contains("arrived meanwhile"));
    assert!(harness.commands().is_empty());
}

#[test]
fn esc_returns_to_the_held_place() {
    let mut harness = searchable();
    wheel_up(&mut harness, 0);
    wheel_up(&mut harness, 0);
    let held = harness.frame();
    let place = position(&harness);

    open(&mut harness);
    typed(&mut harness, "needle");
    ctrl(&mut harness, 'p');
    ctrl(&mut harness, 'p');
    key(&mut harness, Key::Esc);

    assert_eq!(position(&harness), place);
    assert_eq!(harness.frame(), held);
}

#[test]
fn enter_stays_at_the_match() {
    let mut harness = searchable();
    open(&mut harness);
    typed(&mut harness, "needle");
    ctrl(&mut harness, 'p');
    let top = harness.last_frame().lines().next().unwrap().to_string();

    let stayed = key(&mut harness, Key::Enter);

    assert_eq!(owner(&harness), Keys::Composer);
    assert_ne!(position(&harness), Position::Latest);
    assert_eq!(stayed.lines().next().unwrap(), top);
    assert!(stayed.contains(BACK), "{stayed}");
    assert!(!stayed.contains("Find: "), "{stayed}");
    assert_eq!(draft(&harness), "");
    assert!(harness.commands().is_empty());
}

#[test]
fn a_view_that_enter_leaves_held_reports_new_activity() {
    let mut harness = searchable();
    open(&mut harness);
    // The newest match is in view, so find holds the view where it was.
    typed(&mut harness, "needle");
    assert_ne!(position(&harness), Position::Latest);

    says(&mut harness, "arrived meanwhile");
    harness.frame();
    let stayed = key(&mut harness, Key::Enter);

    assert!(stayed.contains(NEW), "{stayed}");
    assert!(!stayed.contains("arrived meanwhile"), "{stayed}");
}

#[test]
fn streamed_text_adds_a_match_without_moving_the_current_one() {
    let mut harness = searchable();
    open(&mut harness);
    typed(&mut harness, "needle");
    ctrl(&mut harness, 'p');
    let place = position(&harness);

    says(&mut harness, "another needle");
    let drawn = harness.frame();
    assert_eq!(current(&harness), "line 20 needle", "{drawn}");
    harness.tick();
    harness.frame();

    assert_eq!(count(&harness), "2/4");
    assert_eq!(current(&harness), "line 20 needle");
    assert_eq!(position(&harness), place);
}

#[test]
fn an_entry_that_streams_stays_lit_and_is_walked_to() {
    let mut harness = searchable();
    harness.model.update_published(|session| {
        session
            .turns_mut_for_test()
            .push(assistant_turn("fresh needle", TurnStatus::Streaming));
    });
    harness.frame();
    open(&mut harness);
    typed(&mut harness, "needle");
    assert_eq!(current(&harness), "fresh needle");
    ctrl(&mut harness, 'p');
    ctrl(&mut harness, 'p');
    ctrl(&mut harness, 'p');
    assert_eq!(current(&harness), "line 3 needle");

    // It changes after the last step and before the next draw.
    harness.model.update_published(|session| {
        let last = session.turns().len() - 1;
        let mut turns = session.turns_mut_for_test();
        let Turn::Assistant(turn) = &mut turns[last] else {
            panic!("not an Assistant Turn");
        };
        let Item::Response(response) = Arc::make_mut(&mut turn.items_mut_for_test()[0]) else {
            panic!("not a response");
        };
        response.push_text_for_test(" and more");
    });
    harness.frame();
    ctrl(&mut harness, 'p');

    assert_eq!(current(&harness), "fresh needle and more");
}

#[test]
fn verbosity_toggles_while_finding() {
    let mut harness = searchable();
    harness.model.update_published(|session| {
        session
            .turns_mut_for_test()
            .push(tool_turn("hidden needle"));
    });
    harness.frame();
    open(&mut harness);
    typed(&mut harness, "needle");
    assert_eq!(count(&harness), "3/3");

    ctrl(&mut harness, 'o');
    harness.tick();
    harness.frame();
    assert_eq!(count(&harness), "3/4", "{}", harness.last_frame());

    ctrl(&mut harness, 'o');
    harness.tick();
    harness.frame();
    assert_eq!(count(&harness), "3/3");
    assert!(finding(&harness));
}

#[test]
fn find_only_counts_output_after_the_group_and_call_are_open() {
    let mut harness = verbosity::with_read();
    let search = |harness: &mut UiHarness| {
        open(harness);
        typed(harness, "needle");
        let matches = count(harness);
        key(harness, Key::Esc);
        matches
    };
    harness.frame();
    assert_eq!(search(&mut harness), "no matches");
    verbosity::click(&mut harness, "1 tool called");
    assert_eq!(search(&mut harness), "no matches");
    verbosity::click(&mut harness, "read(a.rs)");
    assert_eq!(search(&mut harness), "1/1");
    verbosity::click(&mut harness, "▾ 1 tool called");
    assert_eq!(search(&mut harness), "no matches");
    verbosity::click(&mut harness, "tool called");
    assert_eq!(search(&mut harness), "1/1");
}

#[test]
fn a_remapped_verbose_toggle_returns_to_quiet_while_finding() {
    let mut harness = verbosity::with_read();
    harness.frame();
    ctrl(&mut harness, 'o');
    bind(&mut harness, "verbose.toggle", "ctrl+g");
    let normal = open(&mut harness);
    assert!(normal.contains("read(a.rs)"), "{normal}");
    assert!(!normal.contains("hidden needle"), "{normal}");
    assert_eq!(ctrl(&mut harness, 'o'), normal);
    let mut toggle = || {
        let frame = ctrl(&mut harness, 'g');
        assert!(frame.contains("Find: "), "{frame}");
        frame
    };
    let quiet = toggle();
    assert!(quiet.contains("1 tool called"), "{quiet}");
    assert!(!quiet.contains("read(a.rs)"), "{quiet}");
    assert_eq!(toggle(), normal);
    assert!(finding(&harness));
}

#[test]
fn the_count_says_so_while_the_search_goes_on_and_no_match_when_there_is_none() {
    let text = format!("needle\n{}", "filler line\n".repeat(4000));
    let mut harness = with_answer(DisplayMode::Fullscreen, 20, &text);
    open(&mut harness);

    deliver(&mut harness, Event::Paste("needle".to_string()));
    harness.tick();
    harness.frame();
    assert_eq!(count(&harness), "searching…");

    for _ in 0..8 {
        harness.tick();
        harness.frame();
    }
    assert_eq!(count(&harness), "1/1");
    assert!(harness.last_frame().contains("needle"));

    typed(&mut harness, "zzz");
    for _ in 0..8 {
        harness.tick();
        harness.frame();
    }
    assert_eq!(count(&harness), "no matches");
    key(&mut harness, Key::Enter);
    assert_eq!(owner(&harness), Keys::Composer);
}

#[test]
fn an_unfinished_count_marks_the_number_found_so_far() {
    let older = "needle filler\n".repeat(3000);
    let mut harness = with_answer(DisplayMode::Fullscreen, 20, &older);
    says(&mut harness, "needle");
    harness.frame();
    open(&mut harness);

    paste(&mut harness, "needle");

    let count = count(&harness);
    assert!(count.ends_with('…') && count.contains('/'), "{count}");
}

#[test]
fn ctrl_c_interrupts_as_always() {
    let mut harness = searchable();
    harness.model.update_published(|session| {
        session
            .turns_mut_for_test()
            .push(assistant_turn("working", TurnStatus::Streaming));
    });
    harness.frame();
    open(&mut harness);

    ctrl(&mut harness, 'c');

    assert!(cancels(&harness.commands()));
    assert!(finding(&harness));
}

#[test]
fn ctrl_c_arms_the_exit_over_the_find_hint() {
    let mut harness = searchable();
    open(&mut harness);

    let armed = ctrl(&mut harness, 'c');

    assert!(armed.contains("Press ctrl+c again to exit"), "{armed}");
    ctrl(&mut harness, 'c');
    assert!(harness.model.quit());
}

#[test]
fn a_cancel_key_that_find_uses_is_only_finds() {
    let working = |keys: &str| {
        let mut harness = searchable();
        harness.model.update_published(|session| {
            session
                .turns_mut_for_test()
                .push(assistant_turn("working", TurnStatus::Streaming));
        });
        bind(&mut harness, "composer.cancel", keys);
        harness.frame();
        open(&mut harness);
        harness
    };

    let mut harness = working("n");
    key(&mut harness, Key::Char('n'));
    assert!(harness.commands().is_empty());
    assert!(query_row(&harness).starts_with("Find: n "));

    let mut harness = working("esc");
    key(&mut harness, Key::Esc);
    assert!(harness.commands().is_empty());
    assert_eq!(owner(&harness), Keys::Composer);

    let mut harness = working("f10");
    key(&mut harness, Key::Function(10));
    assert!(cancels(&harness.commands()));
    assert!(finding(&harness));
}

#[test]
fn a_prompt_outranks_find_and_find_returns_after_it() {
    for height in [20, 8] {
        let mut harness = with_answer(DisplayMode::Fullscreen, height, &haystack());
        open(&mut harness);
        typed(&mut harness, "need");
        let root = harness.root.unwrap();

        harness.waiting(
            root,
            vec![simple_call(uuid::Uuid::new_v4(), "Approval test")],
        );
        harness.frame();
        assert_eq!(owner(&harness), Keys::Prompt(PromptKind::Approval));
        ctrl(&mut harness, 'p');
        key(&mut harness, Key::Char('z'));

        harness.clear_waiting(root);
        harness.tick();
        harness.frame();
        assert_eq!(owner(&harness), Keys::Transcript, "{height}");
        assert_eq!(count(&harness), "3/3", "{}", harness.last_frame());
        assert!(query_row(&harness).starts_with("Find: need "));
    }
}

#[test]
fn a_modal_outranks_find_and_find_returns_after_it() {
    let mut harness = searchable();
    open(&mut harness);
    typed(&mut harness, "need");

    harness.open_picker(PickerKind::Help);
    harness.frame();
    assert_eq!(owner(&harness), Keys::Picker);
    key(&mut harness, Key::Esc);

    assert_eq!(owner(&harness), Keys::Transcript);
    assert!(query_row(&harness).starts_with("Find: need "));
}

#[test]
fn a_viewed_child_finds_too_and_switching_views_closes_it() {
    let mut harness = viewing_a_child(DisplayMode::Fullscreen);
    harness.frame();
    open(&mut harness);
    typed(&mut harness, "child line 1");
    assert_eq!(count(&harness), "11/11", "{}", harness.last_frame());

    lose_the_child(&mut harness);
    let main = harness.frame();

    assert!(harness.model.screen().viewed().is_none());
    assert_eq!(owner(&harness), Keys::Composer, "{main}");
    assert!(!main.contains("Find: "), "{main}");
    open(&mut harness);
    assert_eq!(
        query_row(&harness),
        "Find:",
        "the query is not carried over"
    );
}

#[test]
fn a_new_session_closes_find() {
    let mut harness = searchable();
    open(&mut harness);
    typed(&mut harness, "need");

    harness.root(Session::new());
    let frame = harness.frame();

    assert_eq!(owner(&harness), Keys::Composer, "{frame}");
    assert!(!frame.contains("Find: "), "{frame}");
}

#[test]
fn a_click_in_the_text_closes_find_where_it_stands() {
    let mut harness = searchable();
    open(&mut harness);
    typed(&mut harness, "needle");
    ctrl(&mut harness, 'p');
    let top = harness.last_frame().lines().next().unwrap().to_string();

    mouse(&mut harness, LEFT, 4, 2);
    let frame = harness.frame();

    assert_eq!(owner(&harness), Keys::Composer);
    assert_eq!(frame.lines().next().unwrap(), top);
    assert!(!frame.contains("Find: "), "{frame}");
    assert_ne!(position(&harness), Position::Latest);
}

#[test]
fn the_wheel_and_the_page_keys_scroll_without_closing_find() {
    let mut harness = searchable();
    open(&mut harness);
    typed(&mut harness, "needle");
    let top = |harness: &UiHarness| harness.last_frame().lines().next().unwrap().to_string();
    let at_end = top(&harness);

    wheel_up(&mut harness, 0);
    harness.frame();
    assert_ne!(top(&harness), at_end);
    wheel_down(&mut harness, 0);
    harness.frame();
    assert_eq!(top(&harness), at_end);
    settle(&mut harness);
    assert_ne!(position(&harness), Position::Latest, "held while finding");

    key(&mut harness, Key::PageUp);
    assert_ne!(top(&harness), at_end);
    key(&mut harness, Key::PageDown);
    assert_eq!(top(&harness), at_end);
    open(&mut harness);
    assert!(finding(&harness));
    assert_eq!(count(&harness), "3/3");
}

#[test]
fn opening_find_drops_a_mouse_selection() {
    let mut harness = searchable();
    let frame = harness.last_frame();
    let row = row_of(&frame, "line 38");
    mouse(&mut harness, LEFT, 2, row);
    mouse(
        &mut harness,
        tuirealm::event::MouseEventKind::Drag(tuirealm::event::MouseButton::Left),
        8,
        row,
    );
    harness.frame();

    open(&mut harness);
    typed(&mut harness, "needle");

    assert_eq!(count(&harness), "3/3");
    assert_eq!(lit(&harness).len(), 1, "{}", harness.last_frame());
}

#[test]
fn find_opens_from_a_filled_or_locked_composer_and_leaves_the_draft() {
    let mut harness = searchable();
    for ch in "hello".chars() {
        harness.key(Key::Char(ch));
    }
    open(&mut harness);
    typed(&mut harness, "x");
    key(&mut harness, Key::Esc);
    assert_eq!(draft(&harness), "hello");

    harness.key(Key::Enter);
    harness.frame();
    assert!(awaiting(harness.model.agent.borrow().state()).is_some());
    open(&mut harness);
    assert_eq!(owner(&harness), Keys::Transcript);
}

#[test]
fn a_key_that_opens_or_closes_find_is_typed_nowhere() {
    let mut harness = searchable();
    bind(&mut harness, "transcript.find", "s");

    key(&mut harness, Key::Function(3));
    assert_eq!(owner(&harness), Keys::Composer);
    key(&mut harness, Key::Char('s'));
    assert_eq!(query_row(&harness), "Find:");
    assert_eq!(draft(&harness), "");
    // In the query it is a letter like any other.
    key(&mut harness, Key::Char('s'));
    assert_eq!(query_row(&harness).split("  ").next(), Some("Find: s"));
    key(&mut harness, Key::Enter);
    assert_eq!(draft(&harness), "");
    assert!(harness.commands().is_empty());
}

#[test]
fn in_scrollback_mode_the_action_does_nothing_and_its_key_is_not_swallowed() {
    let mut harness = with_answer(DisplayMode::Scrollback, 20, "answer");

    key(&mut harness, Key::Function(3));
    assert_eq!(owner(&harness), Keys::Composer);

    bind(&mut harness, "transcript.find", "s");
    key(&mut harness, Key::Char('s'));
    assert_eq!(owner(&harness), Keys::Composer);
    assert_eq!(draft(&harness), "s");
}

#[test]
fn a_resize_keeps_the_query_and_the_current_match() {
    let mut harness = searchable();
    open(&mut harness);
    typed(&mut harness, "needle");
    ctrl(&mut harness, 'p');

    harness.model.terminal.as_mut().unwrap().width = 40;
    harness.model.terminal.as_mut().unwrap().screen_height = Some(30);
    harness.frame();
    harness.tick();
    harness.frame();

    assert_eq!(count(&harness), "2/3");
    assert_eq!(current(&harness), "line 20 needle");
}

#[test]
fn twenty_columns_do_not_overlap() {
    let mut harness = searchable();
    harness.model.terminal.as_mut().unwrap().width = 20;
    harness.frame();
    open(&mut harness);

    let row = |frame: &str| {
        let row = frame.lines().find(|row| row.contains("no matches"));
        row.unwrap_or_else(|| panic!("{frame}")).to_string()
    };
    let long = typed(&mut harness, "abcdefghijklmnop");

    let row = row(&long);
    assert!(row.trim_end().ends_with(" no matches"), "{row:?}");
    assert!(row.contains("p "), "the cursor's end shows: {row:?}");
}

#[test]
fn a_terminal_with_no_row_for_the_transcript_opens_nothing() {
    let mut harness = with_answer(DisplayMode::Fullscreen, 3, &haystack());

    let frame = open(&mut harness);

    assert_eq!(owner(&harness), Keys::Composer, "{frame}");
}

#[test]
fn a_height_of_four_shows_the_query_alone() {
    let mut harness = with_answer(DisplayMode::Fullscreen, 4, &haystack());

    open(&mut harness);
    typed(&mut harness, "needle");

    assert!(finding(&harness));
    assert_eq!(count(&harness), "3/3", "{}", harness.last_frame());
    ctrl(&mut harness, 'p');
    assert_eq!(count(&harness), "2/3");
}

#[test]
fn a_match_the_window_cuts_off_is_not_counted() {
    let path = format!("{}/needle.rs", "d".repeat(40));
    let item = Item::Tool(ToolItem::fixture(
        "read",
        format!(r#"{{"path":"{path}"}}"#),
        ToolItemStatus::Running,
        None,
    ));
    let mut harness = searchable();
    harness.model.update_published(|session| {
        session
            .turns_mut_for_test()
            .push(assistant_turn_with_items(TurnStatus::Streaming, vec![item]));
    });
    harness.model.terminal.as_mut().unwrap().width = 40;
    harness.frame();
    open(&mut harness);

    typed(&mut harness, "needle");

    assert_eq!(count(&harness), "3/3", "{}", harness.last_frame());
}

#[test]
fn a_terminal_that_shrinks_keeps_find() {
    let mut harness = searchable();
    open(&mut harness);
    typed(&mut harness, "needle");

    harness.model.terminal.as_mut().unwrap().screen_height = Some(5);
    harness.frame();
    ctrl(&mut harness, 'p');

    assert_eq!(count(&harness), "2/3");
}

#[test]
fn the_composers_cursor_returns_when_find_closes() {
    let mut harness = searchable();
    harness.frame();
    let reversed = |harness: &UiHarness| {
        let terminal = harness.model.terminal.as_ref().unwrap();
        let buffer = terminal.buffer.as_ref().unwrap();
        buffer
            .content
            .iter()
            .filter(|cell| cell.modifier.contains(Modifier::REVERSED))
            .count()
    };
    let before = reversed(&harness);
    assert_eq!(before, 1, "{}", harness.last_frame());

    open(&mut harness);
    key(&mut harness, Key::Esc);

    assert_eq!(reversed(&harness), before, "{}", harness.last_frame());
}

#[test]
fn a_press_on_the_query_row_does_nothing() {
    let mut harness = searchable();
    open(&mut harness);
    typed(&mut harness, "needle");
    let row = row_of(&harness.last_frame(), "Find: ");

    mouse(&mut harness, LEFT, 3, row);
    harness.frame();

    assert_eq!(owner(&harness), Keys::Transcript);
    assert_eq!(count(&harness), "3/3");
}

#[test]
fn nothing_found_yet_reads_searching() {
    let text = "filler line\n".repeat(4000);
    let mut harness = with_answer(DisplayMode::Fullscreen, 20, &text);
    open(&mut harness);

    deliver(&mut harness, Event::Paste("needle".to_string()));
    harness.tick();
    harness.frame();

    assert_eq!(count(&harness), "searching…");
}

#[test]
fn find_keys_do_nothing_in_select_mode() {
    let mut harness = searchable();
    harness.model.update_published(|session| {
        session
            .turns_mut_for_test()
            .push(tool_turn("hidden output"));
    });
    harness.frame();
    pressed(&mut harness, Key::Char(' '), KeyModifiers::CONTROL);
    assert_eq!(owner(&harness), Keys::Transcript);

    open(&mut harness);
    ctrl(&mut harness, 'o');

    let frame = harness.last_frame();
    assert!(!frame.contains("Find: "), "{frame}");
    assert_eq!(
        harness
            .model
            .ui
            .borrow()
            .select(miso_ui_store::ui::verbosity),
        miso_core::view_state::Verbosity::Normal
    );
}

#[test]
fn a_newer_match_below_the_view_is_brought_into_it() {
    let mut harness = fullscreen(20);
    let mut root = Session::new();
    for text in [
        "needle".to_string(),
        numbered("filler", 30),
        "needle".to_string(),
        numbered("filler", 30),
    ] {
        root.turns_mut_for_test()
            .push(assistant_turn(&text, TurnStatus::Finalized));
    }
    harness.root(root);
    harness.frame();
    open(&mut harness);
    typed(&mut harness, "needle");
    ctrl(&mut harness, 'p');
    assert_eq!(count(&harness), "1/2");

    ctrl(&mut harness, 'n');

    assert_eq!(count(&harness), "2/2");
    assert_eq!(current(&harness), "needle");
    // Moved no further than it takes: the match is on the view's last row.
    let frame = harness.last_frame();
    let last = row_of(&frame, "Find: ") - 1;
    assert!(
        frame.lines().nth(last).unwrap().contains("needle"),
        "{frame}"
    );
}

#[test]
fn a_step_to_a_match_in_view_does_not_move_the_view() {
    let text = format!("needle one\nneedle two\n{}", numbered("filler", 40));
    let mut harness = with_answer(DisplayMode::Fullscreen, 20, &text);
    open(&mut harness);
    typed(&mut harness, "needle");
    ctrl(&mut harness, 'p');
    let top = harness.last_frame().lines().next().unwrap().to_string();

    ctrl(&mut harness, 'n');

    assert_eq!(count(&harness), "2/2");
    assert_eq!(harness.last_frame().lines().next().unwrap(), top);
}
