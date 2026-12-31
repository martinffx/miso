use super::*;
use miso_core::input_limits::{INPUT_LIMIT_ERROR, MAX_USER_INPUT_CHARS};

const TEXTS: [&str; 3] = ["", "   ", "use x"];

#[test]
fn enter_and_digits_approve_in_the_context_of_their_choice_with_the_typed_note() {
    for text in TEXTS {
        for (row, key, context) in [
            (0, Key::Enter, BuildContext::Keep),
            (1, Key::Enter, BuildContext::Clear),
            (0, Key::Char('1'), BuildContext::Keep),
            (0, Key::Char('2'), BuildContext::Clear),
            (1, Key::Char('1'), BuildContext::Keep),
            (1, Key::Char('2'), BuildContext::Clear),
        ] {
            // With text typed, a digit is text: see the test below.
            if text == "use x" && key != Key::Enter {
                continue;
            }
            let mut rig = Rig::typed_then_on(text, row);
            rig.press(key);
            assert_eq!(
                rig.sent(),
                Some(approve(context, text)),
                "{text:?} {row} {key:?}"
            );
        }
    }
}

#[test]
fn enter_on_revise_sends_the_text_and_nothing_when_blank() {
    for text in TEXTS {
        let mut rig = Rig::typed_then_on(text, 2);
        rig.press(Key::Enter);
        assert_eq!(
            rig.sent(),
            (text == "use x").then(|| revise(text)),
            "{text:?}"
        );
    }
}

#[test]
fn shift_tab_on_any_choice_keeps_the_context_and_needs_text() {
    for text in TEXTS {
        for row in 0..3 {
            let mut rig = Rig::typed_then_on(text, row);
            rig.shift_tab();
            assert_eq!(
                rig.sent(),
                (text == "use x").then(|| approve(BuildContext::Keep, text)),
                "{text:?} {row}"
            );
        }
    }
}

#[test]
fn three_highlights_revise_and_sends_nothing() {
    for text in TEXTS {
        for row in 0..2 {
            let mut rig = Rig::typed_then_on(text, row);
            rig.press(Key::Char('3'));
            assert!(highlighted(&rig.draw()).starts_with("❯ 3."));
            assert_eq!(rig.sent(), None);
        }
    }
}

#[test]
fn with_text_typed_a_digit_or_a_paste_on_approve_goes_into_the_text() {
    for row in 0..2 {
        // With no text typed, `1`, `2` and `3` are the choices; every other digit is text.
        for (text, digit) in [
            ("use x", '1'),
            ("use x", '2'),
            ("use x", '9'),
            ("use x", '0'),
            ("use x", '4'),
            ("", '0'),
            ("", '4'),
        ] {
            let mut rig = Rig::typed_then_on(text, row);
            rig.press(Key::Char(digit));
            assert!(highlighted(&rig.draw()).starts_with("❯ 3."));
            rig.wait();
            assert_eq!(rig.sent(), None);
            rig.press(Key::Enter);
            assert_eq!(rig.sent(), Some(revise(&format!("{text}{digit}"))));
        }
        let mut rig = Rig::typed_then_on("use x", row);
        rig.paste(" and y");
        assert!(highlighted(&rig.draw()).starts_with("❯ 3."));
        rig.wait();
        rig.press(Key::Enter);
        assert_eq!(rig.sent(), Some(revise("use x and y")));
    }
}

#[test]
fn three_highlights_revise_before_the_wait_is_over() {
    let mut rig = Rig::new();
    rig.draw();
    rig.press(Key::Char('3'));
    assert!(highlighted(&rig.draw()).starts_with("❯ 3."));
    rig.type_text("x");
    rig.press(Key::Enter);
    assert_eq!(rig.sent(), None);
    rig.wait();
    rig.press(Key::Enter);
    assert_eq!(rig.sent(), Some(revise("x")));
}

#[test]
fn typing_on_approve_writes_a_revise() {
    for row in 0..2 {
        for waited in [false, true] {
            let mut rig = Rig::new();
            rig.draw();
            if row == 1 {
                rig.press(Key::Down);
            }
            if waited {
                rig.wait();
            }
            rig.type_text("step 2 is wrong");
            assert_eq!(rig.sent(), None, "{row} {waited}");
            rig.wait();
            rig.press(Key::Enter);
            assert_eq!(
                rig.sent(),
                Some(revise("step 2 is wrong")),
                "{row} {waited}"
            );
        }
    }
}

#[test]
fn the_end_of_a_message_typed_ahead_lands_in_the_text_and_sends_nothing() {
    const GAP: Duration = Duration::from_millis(100);
    for (tail, text) in [
        ("s good", "s good"),
        ("fix step 2 too", "fix step 2 too"),
        ("3 more steps", " more steps"),
        ("1 more", " more"),
        (" 1 2 3 done", " 1 2 3 done"),
    ] {
        let mut rig = Rig::new();
        rig.draw();
        for ch in tail.chars() {
            advance(&rig.now, GAP);
            rig.press(Key::Char(ch));
        }
        advance(&rig.now, GAP);
        rig.press(Key::Enter);
        assert_eq!(rig.sent(), None, "{tail:?}");
        let screen = rig.draw();
        assert!(shows(&screen, text.trim()), "{tail:?}: {screen:#?}");
        rig.wait();
        rig.press(Key::Enter);
        assert_eq!(rig.sent(), Some(revise(text)), "{tail:?}");
    }
}

#[test]
fn every_editing_key_on_approve_returns_to_the_text() {
    for row in 0..2 {
        for (code, modifiers) in [
            (Key::Backspace, KeyModifiers::NONE),
            (Key::Delete, KeyModifiers::NONE),
            (Key::Left, KeyModifiers::NONE),
            (Key::Right, KeyModifiers::NONE),
            (Key::Enter, KeyModifiers::SHIFT),
            (Key::Char('w'), KeyModifiers::CONTROL),
            (Key::Char('u'), KeyModifiers::CONTROL),
            (Key::Char('a'), KeyModifiers::CONTROL),
        ] {
            let mut rig = Rig::typed_then_on("use x", row);
            rig.press_with(code, modifiers);
            let screen = rig.draw();
            assert!(highlighted(&screen).starts_with("❯ 3."), "{row} {code:?}");
            rig.wait();
            rig.press(Key::Enter);
            let sent = rig.sent();
            assert!(
                matches!(sent, None | Some(PlanDecision::Revise(_))),
                "{row} {code:?}: {sent:?}"
            );
        }
    }
}

#[test]
fn emptying_the_text_from_approve_sends_nothing() {
    for row in 0..2 {
        let mut rig = Rig::typed_then_on("use x", row);
        for _ in 0..6 {
            rig.press(Key::Backspace);
        }
        rig.press(Key::Enter);
        assert_eq!(rig.sent(), None, "{row}");
        assert!(!shows(&rig.draw(), "use"), "{row}");
    }
}

#[test]
fn keys_that_edit_nothing_leave_the_highlight_and_restart_the_wait() {
    for (code, modifiers) in [
        (Key::Char('x'), KeyModifiers::CONTROL),
        (Key::Function(5), KeyModifiers::NONE),
    ] {
        for answer in [Key::Enter, Key::Char('1'), Key::Char('2')] {
            let mut rig = Rig::ready();
            rig.press_with(code, modifiers);
            rig.press(answer);
            assert_eq!(rig.sent(), None, "{code:?} {answer:?}");
            assert!(highlighted(&rig.draw()).starts_with("❯ 1."), "{code:?}");
            rig.wait();
            rig.press(Key::Enter);
            assert_eq!(rig.sent(), Some(approve(BuildContext::Keep, "")));
        }
    }
}

#[test]
fn up_and_down_move_through_the_rows_of_the_text_first() {
    let mut rig = Rig::ready();
    rig.press(Key::Down);
    rig.press(Key::Down);
    rig.paste("one\ntwo");
    rig.press(Key::Up);
    rig.type_text("x");
    rig.press(Key::Down);
    rig.type_text("y");
    rig.press(Key::Down);
    assert!(highlighted(&rig.draw()).starts_with("❯ 3."));
    rig.wait();
    rig.press(Key::Enter);
    assert_eq!(rig.sent(), Some(revise("onex\ntwoy")));
}

/// Leaving typed text starts the wait, however long the review has been up.
#[test]
fn a_held_up_and_enter_cannot_approve_typed_text() {
    let mut rig = Rig::typed_then_on("use x", 2);
    for gap in test_support::held_key() {
        advance(&rig.now, gap);
        rig.press(Key::Up);
    }
    rig.press(Key::Enter);
    assert_eq!(rig.sent(), None);
    rig.wait();
    rig.press(Key::Enter);
    assert_eq!(rig.sent(), Some(approve(BuildContext::Keep, "use x")));
}

#[test]
fn up_fix_a_word_and_enter_sends_a_revise() {
    let mut rig = Rig::typed_then_on("use x", 2);
    rig.press(Key::Up);
    rig.press(Key::Enter);
    assert_eq!(rig.sent(), None, "leaving the text starts the wait");
    rig.wait();
    rig.type_text("more");
    rig.press(Key::Enter);
    assert_eq!(rig.sent(), Some(revise("use xmore")));
}

#[test]
fn every_digit_is_text_on_revise_even_when_blank() {
    for text in ["", "   "] {
        let mut rig = Rig::typed_then_on(text, 2);
        rig.type_text("1234567890");
        rig.wait();
        assert_eq!(rig.sent(), None);
        rig.press(Key::Enter);
        assert_eq!(rig.sent(), Some(revise("1234567890")));
    }
}

#[test]
fn esc_and_ctrl_c_dismiss_with_any_text_on_any_choice() {
    for text in TEXTS {
        for row in 0..3 {
            for (key, modifiers) in [
                (Key::Esc, KeyModifiers::NONE),
                (Key::Char('c'), KeyModifiers::CONTROL),
            ] {
                let mut rig = Rig::typed_then_on(text, row);
                rig.press_with(key, modifiers);
                assert_eq!(rig.sent(), Some(PlanDecision::Dismiss));
            }
        }
    }
}

#[test]
fn keys_before_the_first_draw_do_nothing() {
    let mut rig = Rig::new();
    rig.view.on(&Event::Keyboard(KeyEvent {
        code: Key::Esc,
        modifiers: KeyModifiers::NONE,
    }));
    rig.view.on(&Event::Paste("early".into()));
    assert_eq!(rig.sent(), None);
    assert!(!shows(&rig.draw(), "early"));
}

/// A key down since before the review opened: a first repeat after 500 ms, then every 33 ms.
#[test]
fn a_held_key_cannot_approve() {
    for (code, modifiers) in [
        (Key::Enter, KeyModifiers::NONE),
        (Key::Char('1'), KeyModifiers::NONE),
        (Key::Char('2'), KeyModifiers::NONE),
        (Key::BackTab, KeyModifiers::SHIFT),
    ] {
        let mut rig = if code == Key::BackTab {
            let mut rig = Rig::typed_then_on("use x", 0);
            // A Refresh: the new review starts its own wait, with the text kept.
            rig.replace(PATH, "# Again");
            rig
        } else {
            Rig::new()
        };
        rig.draw();
        for gap in test_support::held_key() {
            advance(&rig.now, gap);
            rig.press_with(code, modifiers);
        }
        assert_eq!(rig.sent(), None, "{code:?}");
        rig.wait();
        rig.press_with(code, modifiers);
        assert!(rig.sent().is_some(), "{code:?}");
    }
}

#[test]
fn an_early_one_or_two_only_restarts_the_wait() {
    for digit in ['1', '2'] {
        let mut rig = Rig::new();
        rig.draw();
        advance(&rig.now, HELD_KEY_DWELL / 2);
        rig.press(Key::Char(digit));
        assert!(highlighted(&rig.draw()).starts_with("❯ 1."), "{digit}");
        advance(&rig.now, HELD_KEY_DWELL / 2);
        rig.press(Key::Enter);
        assert_eq!(rig.sent(), None, "{digit}");
        rig.wait();
        rig.press(Key::Enter);
        assert_eq!(rig.sent(), Some(approve(BuildContext::Keep, "")));
    }
}

#[test]
fn an_early_paste_restarts_the_wait() {
    let mut rig = Rig::new();
    rig.draw();
    advance(&rig.now, HELD_KEY_DWELL / 2);
    rig.paste("x");
    advance(&rig.now, HELD_KEY_DWELL / 2 + Duration::from_millis(1));
    rig.press(Key::Enter);
    assert_eq!(rig.sent(), None);
    rig.wait();
    rig.press(Key::Enter);
    assert_eq!(rig.sent(), Some(revise("x")));
}

#[test]
fn typing_never_waits() {
    let mut rig = Rig::new();
    rig.draw();
    rig.press(Key::Down);
    rig.press(Key::Down);
    rig.type_text("now");
    assert!(shows(&rig.draw(), "now"));

    let mut rig = Rig::new();
    rig.draw();
    rig.type_text("from approve");
    assert!(shows(&rig.draw(), "from approve"));
}

/// The wait is on the review as the user sees it, not as its draw began.
#[test]
fn the_wait_starts_once_the_plan_has_been_drawn() {
    let mut rig = Rig::new();
    // A clock that runs on each time it is read during a draw, as a slow render makes it.
    let drawing = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let clock: Clock = {
        let (now, drawing) = (rig.now.clone(), drawing.clone());
        Arc::new(move || {
            let mut now = now.lock().unwrap();
            if drawing.load(std::sync::atomic::Ordering::SeqCst) {
                *now += HELD_KEY_DWELL;
            }
            *now
        })
    };
    rig.view = PlanReviewView::new(rig.agent.clone(), rig.ui.clone(), clock, "vi".into());
    rig.draw();
    // Only a replacement is compared with the plan before it, which reads the clock.
    rig.replace(PATH, "# Again");
    drawing.store(true, std::sync::atomic::Ordering::SeqCst);
    rig.draw();
    drawing.store(false, std::sync::atomic::Ordering::SeqCst);
    rig.press(Key::Enter);
    assert_eq!(rig.sent(), None);
}

#[test]
fn a_replacement_review_waits_again() {
    let mut rig = Rig::ready();
    rig.replace(PATH, "# Again");
    rig.draw();
    rig.press(Key::Enter);
    assert_eq!(rig.sent(), None);
    rig.wait();
    rig.press(Key::Enter);
    assert_eq!(rig.sent(), Some(approve(BuildContext::Keep, "")));
}

#[test]
fn losing_the_keys_restarts_the_wait() {
    let mut rig = Rig::ready();
    rig.view.attr(Attribute::Focus, AttrValue::Flag(false));
    rig.draw();
    rig.press(Key::Enter);
    assert_eq!(rig.sent(), None);
}

#[test]
fn a_paste_is_text_on_every_choice() {
    for row in 0..3 {
        let mut rig = Rig::typed_then_on("", row);
        rig.paste("first\r\nsecond\n");
        assert_eq!(rig.sent(), None, "{row}");
        rig.wait();
        rig.press(Key::Enter);
        assert_eq!(rig.sent(), Some(revise("first\nsecond")), "{row}");
    }
}

#[test]
fn text_past_the_limit_is_refused_whole_and_says_so() {
    let mut rig = Rig::ready();
    rig.press(Key::Char('3'));
    let full = "a".repeat(MAX_USER_INPUT_CHARS - 1);
    rig.paste(&full);
    rig.paste("bc");
    assert!(shows(&rig.draw(), INPUT_LIMIT_ERROR));
    rig.type_text("d");
    assert!(!shows(&rig.draw(), INPUT_LIMIT_ERROR));
    rig.type_text("e");
    assert!(shows(&rig.draw(), INPUT_LIMIT_ERROR));
    rig.wait();
    rig.press(Key::Enter);
    assert_eq!(rig.sent(), Some(revise(&format!("{full}d"))));
}
