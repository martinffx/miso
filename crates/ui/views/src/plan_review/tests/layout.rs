use super::*;

const WIDTHS: [u16; 4] = [20, 40, 80, 200];
const HEIGHTS: [u16; 3] = [6, 12, 50];
const HINT: &str = "shift+tab to approve with this feedback";

/// The screen's words on one line, so that wrapped text can be searched.
fn words(screen: &[String]) -> String {
    screen
        .iter()
        .flat_map(|row| row.split_whitespace())
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn the_review_reads_from_the_top_in_the_order_of_its_parts() {
    let mut rig = Rig::new();
    let screen = rig.screen(80, 30);
    assert_eq!(
        screen[0], "   # Plan",
        "one column is left for change marks"
    );
    let parts = [
        "step 1",
        "╌╌╌",
        "───",
        "Would you like to proceed?",
        "❯ 1. Approve",
        "  2. Approve and clear context",
        "  3. Revise",
        HINT,
        "more lines",
        "/tmp/plans/plan.md · esc to cancel",
    ];
    let rows: Vec<usize> = parts
        .iter()
        .map(|part| {
            screen
                .iter()
                .position(|row| row.contains(part))
                .unwrap_or_else(|| panic!("{part}: {screen:#?}"))
        })
        .collect();
    assert!(rows.is_sorted(), "{screen:#?}");
    assert_eq!(rows.last(), Some(&29));
    assert!(!shows(&screen, "· with this feedback"));
}

#[test]
fn every_way_of_scrolling_reaches_the_last_line_with_the_choices_on_screen() {
    type Scroll = fn(&mut Rig);
    let ways: [(Scroll, Scroll); 4] = [
        (
            |r| r.press_with(Key::Down, KeyModifiers::CONTROL),
            |r| r.press_with(Key::Up, KeyModifiers::CONTROL),
        ),
        (|r| r.press(Key::PageDown), |r| r.press(Key::PageUp)),
        (
            |r| r.wheel(MouseEventKind::ScrollDown),
            |r| r.wheel(MouseEventKind::ScrollUp),
        ),
        (|r| r.press(Key::End), |r| r.press(Key::Home)),
    ];
    for (down, up) in ways {
        let mut rig = Rig::ready();
        for _ in 0..100 {
            down(&mut rig);
        }
        let screen = rig.draw();
        assert!(shows(&screen, "The end"), "{screen:#?}");
        assert!(shows(&screen, "❯ 1. Approve"), "{screen:#?}");
        assert!(shows(&screen, "↑ ") && !shows(&screen, "↓ "), "{screen:#?}");
        for _ in 0..100 {
            up(&mut rig);
        }
        let screen = rig.draw();
        assert_eq!(screen[0], "   # Plan", "{screen:#?}");
        assert!(shows(&screen, "↓ ") && !shows(&screen, "↑ "), "{screen:#?}");
    }
}

#[test]
fn the_counts_add_up_to_the_hidden_lines() {
    let mut rig = Rig::ready();
    rig.press_with(Key::Down, KeyModifiers::CONTROL);
    let screen = rig.draw();
    let counts = screen
        .iter()
        .find(|row| row.contains("more lines"))
        .unwrap();
    // `# Plan`, a blank, 80 steps, a blank and `The end`; 10 rows show the plan at 80x20.
    assert_eq!(counts, "↑ 3 · ↓ 71 more lines");
}

#[test]
fn the_choices_and_hint_fit_every_size_and_the_plan_keeps_a_row() {
    for width in WIDTHS {
        for height in HEIGHTS {
            for text in ["", "add a test"] {
                let mut rig = Rig::typed_then_on(text, 0);
                let screen = rig.screen(width, height);
                let at = format!("{width}x{height} {text:?}: {screen:#?}");
                assert_eq!(screen[0], "   # Plan", "{at}");
                assert!(highlighted(&screen).starts_with("❯ 1. Approve"), "{at}");
                let all = words(&screen);
                if height > 6 {
                    assert!(all.contains("2. Approve and clear context"), "{at}");
                    assert!(all.contains(HINT), "{at}");
                    assert!(all.contains("esc to cancel"), "{at}");
                    let third = if text.is_empty() {
                        "3. Revise"
                    } else {
                        "3. add"
                    };
                    assert!(all.contains(third), "{at}");
                }
                let suffixes = all.matches("· with this feedback").count();
                if !text.is_empty() && (height > 6 || width >= 80) {
                    assert_eq!(suffixes, 2, "{at}");
                } else if text.is_empty() {
                    assert_eq!(suffixes, 0, "{at}");
                }
                assert_eq!(rig.buffer(width, height), rig.buffer(width, height), "{at}");
            }
        }
    }
}

#[test]
fn a_short_frame_keeps_the_highlighted_choice_in_view() {
    for width in WIDTHS {
        for height in [2, 4, 6] {
            let mut rig = Rig::typed_then_on("a long note that wraps at narrow widths", 0);
            for number in 1..=3 {
                let screen = rig.screen(width, height);
                let at = format!("{width}x{height}: {screen:#?}");
                assert_eq!(screen[0], "   # Plan", "{at}");
                if number < 3 {
                    assert!(
                        highlighted(&screen).starts_with(&format!("❯ {number}.")),
                        "{at}"
                    );
                } else {
                    assert!(shows(&screen, "widths"), "{at}");
                }
                rig.view.on(&Event::Keyboard(KeyEvent {
                    code: Key::Down,
                    modifiers: KeyModifiers::NONE,
                }));
            }
        }
    }
}

#[test]
fn text_taller_than_the_room_keeps_the_cursor_in_view() {
    let mut rig = Rig::ready();
    rig.press(Key::Char('3'));
    let long: String = (1..=300).map(|i| format!("word{i} ")).collect();
    rig.paste(&long);
    rig.type_text("LAST");
    let screen = rig.screen(40, 12);
    assert_eq!(screen[0], "   # Plan", "{screen:#?}");
    assert!(shows(&screen, "LAST"), "{screen:#?}");
    assert!(shows(&screen, "Approve"), "{screen:#?}");
    assert!(words(&screen).contains(HINT), "{screen:#?}");
}

#[test]
fn text_takes_at_most_a_third_of_the_frame_past_its_first_row() {
    let mut rig = Rig::ready();
    rig.press(Key::Down);
    rig.press(Key::Down);
    let long: String = (1..=300).map(|i| format!("word{i} ")).collect();
    rig.paste(&long);
    rig.type_text("LAST");
    let screen = rig.screen(80, 24);
    for choice in ["1. Approve", "2. Approve and clear context", "3. "] {
        assert!(shows(&screen, choice), "{screen:#?}");
    }
    assert!(shows(&screen, "LAST"), "{screen:#?}");
    let plan = screen.iter().position(|row| row.starts_with('╌')).unwrap();
    assert!(plan >= 5, "{plan}: {screen:#?}");
}

#[test]
fn up_moves_through_wrapped_rows_of_the_text() {
    let mut rig = Rig::ready();
    let size = (20, 20);
    rig.screen(size.0, size.1);
    let none = KeyModifiers::NONE;
    press_at(&mut rig, size, Key::Down, none);
    press_at(&mut rig, size, Key::Down, none);
    rig.view.on(&Event::Paste("aaaaaaaaaa bbbbbbbbbb".into()));
    rig.screen(size.0, size.1);
    press_at(&mut rig, size, Key::Up, none);
    press_at(&mut rig, size, Key::Char('x'), none);
    rig.wait();
    press_at(&mut rig, size, Key::Enter, none);
    assert_eq!(rig.sent(), Some(revise("aaaaaaaaaax bbbbbbbbbb")));
}

#[test]
fn a_long_path_shortens_to_its_name_and_then_takes_its_own_row() {
    let path = "/home/someone/.miso/plans/project/add-the-thing.md";
    let mut rig = Rig::with(path, "# Plan");
    let wide = rig.screen(100, 20);
    assert_eq!(
        wide[19],
        format!("ctrl+g to edit in vi · {path} · esc to cancel")
    );
    let narrow = rig.screen(60, 20);
    assert_eq!(
        narrow[19],
        "ctrl+g to edit in vi · add-the-thing.md · esc to cancel"
    );
    let narrower = rig.screen(40, 20);
    assert_eq!(
        narrower[18..],
        ["add-the-thing.md", "ctrl+g to edit in vi · esc to cancel"]
    );
    let narrowest = rig.screen(20, 20);
    assert_eq!(
        narrowest[17..],
        ["add-the-thing.md", "ctrl+g to edit in vi", "esc to cancel"]
    );
}

#[test]
fn a_path_with_sound_marks_wraps_before_it_cuts_how_to_leave() {
    let path = format!("plans/{}.md", "ｶﾞ".repeat(10));
    let screen = Rig::with(&path, "# Plan").screen(60, 20);
    assert!(screen[19].ends_with("esc to cancel"), "{screen:#?}");
}

#[test]
fn the_plan_and_path_show_hidden_characters_as_escapes_without_doubling_backslashes() {
    let mut rig = Rig::with(
        "/tmp/\x1b]path\u{200b}.md",
        "literal \\u{1b}\n\x1b]hidden task",
    );
    let screen = rig.draw();
    for text in [
        r"/tmp/\u{1B}]path\u{200B}.md",
        r"literal \u{1b}",
        r"\u{1B}]hidden task",
    ] {
        assert!(shows(&screen, text), "{screen:#?}");
    }
    assert!(!shows(&screen, r"\\u"), "{screen:#?}");
}

/// An accent after its letter draws with it: the path is escaped as one text, not by character.
#[test]
fn the_path_keeps_an_accent_on_its_letter() {
    let mut rig = Rig::with("/tmp/cafe\u{301}.md", "# Plan");
    let screen = rig.draw();
    assert!(shows(&screen, "cafe\u{301}.md"), "{screen:#?}");
}

#[test]
fn empty_areas_draw_without_a_panic() {
    let mut rig = Rig::new();
    for (width, height) in [(0, 0), (0, 5), (5, 0), (1, 1), (1, 9), (6, 3)] {
        rig.screen(width, height);
    }
}

/// A key as the app delivers it, in a frame of this size.
fn press_at(rig: &mut Rig, (width, height): (u16, u16), code: Key, modifiers: KeyModifiers) {
    rig.view.on(&Event::Keyboard(KeyEvent { code, modifiers }));
    rig.screen(width, height);
}

const DECIDING: [(Key, KeyModifiers); 4] = [
    (Key::Enter, KeyModifiers::NONE),
    (Key::Char('1'), KeyModifiers::NONE),
    (Key::Char('2'), KeyModifiers::NONE),
    (Key::BackTab, KeyModifiers::SHIFT),
];

#[test]
fn nothing_is_decided_while_no_choice_is_on_screen() {
    for size in [(80, 1), (5, 20), (1, 20)] {
        for (code, modifiers) in DECIDING {
            // A digit answers only while no text is typed.
            let text = if matches!(code, Key::Char(_)) {
                ""
            } else {
                "note"
            };
            let mut rig = Rig::typed_then_on(text, 0);
            rig.screen(size.0, size.1);
            rig.wait();
            press_at(&mut rig, size, code, modifiers);
            assert_eq!(rig.sent(), None, "{code:?} at {size:?}");

            rig.draw();
            press_at(&mut rig, (80, 20), code, modifiers);
            assert_eq!(rig.sent(), None, "{code:?} waits again after {size:?}");
            rig.wait();
            press_at(&mut rig, (80, 20), code, modifiers);
            assert!(rig.sent().is_some(), "{code:?} after {size:?}");
        }
        let mut rig = Rig::ready();
        rig.screen(size.0, size.1);
        press_at(&mut rig, size, Key::Esc, KeyModifiers::NONE);
        assert_eq!(rig.sent(), Some(PlanDecision::Dismiss), "{size:?}");
    }
}

#[test]
fn one_row_shows_the_plan() {
    assert_eq!(Rig::new().screen(80, 1), ["   # Plan"]);
}

#[test]
fn a_digit_cannot_approve_a_choice_that_is_off_screen() {
    let mut rig = Rig::ready();
    rig.screen(80, 2);
    press_at(&mut rig, (80, 2), Key::Char('2'), KeyModifiers::NONE);
    assert_eq!(rig.sent(), None);
    rig.wait();
    press_at(&mut rig, (80, 2), Key::Enter, KeyModifiers::NONE);
    assert_eq!(rig.sent(), Some(approve(BuildContext::Clear, "")));
}
