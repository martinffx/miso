use super::*;

fn type_two_lines(composer: &mut Composer) {
    for ch in "top".chars() {
        composer.on(&key(Key::Char(ch)));
    }
    composer.on(&key_with_modifiers(Key::Enter, KeyModifiers::SHIFT));
    for ch in "word".chars() {
        composer.on(&key(Key::Char(ch)));
    }
}

#[test]
fn up_on_a_single_line_draft_asks_for_an_older_entry() {
    let mut composer = Composer::new();
    for ch in "hello".chars() {
        composer.on(&key(Key::Char(ch)));
    }

    assert_eq!(composer.on(&key(Key::Up)), Some(UiMsg::HistoryOlder));
    assert_eq!(composer_text(&composer), "hello");
    assert_eq!(
        composer.on(&ctrl_key(Key::Char('p'))),
        Some(UiMsg::HistoryOlder)
    );
}

#[test]
fn up_in_a_multi_line_draft_moves_before_asking_for_an_older_entry() {
    let mut composer = Composer::new();
    type_two_lines(&mut composer);

    assert_eq!(composer.on(&key(Key::Up)), Some(UiMsg::ComposerChanged(2)));
    composer.on(&key(Key::Char('X')));
    assert_eq!(
        composer_text(&composer),
        "topX\nword",
        "Up moved to line one"
    );
    assert_eq!(composer.on(&key(Key::Up)), Some(UiMsg::HistoryOlder));
}

#[test]
fn a_word_jump_across_a_blank_line_leaves_the_cursor_unknown_so_up_never_recalls() {
    let mut composer = Composer::new();
    for text in ["abc", "", "def"] {
        for ch in text.chars() {
            composer.on(&key(Key::Char(ch)));
        }
        if text != "def" {
            composer.on(&key_with_modifiers(Key::Enter, KeyModifiers::SHIFT));
        }
    }
    composer.on(&alt_key(Key::Char('b')));
    composer.on(&alt_key(Key::Char('b')));

    assert_ne!(composer.on(&key(Key::Up)), Some(UiMsg::HistoryOlder));
    assert_ne!(
        composer.on(&key(Key::Down)),
        Some(UiMsg::HistoryNewer {
            agents_shortcut: true
        })
    );
}

#[test]
fn down_in_a_multi_line_draft_moves_before_asking_for_a_newer_entry() {
    let mut composer = Composer::new();
    type_two_lines(&mut composer);
    composer.on(&key(Key::Up));

    assert_eq!(
        composer.on(&key(Key::Down)),
        Some(UiMsg::ComposerChanged(2))
    );
    composer.on(&key(Key::Char('X')));
    assert_eq!(
        composer_text(&composer),
        "top\nworXd",
        "Down moved to line two"
    );
    assert_eq!(
        composer.on(&key(Key::Down)),
        Some(UiMsg::HistoryNewer {
            agents_shortcut: true
        })
    );
}

#[test]
fn history_still_works_after_a_delete_word_that_deleted_nothing() {
    for delete_word in [
        ctrl_key(Key::Char('w')),
        key_with_modifiers(Key::Backspace, KeyModifiers::ALT),
    ] {
        let mut composer = Composer::new();
        type_two_lines(&mut composer);
        composer.on(&key(Key::Up));
        composer.on(&ctrl_key(Key::Char('a')));

        composer.on(&delete_word);

        assert_eq!(composer_text(&composer), "top\nword", "nothing to delete");
        assert_eq!(composer.on(&key(Key::Up)), Some(UiMsg::HistoryOlder));
    }
}

#[test]
fn modified_arrows_do_not_ask_for_history() {
    let mut composer = Composer::new();

    for modifiers in [
        KeyModifiers::SHIFT,
        KeyModifiers::ALT,
        KeyModifiers::CONTROL,
    ] {
        for code in [Key::Up, Key::Down] {
            assert_ne!(
                composer.on(&key_with_modifiers(code, modifiers)),
                Some(UiMsg::HistoryOlder)
            );
            assert!(!matches!(
                composer.on(&key_with_modifiers(code, modifiers)),
                Some(UiMsg::HistoryNewer { .. })
            ));
        }
    }
}

#[test]
fn only_plain_down_carries_the_agents_shortcut() {
    let mut composer = Composer::new();

    assert_eq!(
        composer.on(&key(Key::Down)),
        Some(UiMsg::HistoryNewer {
            agents_shortcut: true
        })
    );
    assert_eq!(
        composer.on(&ctrl_key(Key::Char('n'))),
        Some(UiMsg::HistoryNewer {
            agents_shortcut: false
        })
    );
}

#[test]
fn history_intents_are_not_sent_by_the_note_editor_or_a_locked_composer() {
    let mut notes = Composer::note_editor(default_theme());
    notes.on(&key(Key::Char('x')));
    assert_ne!(notes.on(&key(Key::Up)), Some(UiMsg::HistoryOlder));
    assert!(!matches!(
        notes.on(&key(Key::Down)),
        Some(UiMsg::HistoryNewer { .. })
    ));

    let mut locked = Composer::new();
    locked.attr(
        Attribute::Custom(COMPOSER_LOCKED_ATTR),
        AttrValue::Flag(true),
    );
    assert_eq!(locked.on(&key(Key::Up)), None);
    assert_eq!(locked.on(&key(Key::Down)), None);
}
