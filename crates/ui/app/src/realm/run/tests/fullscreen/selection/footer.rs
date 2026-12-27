//! A drag stays in the band where it began.

use super::*;

fn marked(harness: &UiHarness, (column, row): Cell) -> bool {
    let buffer = harness
        .model
        .terminal
        .as_ref()
        .unwrap()
        .buffer
        .as_ref()
        .unwrap();
    buffer[(column, u16::try_from(row).unwrap())]
        .modifier
        .contains(Modifier::REVERSED)
}

#[test]
fn a_drag_copies_the_draft_through_the_agent_rows_in_either_direction() {
    for reverse in [false, true] {
        let (mut harness, clipboard) = with_clipboard(viewing_a_child(DisplayMode::Fullscreen));
        for ch in "draft界".chars() {
            harness.key(Key::Char(ch));
        }
        let frame = harness.frame();
        let start = at(&harness, "draft界");
        let end = after(&harness, "Reviewer");
        let rows: Vec<_> = frame.lines().collect();
        let mut expected = vec!["draft界"];
        expected.extend(rows[start.1 + 1..end.1].iter().map(|line| line.trim_end()));
        let (before, _) = rows[end.1].split_once("Reviewer").unwrap();
        expected.push(&rows[end.1][..before.len() + "Reviewer".len()]);
        let expected = expected.join("\n");
        assert!(expected.contains("─"), "{expected}");
        assert!(expected.contains("mode"), "{expected}");
        assert!(expected.contains("\n\n"), "{expected}");
        let (from, to) = if reverse { (end, start) } else { (start, end) };
        press(&mut harness, from);
        drag(&mut harness, to);
        let held = harness.frame();
        assert!(marked(&harness, start), "{held}");
        assert!(marked(&harness, at(&harness, "code mode")), "{held}");
        assert!(marked(&harness, at(&harness, "Reviewer")), "{held}");
        assert_eq!(held, harness.frame());
        assert!(clipboard.copied().is_empty());
        release(&mut harness, to);
        assert_eq!(clipboard.copied(), [expected], "{frame}");
        assert!(settle(&mut harness).contains(COPIED));
    }
}

#[test]
fn live_draft_updates_leave_the_highlight_and_copy_on_the_pressed_text() {
    let (mut harness, clipboard) = selectable();
    harness.model.composer_store.borrow_mut().edit("initial", 0);
    harness.frame();
    let start = at(&harness, "initial");
    let end = after(&harness, "initial");
    press(&mut harness, start);
    harness.model.composer_store.borrow_mut().edit("changed", 0);
    harness.frame();
    drag(&mut harness, end);
    let held = harness.frame();
    assert!(held.contains("initial"), "{held}");
    assert!(marked(&harness, start));
    release(&mut harness, end);
    assert_eq!(clipboard.copied(), ["initial"]);
    assert!(settle(&mut harness).contains("changed"));
}

#[test]
fn footer_copy_waits_for_its_result_and_keeps_the_highlight_on_failure() {
    let (mut harness, clipboard) = selectable();
    harness.model.composer_store.borrow_mut().edit("draft", 0);
    harness.frame();
    clipboard.0.borrow_mut().held = true;
    for word in ["code", "draft"] {
        select(&mut harness, word, word);
        let end = after(&harness, word);
        release(&mut harness, end);
    }
    let start = at(&harness, "draft");
    clipboard.answer(0, Ok(()));
    settle(&mut harness);
    assert!(marked(&harness, start));
    clipboard.answer(1, Err("boom"));
    let failed = settle(&mut harness);
    assert!(failed.contains("Copy failed: boom"), "{failed}");
    assert!(marked(&harness, start));
    select(&mut harness, "Copy failed", "boom");
    let end = after(&harness, "boom");
    release(&mut harness, end);
    assert_eq!(clipboard.copied(), ["code", "draft", "Copy failed: boom"]);
}

#[test]
fn dragging_to_the_final_cell_includes_the_last_character() {
    let (mut harness, clipboard) = selectable();
    let frame = harness.last_frame();
    let row = row_of(&frame, "─");
    let divider = frame.lines().nth(row).unwrap();
    let last = u16::try_from(divider.width() - 1).unwrap();
    assert!(divider.ends_with('─'), "{frame}");
    for (from, to) in [(0, last), (last, 0)] {
        press(&mut harness, (from, row));
        drag(&mut harness, (to, row));
        harness.frame();
        assert!(marked(&harness, (last, row)));
        release(&mut harness, (to, row));
        settle(&mut harness);
    }
    assert_eq!(clipboard.copied(), [divider, divider]);
}

#[test]
fn a_footer_drag_leaves_find_in_charge_of_the_transcript() {
    let (mut harness, clipboard) = selectable();
    harness.key(Key::Function(3));
    harness.frame();
    assert_eq!(harness.model.screen().keys, Keys::Transcript);
    select(&mut harness, "enter", "stays");
    let end = after(&harness, "stays");
    harness.key(Key::Esc);
    release(&mut harness, end);
    harness.frame();
    assert!(clipboard.copied().is_empty());
    assert_eq!(harness.model.screen().keys, Keys::Transcript);
    select(&mut harness, "enter", "stays");
    let end = after(&harness, "stays");
    release(&mut harness, end);
    assert_eq!(clipboard.copied(), ["enter stays"]);
    settle(&mut harness);
    assert_eq!(harness.model.screen().keys, Keys::Transcript);
}

#[test]
fn a_click_or_a_scrollback_drag_in_the_footer_copies_nothing() {
    let (mut harness, clipboard) = selectable();
    let start = at(&harness, "code mode");
    click(&mut harness, start);
    assert!(clipboard.copied().is_empty());

    let (mut harness, clipboard) = with_clipboard(viewing_a_child(DisplayMode::Scrollback));
    let idle = harness.last_frame();
    assert_eq!(select(&mut harness, "code", "mode"), idle);
    let end = after(&harness, "mode");
    release(&mut harness, end);
    assert!(clipboard.copied().is_empty());
}

#[test]
fn esc_ends_a_footer_drag_before_it_interrupts() {
    let (mut harness, clipboard) = working();
    select(&mut harness, "code", "mode");
    let end = after(&harness, "mode");
    harness.key(Key::Esc);
    release(&mut harness, end);
    assert!(clipboard.copied().is_empty());
    assert!(harness.commands().is_empty());
    harness.key(Key::Esc);
    assert!(cancels(&harness.commands()));
}

#[test]
fn dragging_up_past_the_composer_stops_at_its_top_divider() {
    let (mut harness, clipboard) = selectable();
    harness.model.composer_store.borrow_mut().edit("draft", 0);
    let frame = harness.frame();
    let start = after(&harness, "draft");
    let divider = frame.lines().nth(start.1 - 1).unwrap().trim_end();
    assert!(divider.starts_with('─'), "{frame}");
    let line = frame.lines().nth(start.1).unwrap().trim_end();
    press(&mut harness, start);
    drag(&mut harness, (0, 0));
    harness.frame();
    assert_eq!(highlighted(&harness), "");
    release(&mut harness, (0, 0));
    assert_eq!(clipboard.copied(), [format!("{divider}\n{line}")]);
    assert_eq!(position(&harness), Position::Latest);
}

#[test]
fn switching_agents_before_the_next_frame_discards_the_footer_drag() {
    let (mut harness, clipboard) = with_clipboard(viewing_a_child(DisplayMode::Fullscreen));
    select(&mut harness, "code", "mode");
    let end = after(&harness, "mode");
    harness
        .model
        .ui
        .borrow_mut()
        .dispatch(miso_ui_store::ui::UiAction::Inspect(None));
    release(&mut harness, end);
    assert!(clipboard.copied().is_empty());
}

#[test]
fn dragging_across_only_the_agent_gap_leaves_the_clipboard_alone() {
    let (mut harness, clipboard) = with_clipboard(viewing_a_child(DisplayMode::Fullscreen));
    let (_, row) = at(&harness, "○ main");
    let gap = row - 1;
    let frame = harness.last_frame();
    assert!(frame.lines().nth(gap).unwrap().trim().is_empty(), "{frame}");
    press(&mut harness, (0, gap));
    drag(&mut harness, (0, row));
    release(&mut harness, (0, row));
    assert!(clipboard.copied().is_empty());
}

#[test]
fn a_resize_discards_the_footer_drag() {
    let (mut harness, clipboard) = selectable();
    select(&mut harness, "code", "mode");
    let end = after(&harness, "mode");
    harness.model.terminal.as_mut().unwrap().width = 45;
    harness.frame();
    release(&mut harness, end);
    assert!(clipboard.copied().is_empty());
}

#[test]
fn a_fresh_press_in_either_band_takes_the_drag_from_the_other() {
    for (first, last) in [("line 38", "code mode"), ("code mode", "line 38")] {
        let (mut harness, clipboard) = selectable();
        select(&mut harness, first, first);
        select(&mut harness, last, last);
        let end = after(&harness, last);
        release(&mut harness, end);
        assert_eq!(clipboard.copied(), [last]);
    }
}

#[test]
fn a_new_drag_can_copy_the_picker_or_the_permissions_page() {
    let (mut harness, clipboard) = selectable();
    harness.open_picker(PickerKind::Help);
    harness.frame();
    select(&mut harness, "Help", "Help");
    let end = after(&harness, "Help");
    release(&mut harness, end);
    assert_eq!(clipboard.copied(), ["Help"]);

    let (mut harness, clipboard) = with_clipboard(long_root(40));
    harness.open_permissions();
    harness.frame();
    select(&mut harness, "Session rules", "Session rules");
    let end = after(&harness, "Session rules");
    release(&mut harness, end);
    assert_eq!(clipboard.copied(), ["Session rules"]);
}

#[test]
fn replacing_the_footer_discards_the_old_drag() {
    for open in [
        (|harness: &mut UiHarness| harness.open_picker(PickerKind::Help)) as fn(&mut UiHarness),
        |harness| harness.open_permissions(),
        |harness| {
            let root = harness.root.unwrap();
            harness.waiting(
                root,
                vec![simple_call(uuid::Uuid::new_v4(), "Approval test")],
            );
        },
    ] {
        let (mut harness, clipboard) = with_clipboard(long_root(8));
        select(&mut harness, "code", "mode");
        let end = after(&harness, "mode");
        open(&mut harness);
        harness.frame();
        release(&mut harness, end);
        assert!(clipboard.copied().is_empty());
    }
}
