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
    assert_eq!(rig.sent(), None);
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
fn an_early_digit_moves_the_highlight_and_restarts_the_wait() {
    let mut rig = Rig::new();
    rig.draw();
    rig.press(Key::Char('2'));
    assert!(highlighted(&rig.draw()).starts_with("❯ 2."));
    advance(&rig.now, HELD_KEY_DWELL / 2);
    rig.press(Key::Enter);
    advance(&rig.now, HELD_KEY_DWELL / 2);
    rig.press(Key::Enter);
    assert_eq!(rig.sent(), None);
    rig.wait();
    rig.press(Key::Enter);
    assert_eq!(rig.sent(), Some(approve(BuildContext::Clear, "")));
}

#[test]
fn typing_never_waits() {
    let mut rig = Rig::new();
    rig.draw();
    rig.press(Key::Char('3'));
    rig.type_text("now");
    assert!(shows(&rig.draw(), "now"));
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
fn a_paste_on_revise_is_text_and_is_ignored_on_approve() {
    let mut rig = Rig::ready();
    rig.paste("ignored");
    rig.press(Key::Char('3'));
    rig.paste("first\r\nsecond");
    rig.wait();
    rig.press(Key::Enter);
    assert_eq!(rig.sent(), Some(revise("first\nsecond")));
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
