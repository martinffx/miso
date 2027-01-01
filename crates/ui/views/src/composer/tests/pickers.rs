use super::*;

/// Whether the UI Store has the Command Picker asked for.
fn command_picker_requested(composer: &Composer) -> bool {
    composer.ui.borrow().select(picker_open) == Some(PickerKind::Commands)
}

/// Whether the UI Store has the File Reference picker asked for.
fn file_picker_requested(composer: &Composer) -> bool {
    composer.ui.borrow().select(picker_open) == Some(PickerKind::Files)
}

/// The keys the Composer forwarded to the Picker and the Picker has not handled.
fn forwarded(composer: &Composer) -> Vec<PickerKey> {
    composer.ui.borrow().select(picker_keys)
}

#[test]
fn typing_slash_from_empty_types_it_and_asks_for_the_command_picker() {
    let mut composer = Composer::detached();

    assert_eq!(composer.on(&key(Key::Char('/'))), None);

    assert!(command_picker_requested(&composer));
    assert_in_step(&composer);
    assert_eq!(composer_text(&composer), "/");
    assert_eq!(composer.store.borrow().cursor(), 1);
}

#[test]
fn typing_slash_inside_text_remains_normal_input() {
    let mut composer = Composer::detached();
    composer.on(&key(Key::Char('a')));

    assert_eq!(composer.on(&key(Key::Char('/'))), None);
    assert_in_step(&composer);
    assert_eq!(composer_lines(&composer).len(), 1);
    assert_eq!(composer_text(&composer), "a/");
}

#[test]
fn typing_at_from_empty_opens_file_picker_and_inserts_at() {
    let mut composer = Composer::detached();

    assert_eq!(composer.on(&key(Key::Char('@'))), None);
    assert!(file_picker_requested(&composer));
    assert_eq!(composer_text(&composer), "@");
}

#[test]
fn typing_at_after_space_opens_file_picker_and_inserts_at() {
    let mut composer = Composer::detached();
    for ch in "hello ".chars() {
        composer.on(&key(Key::Char(ch)));
    }

    assert_eq!(composer.on(&key(Key::Char('@'))), None);
    assert!(file_picker_requested(&composer));
    assert_eq!(composer_text(&composer), "hello @");
}

#[test]
fn typing_at_after_newline_opens_file_picker_and_inserts_at() {
    let mut composer = Composer::detached();
    composer.on(&key(Key::Char('h')));
    composer.on(&key_with_modifiers(Key::Enter, KeyModifiers::SHIFT));

    assert_eq!(composer.on(&key(Key::Char('@'))), None);
    assert!(file_picker_requested(&composer));
    assert_eq!(composer_text(&composer), "h\n@");
}

#[test]
fn typing_at_after_multiline_space_opens_file_picker_and_inserts_at() {
    let mut composer = Composer::detached();
    composer.on(&key(Key::Char('h')));
    composer.on(&key_with_modifiers(Key::Enter, KeyModifiers::SHIFT));
    composer.on(&key(Key::Char(' ')));

    assert_eq!(composer.on(&key(Key::Char('@'))), None);
    assert!(file_picker_requested(&composer));
    assert_eq!(composer_text(&composer), "h\n @");
}

#[test]
fn typing_at_after_word_deletion_opens_file_picker() {
    let mut composer = Composer::detached();
    for ch in "hello world".chars() {
        composer.on(&key(Key::Char(ch)));
    }
    composer.on(&ctrl_key(Key::Char('w')));

    assert_eq!(composer.on(&key(Key::Char('@'))), None);
    assert!(file_picker_requested(&composer));
    assert_eq!(composer_text(&composer), "hello @");
}

#[test]
fn typing_at_after_word_forward_navigation_opens_file_picker() {
    let mut composer = Composer::detached();
    for ch in "hello world".chars() {
        composer.on(&key(Key::Char(ch)));
    }
    composer.on(&ctrl_key(Key::Char('a')));
    composer.on(&alt_key(Key::Char('f')));

    assert_eq!(composer.on(&key(Key::Char('@'))), None);
    assert!(file_picker_requested(&composer));
    assert_eq!(composer_text(&composer), "hello @world");
}

#[test]
fn typing_at_after_vertical_navigation_opens_file_picker() {
    let mut composer = Composer::detached();
    for ch in "top ".chars() {
        composer.on(&key(Key::Char(ch)));
    }
    composer.on(&key_with_modifiers(Key::Enter, KeyModifiers::SHIFT));
    for ch in "word".chars() {
        composer.on(&key(Key::Char(ch)));
    }
    composer.on(&key(Key::Up));

    assert_eq!(composer.on(&key(Key::Char('@'))), None);
    assert!(file_picker_requested(&composer));
    assert_eq!(composer_text(&composer), "top @\nword");
}

#[test]
fn rejected_vertical_move_preserves_file_reference_trigger_position() {
    let mut composer = Composer::detached();
    for ch in "top \nword".chars() {
        composer.on(&key(Key::Char(ch)));
    }
    composer.on(&ctrl_key(Key::Char('a')));
    composer.on(&key(Key::Down));
    composer.on(&key(Key::Down));

    assert_eq!(composer.on(&key(Key::Char('@'))), None);
    assert!(file_picker_requested(&composer));

    assert_eq!(composer.on(&key(Key::Backspace)), None);
    assert_eq!(composer_lines(&composer).len(), 2);
    assert_eq!(composer_text(&composer), "top \nword");
}

#[test]
fn typing_at_inside_token_remains_normal_input() {
    let mut composer = Composer::detached();
    composer.on(&key(Key::Char('a')));

    assert_eq!(composer.on(&key(Key::Char('@'))), None);
    assert_in_step(&composer);
    assert_eq!(composer_lines(&composer).len(), 1);
    assert_eq!(composer_text(&composer), "a@");
}

#[test]
fn typing_email_address_does_not_open_file_picker() {
    let mut composer = Composer::detached();
    for ch in "name".chars() {
        composer.on(&key(Key::Char(ch)));
    }

    assert_eq!(composer.on(&key(Key::Char('@'))), None);
    assert_in_step(&composer);
    assert_eq!(composer_lines(&composer).len(), 1);
    for ch in "example.com".chars() {
        composer.on(&key(Key::Char(ch)));
    }

    assert_eq!(composer_text(&composer), "name@example.com");
}

#[test]
fn modified_enter_still_inserts_newline_instead_of_selecting_file() {
    let mut composer = composer_with_file_picker();

    assert_eq!(
        composer.on(&key_with_modifiers(Key::Enter, KeyModifiers::SHIFT)),
        None
    );
    assert_in_step(&composer);
    assert_eq!(composer_lines(&composer).len(), 2);
    assert_eq!(composer_text(&composer), "@\n");
    assert!(forwarded(&composer).is_empty());
}

#[test]
fn typing_slash_at_start_position_opens_command_picker() {
    let mut composer = Composer::detached();
    composer.on(&key(Key::Char('a')));
    composer.on(&ctrl_key(Key::Char('a')));

    assert_eq!(composer.on(&key(Key::Char('/'))), None);
    assert!(command_picker_requested(&composer));
    assert_in_step(&composer);
    assert_eq!(composer_text(&composer), "/a");
}

#[test]
fn typing_slash_after_left_arrow_to_column_zero_opens_command_picker() {
    let mut composer = Composer::detached();
    composer.on(&key(Key::Char('a')));
    composer.on(&key(Key::Left));

    assert_eq!(composer.on(&key(Key::Char('/'))), None);
    assert!(command_picker_requested(&composer));
    assert_in_step(&composer);
    assert_eq!(composer_text(&composer), "/a");
}

#[test]
fn typing_slash_after_home_then_delete_still_opens_command_picker() {
    let mut composer = Composer::detached();
    for ch in "ab".chars() {
        composer.on(&key(Key::Char(ch)));
    }
    composer.on(&key(Key::Home));
    composer.on(&key(Key::Delete));

    assert_eq!(composer.on(&key(Key::Char('/'))), None);
    assert!(command_picker_requested(&composer));
    assert_in_step(&composer);
    assert_eq!(composer_text(&composer), "/b");
}

#[test]
fn typing_question_mark_from_empty_opens_help() {
    let mut composer = Composer::detached();

    assert_eq!(composer.on(&key(Key::Char('?'))), None);
    assert_eq!(
        composer.ui.borrow().select(picker_open),
        Some(PickerKind::Help)
    );
    assert!(composer_text(&composer).is_empty());
}

#[test]
fn typing_question_mark_in_ordinary_text_remains_normal_input() {
    let mut composer = Composer::detached();
    composer.on(&key(Key::Char('a')));

    assert_eq!(composer.on(&key(Key::Char('?'))), None);
    assert_in_step(&composer);
    assert_eq!(composer_lines(&composer).len(), 1);
    assert_eq!(composer_text(&composer), "a?");
}

#[test]
fn a_modal_picker_has_the_keys_so_the_composer_drops_them() {
    let mut composer = composer_beside_modal();
    remember(&composer, "earlier");

    for event in [
        key(Key::Char('m')),
        key(Key::Down),
        key(Key::Up),
        key(Key::Backspace),
        key(Key::Enter),
        key(Key::Esc),
        key(Key::BackTab),
        ctrl_key(Key::Char('c')),
    ] {
        assert_eq!(composer.on(&event), None, "{event:?}");
    }
    assert_eq!(
        draft(&composer),
        "",
        "history is not recalled behind a picker"
    );
    assert!(composer_text(&composer).is_empty());
    assert!(forwarded(&composer).is_empty());
}

/// A Composer beside an open File Reference picker: `@` was typed and the Picker is asked for.
fn composer_with_file_picker() -> Composer {
    let mut composer = Composer::detached();
    composer.on(&key(Key::Char('@')));
    assert!(file_picker_requested(&composer));
    composer
}

#[test]
fn the_file_picker_leaves_typing_backspace_and_paste_to_the_composer() {
    let mut composer = composer_with_file_picker();

    assert_eq!(composer.on(&key(Key::Char('s'))), None);
    assert_eq!(composer.on(&key(Key::Char('r'))), None);
    assert_in_step(&composer);
    assert_eq!(composer_lines(&composer).len(), 1);
    assert_eq!(composer_text(&composer), "@sr");
    assert_eq!(composer.store.borrow().cursor(), 3);

    assert_eq!(composer.on(&key(Key::Backspace)), None);
    assert_eq!(composer_text(&composer), "@s");

    assert_eq!(
        composer.on(&Event::Paste("tests\u{1b}[31m main".to_string())),
        None
    );
    assert_in_step(&composer);
    assert_eq!(composer_lines(&composer).len(), 1);
    assert_eq!(composer_text(&composer), "@stests main");
    assert!(forwarded(&composer).is_empty(), "edits are not forwarded");
}

#[test]
fn the_file_picker_gets_its_navigation_keys_through_the_ui_store() {
    let mut composer = Composer::detached();
    remember(&composer, "earlier");
    composer.on(&key(Key::Char('@')));

    for (event, forward) in [
        (key(Key::Down), PickerKey::Next),
        (ctrl_key(Key::Char('n')), PickerKey::Next),
        (key(Key::Up), PickerKey::Previous),
        (ctrl_key(Key::Char('p')), PickerKey::Previous),
        (key(Key::Enter), PickerKey::Select),
        (key(Key::Esc), PickerKey::Close),
        (ctrl_key(Key::Char('c')), PickerKey::Close),
    ] {
        assert_eq!(composer.on(&event), None, "{event:?}");
        assert_eq!(forwarded(&composer).last(), Some(&forward), "{event:?}");
    }
    assert_eq!(forwarded(&composer).len(), 7);
    assert_eq!(composer_text(&composer), "@", "no key but typing edits");
    assert_eq!(
        draft(&composer),
        "@",
        "history is not recalled behind the picker"
    );
}

#[test]
fn the_file_picker_ignores_other_keys() {
    let mut composer = composer_with_file_picker();

    for event in [key(Key::Left), key(Key::Home), ctrl_key(Key::Char('a'))] {
        assert_eq!(composer.on(&event), None, "{event:?}");
    }

    assert_eq!(composer_text(&composer), "@");
    assert_eq!(composer.store.borrow().cursor(), 1);
    assert!(forwarded(&composer).is_empty());
}

#[test]
fn tab_completes_and_shift_tab_goes_back_in_either_composer_picker() {
    for mut composer in [composer_with_command_picker(), composer_with_file_picker()] {
        let before = composer_text(&composer);
        for (event, forward) in [
            (key(Key::Tab), PickerKey::Complete),
            (key(Key::BackTab), PickerKey::Previous),
            (
                key_with_modifiers(Key::BackTab, KeyModifiers::SHIFT),
                PickerKey::Previous,
            ),
            (
                key_with_modifiers(Key::Tab, KeyModifiers::SHIFT),
                PickerKey::Previous,
            ),
        ] {
            assert_eq!(composer.on(&event), None, "{event:?}");
            assert_eq!(forwarded(&composer).last(), Some(&forward), "{event:?}");
        }
        for event in [
            key_with_modifiers(Key::Tab, KeyModifiers::CONTROL),
            key_with_modifiers(Key::Tab, KeyModifiers::ALT),
            key_with_modifiers(Key::BackTab, KeyModifiers::CONTROL),
        ] {
            assert_eq!(composer.on(&event), None, "{event:?}");
        }
        assert_eq!(forwarded(&composer).len(), 4);
        assert_eq!(composer_text(&composer), before);
    }
}

#[test]
fn theme_change_preserves_slash_picker_start_detection() {
    let mut composer = Composer::detached();
    composer.on(&key(Key::Char('a')));
    composer.on(&ctrl_key(Key::Char('a')));

    composer
        .ui
        .borrow_mut()
        .dispatch(UiAction::Theme(ThemeName::Catppuccin));
    render_composer_buffer(&mut composer, 20, 3);

    assert_eq!(composer.on(&key(Key::Char('/'))), None);
    assert!(command_picker_requested(&composer));
    assert_in_step(&composer);
    assert_eq!(composer_text(&composer), "/a");
}

/// A Composer beside an open Command Picker: `/` was typed and the Picker is asked for.
fn composer_with_command_picker() -> Composer {
    let mut composer = Composer::detached();
    composer.on(&key(Key::Char('/')));
    assert!(command_picker_requested(&composer));
    composer
}

#[test]
fn the_command_picker_leaves_typing_and_backspace_to_the_composer() {
    let mut composer = composer_with_command_picker();

    assert_eq!(composer.on(&key(Key::Char('m'))), None);
    assert_eq!(composer.on(&key(Key::Char('o'))), None);
    assert_in_step(&composer);
    assert_eq!(composer_text(&composer), "/mo");
    assert_eq!(composer.store.borrow().cursor(), 3);

    assert_eq!(composer.on(&key(Key::Backspace)), None);
    assert_in_step(&composer);
    assert_eq!(composer_text(&composer), "/m");
    assert!(forwarded(&composer).is_empty(), "edits are not forwarded");
}

#[test]
fn the_command_picker_gets_its_navigation_keys_through_the_ui_store() {
    let mut composer = Composer::detached();
    remember(&composer, "earlier");
    composer.on(&key(Key::Char('/')));

    for (event, forward) in [
        (key(Key::Down), PickerKey::Next),
        (ctrl_key(Key::Char('n')), PickerKey::Next),
        (key(Key::Up), PickerKey::Previous),
        (ctrl_key(Key::Char('p')), PickerKey::Previous),
        (key(Key::Enter), PickerKey::Select),
        (key(Key::Esc), PickerKey::Close),
        (ctrl_key(Key::Char('c')), PickerKey::Close),
    ] {
        assert_eq!(composer.on(&event), None, "{event:?}");
        assert_eq!(forwarded(&composer).last(), Some(&forward), "{event:?}");
    }
    assert_eq!(forwarded(&composer).len(), 7);
    assert_eq!(composer_text(&composer), "/", "no key but typing edits");
    assert_eq!(
        draft(&composer),
        "/",
        "history is not recalled behind the picker"
    );
}

#[test]
fn the_command_picker_ignores_other_keys_paste_and_modified_enter() {
    let mut composer = composer_with_command_picker();

    for event in [
        key(Key::Left),
        key(Key::Home),
        ctrl_key(Key::Char('a')),
        key_with_modifiers(Key::Enter, KeyModifiers::SHIFT),
        Event::Paste("model".to_string()),
    ] {
        assert_eq!(composer.on(&event), None, "{event:?}");
    }

    assert_eq!(composer_text(&composer), "/");
    assert_eq!(composer.store.borrow().cursor(), 1);
    assert!(forwarded(&composer).is_empty());
}

#[test]
fn a_slash_with_a_picker_closed_again_is_ordinary_text() {
    let mut composer = composer_with_command_picker();
    composer.ui.borrow_mut().dispatch(UiAction::ClosePicker);

    composer.on(&key(Key::Char('x')));
    assert_eq!(composer_text(&composer), "/x");
    composer.on(&key(Key::Char('/')));
    assert_eq!(composer_text(&composer), "/x/");
    assert!(!command_picker_requested(&composer));
}
