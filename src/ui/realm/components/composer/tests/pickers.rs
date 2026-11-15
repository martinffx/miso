use super::*;

#[test]
fn typing_slash_from_empty_opens_command_picker() {
    let mut composer = Composer::new();

    assert_eq!(
        composer.on(&key(Key::Char('/'))),
        Some(UiMsg::OpenPicker(PickerKind::Commands))
    );
    assert!(composer_text(&composer).is_empty());
}

#[test]
fn typing_slash_inside_text_remains_normal_input() {
    let mut composer = Composer::new();
    composer.on(&key(Key::Char('a')));

    assert_eq!(
        composer.on(&key(Key::Char('/'))),
        Some(UiMsg::ComposerChanged(1))
    );
    assert_eq!(composer_text(&composer), "a/");
}

#[test]
fn typing_at_from_empty_opens_file_picker_and_inserts_at() {
    let mut composer = Composer::new();

    assert_eq!(
        composer.on(&key(Key::Char('@'))),
        Some(UiMsg::OpenPicker(PickerKind::Files))
    );
    assert_eq!(composer_text(&composer), "@");
}

#[test]
fn typing_at_after_space_opens_file_picker_and_inserts_at() {
    let mut composer = Composer::new();
    for ch in "hello ".chars() {
        composer.on(&key(Key::Char(ch)));
    }

    assert_eq!(
        composer.on(&key(Key::Char('@'))),
        Some(UiMsg::OpenPicker(PickerKind::Files))
    );
    assert_eq!(composer_text(&composer), "hello @");
}

#[test]
fn typing_at_after_newline_opens_file_picker_and_inserts_at() {
    let mut composer = Composer::new();
    composer.on(&key(Key::Char('h')));
    composer.on(&key_with_modifiers(Key::Enter, KeyModifiers::SHIFT));

    assert_eq!(
        composer.on(&key(Key::Char('@'))),
        Some(UiMsg::OpenPicker(PickerKind::Files))
    );
    assert_eq!(composer_text(&composer), "h\n@");
}

#[test]
fn typing_at_after_multiline_space_opens_file_picker_and_inserts_at() {
    let mut composer = Composer::new();
    composer.on(&key(Key::Char('h')));
    composer.on(&key_with_modifiers(Key::Enter, KeyModifiers::SHIFT));
    composer.on(&key(Key::Char(' ')));

    assert_eq!(
        composer.on(&key(Key::Char('@'))),
        Some(UiMsg::OpenPicker(PickerKind::Files))
    );
    assert_eq!(composer_text(&composer), "h\n @");
}

#[test]
fn typing_at_after_word_deletion_opens_file_picker() {
    let mut composer = Composer::new();
    for ch in "hello world".chars() {
        composer.on(&key(Key::Char(ch)));
    }
    composer.on(&ctrl_key(Key::Char('w')));

    assert_eq!(
        composer.on(&key(Key::Char('@'))),
        Some(UiMsg::OpenPicker(PickerKind::Files))
    );
    assert_eq!(composer_text(&composer), "hello @");
}

#[test]
fn typing_at_after_word_forward_navigation_opens_file_picker() {
    let mut composer = Composer::new();
    for ch in "hello world".chars() {
        composer.on(&key(Key::Char(ch)));
    }
    composer.on(&ctrl_key(Key::Char('a')));
    composer.on(&alt_key(Key::Char('f')));

    assert_eq!(
        composer.on(&key(Key::Char('@'))),
        Some(UiMsg::OpenPicker(PickerKind::Files))
    );
    assert_eq!(composer_text(&composer), "hello @world");
}

#[test]
fn typing_at_after_vertical_navigation_opens_file_picker() {
    let mut composer = Composer::new();
    for ch in "top ".chars() {
        composer.on(&key(Key::Char(ch)));
    }
    composer.on(&key_with_modifiers(Key::Enter, KeyModifiers::SHIFT));
    for ch in "word".chars() {
        composer.on(&key(Key::Char(ch)));
    }
    composer.on(&key(Key::Up));

    assert_eq!(
        composer.on(&key(Key::Char('@'))),
        Some(UiMsg::OpenPicker(PickerKind::Files))
    );
    assert_eq!(composer_text(&composer), "top @\nword");
}

#[test]
fn rejected_vertical_move_preserves_file_reference_trigger_position() {
    let mut composer = Composer::new();
    for ch in "top \nword".chars() {
        composer.on(&key(Key::Char(ch)));
    }
    composer.on(&ctrl_key(Key::Char('a')));
    composer.on(&key(Key::Down));
    composer.on(&key(Key::Down));

    assert_eq!(
        composer.on(&key(Key::Char('@'))),
        Some(UiMsg::OpenPicker(PickerKind::Files))
    );

    let _ = composer.perform(Cmd::Custom(COMPOSER_CMD_FILE_PICKER_ACTIVE));
    assert_eq!(
        composer.on(&key(Key::Backspace)),
        Some(UiMsg::FilePickerBackspace {
            line_count: 2,
            trigger_removed: true,
            query_changed: false,
        })
    );
}

#[test]
fn backward_word_hint_skips_trailing_whitespace() {
    assert_eq!(move_cursor_by_word("one two ", 8, false), 4);
}

#[test]
fn typing_at_inside_token_remains_normal_input() {
    let mut composer = Composer::new();
    composer.on(&key(Key::Char('a')));

    assert_eq!(
        composer.on(&key(Key::Char('@'))),
        Some(UiMsg::ComposerChanged(1))
    );
    assert_eq!(composer_text(&composer), "a@");
}

#[test]
fn typing_email_address_does_not_open_file_picker() {
    let mut composer = Composer::new();
    for ch in "name".chars() {
        composer.on(&key(Key::Char(ch)));
    }

    assert_eq!(
        composer.on(&key(Key::Char('@'))),
        Some(UiMsg::ComposerChanged(1))
    );
    for ch in "example.com".chars() {
        composer.on(&key(Key::Char(ch)));
    }

    assert_eq!(composer_text(&composer), "name@example.com");
}

#[test]
fn modified_enter_still_inserts_newline_instead_of_selecting_file() {
    let mut composer = Composer::new();
    composer.on(&key(Key::Char('@')));
    let _ = composer.perform(Cmd::Custom(COMPOSER_CMD_FILE_PICKER_ACTIVE));

    assert_eq!(
        composer.on(&key_with_modifiers(Key::Enter, KeyModifiers::SHIFT)),
        Some(UiMsg::ComposerChanged(2))
    );
    assert_eq!(composer_text(&composer), "@\n");
}

#[test]
fn typing_slash_at_start_position_opens_command_picker() {
    let mut composer = Composer::new();
    composer.on(&key(Key::Char('a')));
    composer.on(&ctrl_key(Key::Char('a')));

    assert_eq!(
        composer.on(&key(Key::Char('/'))),
        Some(UiMsg::OpenPicker(PickerKind::Commands))
    );
    assert_eq!(composer_text(&composer), "a");
}

#[test]
fn typing_slash_after_left_arrow_to_column_zero_opens_command_picker() {
    let mut composer = Composer::new();
    composer.on(&key(Key::Char('a')));
    composer.on(&key(Key::Left));

    assert_eq!(
        composer.on(&key(Key::Char('/'))),
        Some(UiMsg::OpenPicker(PickerKind::Commands))
    );
    assert_eq!(composer_text(&composer), "a");
}

#[test]
fn typing_slash_after_home_then_delete_still_opens_command_picker() {
    let mut composer = Composer::new();
    for ch in "ab".chars() {
        composer.on(&key(Key::Char(ch)));
    }
    composer.on(&key(Key::Home));
    composer.on(&key(Key::Delete));

    assert_eq!(
        composer.on(&key(Key::Char('/'))),
        Some(UiMsg::OpenPicker(PickerKind::Commands))
    );
    assert_eq!(composer_text(&composer), "b");
}

#[test]
fn typing_question_mark_from_empty_opens_help() {
    let mut composer = Composer::new();

    assert_eq!(
        composer.on(&key(Key::Char('?'))),
        Some(UiMsg::OpenPicker(PickerKind::Help))
    );
    assert!(composer_text(&composer).is_empty());
}

#[test]
fn typing_question_mark_in_ordinary_text_remains_normal_input() {
    let mut composer = Composer::new();
    composer.on(&key(Key::Char('a')));

    assert_eq!(
        composer.on(&key(Key::Char('?'))),
        Some(UiMsg::ComposerChanged(1))
    );
    assert_eq!(composer_text(&composer), "a?");
}

#[test]
fn active_picker_consumes_filter_and_navigation_keys() {
    let mut composer = Composer::new();
    let _ = composer.perform(Cmd::Custom(COMPOSER_CMD_PICKER_ACTIVE));

    assert_eq!(
        composer.on(&key(Key::Char('m'))),
        Some(UiMsg::PickerAppend('m'))
    );
    assert_eq!(composer.on(&key(Key::Down)), Some(UiMsg::PickerMoveNext));
    assert_eq!(composer.on(&key(Key::Up)), Some(UiMsg::PickerMovePrevious));
    assert_eq!(
        composer.on(&key(Key::Backspace)),
        Some(UiMsg::PickerBackspace)
    );
    assert_eq!(composer.on(&key(Key::Enter)), Some(UiMsg::PickerSelect));
    assert_eq!(composer.on(&key(Key::Esc)), Some(UiMsg::PickerClose));
    assert_eq!(composer.on(&key(Key::BackTab)), None);
    assert!(composer_text(&composer).is_empty());
}

#[test]
fn active_file_picker_keeps_query_characters_in_composer_text() {
    let mut composer = Composer::new();
    composer.on(&key(Key::Char('@')));
    let _ = composer.perform(Cmd::Custom(COMPOSER_CMD_FILE_PICKER_ACTIVE));

    assert_eq!(
        composer.on(&key(Key::Char('s'))),
        Some(UiMsg::FilePickerAppend {
            ch: 's',
            line_count: 1
        })
    );
    assert_eq!(
        composer.on(&key(Key::Char('r'))),
        Some(UiMsg::FilePickerAppend {
            ch: 'r',
            line_count: 1
        })
    );

    assert_eq!(composer_text(&composer), "@sr");
}

#[test]
fn active_file_picker_paste_keeps_sanitized_query_in_composer_text() {
    let mut composer = Composer::new();
    composer.on(&key(Key::Char('@')));
    let _ = composer.perform(Cmd::Custom(COMPOSER_CMD_FILE_PICKER_ACTIVE));

    assert_eq!(
        composer.on(&Event::Paste("tests\u{1b}[31m main".to_string())),
        Some(UiMsg::FilePickerPaste {
            text: "tests main".to_string(),
            line_count: 1,
        })
    );
    assert_eq!(composer_text(&composer), "@tests main");
}

#[test]
fn file_reference_replacement_spans_multi_word_query() {
    let mut composer = Composer::new();
    for ch in "@tests main".chars() {
        composer.on(&key(Key::Char(ch)));
    }

    composer.attr(
        Attribute::Custom(COMPOSER_FILE_REFERENCE_REPLACEMENT_ATTR),
        AttrValue::String("tests/main.rs".to_string()),
    );

    assert_eq!(composer_text(&composer), "@tests/main.rs ");
}

#[test]
fn file_reference_replacement_quotes_unquoted_path_terminators() {
    let mut composer = Composer::new();
    composer.on(&key(Key::Char('@')));

    composer.attr(
        Attribute::Custom(COMPOSER_FILE_REFERENCE_REPLACEMENT_ATTR),
        AttrValue::String("report,final.rs".to_string()),
    );

    assert_eq!(composer_text(&composer), "@\"report,final.rs\" ");
}

#[test]
fn active_file_picker_backspace_updates_composer_text() {
    let mut composer = Composer::new();
    composer.on(&key(Key::Char('@')));
    let _ = composer.perform(Cmd::Custom(COMPOSER_CMD_FILE_PICKER_ACTIVE));
    composer.on(&key(Key::Char('s')));

    assert_eq!(
        composer.on(&key(Key::Backspace)),
        Some(UiMsg::FilePickerBackspace {
            line_count: 1,
            trigger_removed: false,
            query_changed: true,
        })
    );

    assert_eq!(composer_text(&composer), "@");
}

#[test]
fn active_picker_treats_ctrl_c_as_close_only() {
    let mut composer = Composer::new();
    let _ = composer.perform(Cmd::Custom(COMPOSER_CMD_PICKER_ACTIVE));

    assert_eq!(
        composer.on(&ctrl_key(Key::Char('c'))),
        Some(UiMsg::PickerClose)
    );
}

#[test]
fn theme_change_preserves_slash_picker_start_detection() {
    let mut composer = Composer::new();
    composer.on(&key(Key::Char('a')));
    composer.on(&ctrl_key(Key::Char('a')));

    composer.attr(
        Attribute::Custom(COMPOSER_THEME_ATTR),
        AttrValue::String("catppuccin".to_string()),
    );

    assert_eq!(
        composer.on(&key(Key::Char('/'))),
        Some(UiMsg::OpenPicker(PickerKind::Commands))
    );
    assert_eq!(composer_text(&composer), "a");
}
