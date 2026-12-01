use super::*;

/// Whether the UI Store has the Command Picker asked for.
fn command_picker_requested(composer: &Composer) -> bool {
    composer.ui.borrow().select(picker_open) == Some(PickerKind::Commands)
}

/// The keys the Composer forwarded to the Picker and the Picker has not handled.
fn forwarded(composer: &Composer) -> Vec<PickerKey> {
    composer.ui.borrow().select(picker_requests).keys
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

    assert_eq!(
        composer.on(&key(Key::Char('@'))),
        Some(UiMsg::OpenPicker(PickerKind::Files))
    );
    assert_eq!(composer_text(&composer), "@");
}

#[test]
fn typing_at_after_space_opens_file_picker_and_inserts_at() {
    let mut composer = Composer::detached();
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
    let mut composer = Composer::detached();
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
    let mut composer = Composer::detached();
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
    let mut composer = Composer::detached();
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
    let mut composer = Composer::detached();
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
    let mut composer = Composer::detached();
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
    let (mut composer, route) = composer_with_route();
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

    route.set(PickerRoute::Files);
    assert_eq!(
        composer.on(&key(Key::Backspace)),
        Some(UiMsg::FilePickerBackspace {
            trigger_removed: true,
            query_changed: false,
        })
    );
    assert_eq!(composer_lines(&composer).len(), 2);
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
    let (mut composer, route) = composer_with_route();
    composer.on(&key(Key::Char('@')));
    route.set(PickerRoute::Files);

    assert_eq!(
        composer.on(&key_with_modifiers(Key::Enter, KeyModifiers::SHIFT)),
        None
    );
    assert_in_step(&composer);
    assert_eq!(composer_lines(&composer).len(), 2);
    assert_eq!(composer_text(&composer), "@\n");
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

    assert_eq!(
        composer.on(&key(Key::Char('?'))),
        Some(UiMsg::OpenPicker(PickerKind::Help))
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
fn active_picker_consumes_filter_and_navigation_keys() {
    let (mut composer, route) = composer_with_route();
    remember(&composer, "earlier");
    route.set(PickerRoute::Open);

    assert_eq!(
        composer.on(&key(Key::Char('m'))),
        Some(UiMsg::PickerAppend('m'))
    );
    assert_eq!(composer.on(&key(Key::Down)), Some(UiMsg::PickerMoveNext));
    assert_eq!(composer.on(&key(Key::Up)), Some(UiMsg::PickerMovePrevious));
    assert_eq!(
        draft(&composer),
        "",
        "history is not recalled behind a picker"
    );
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
    let (mut composer, route) = composer_with_route();
    composer.on(&key(Key::Char('@')));
    route.set(PickerRoute::Files);

    assert_eq!(
        composer.on(&key(Key::Char('s'))),
        Some(UiMsg::FilePickerAppend { ch: 's' })
    );
    assert_eq!(composer_lines(&composer).len(), 1);
    assert_eq!(
        composer.on(&key(Key::Char('r'))),
        Some(UiMsg::FilePickerAppend { ch: 'r' })
    );
    assert_eq!(composer_lines(&composer).len(), 1);

    assert_eq!(composer_text(&composer), "@sr");
}

#[test]
fn active_file_picker_paste_keeps_sanitized_query_in_composer_text() {
    let (mut composer, route) = composer_with_route();
    composer.on(&key(Key::Char('@')));
    route.set(PickerRoute::Files);

    assert_eq!(
        composer.on(&Event::Paste("tests\u{1b}[31m main".to_string())),
        Some(UiMsg::FilePickerPaste {
            text: "tests main".to_string()
        })
    );
    assert_eq!(composer_lines(&composer).len(), 1);
    assert_eq!(composer_text(&composer), "@tests main");
}

#[test]
fn file_reference_replacement_spans_multi_word_query() {
    let mut composer = Composer::detached();
    for ch in "@tests main".chars() {
        composer.on(&key(Key::Char(ch)));
    }

    composer.insert_file_reference("tests/main.rs");

    assert_eq!(composer_text(&composer), "@tests/main.rs ");
}

#[test]
fn file_reference_replacement_quotes_unquoted_path_terminators() {
    let mut composer = Composer::detached();
    composer.on(&key(Key::Char('@')));

    composer.insert_file_reference("report,final.rs");

    assert_eq!(composer_text(&composer), "@\"report,final.rs\" ");
}

#[test]
fn active_file_picker_backspace_updates_composer_text() {
    let (mut composer, route) = composer_with_route();
    composer.on(&key(Key::Char('@')));
    route.set(PickerRoute::Files);
    composer.on(&key(Key::Char('s')));

    assert_eq!(
        composer.on(&key(Key::Backspace)),
        Some(UiMsg::FilePickerBackspace {
            trigger_removed: false,
            query_changed: true,
        })
    );
    assert_eq!(composer_lines(&composer).len(), 1);

    assert_eq!(composer_text(&composer), "@");
}

#[test]
fn active_picker_treats_ctrl_c_as_close_only() {
    let (mut composer, route) = composer_with_route();
    route.set(PickerRoute::Open);

    assert_eq!(
        composer.on(&ctrl_key(Key::Char('c'))),
        Some(UiMsg::PickerClose)
    );
}

#[test]
fn theme_change_preserves_slash_picker_start_detection() {
    let mut composer = Composer::detached();
    composer.on(&key(Key::Char('a')));
    composer.on(&ctrl_key(Key::Char('a')));

    composer
        .ui
        .borrow_mut()
        .dispatch(UiAction::Theme(Box::new(ActiveTheme::named("catppuccin"))));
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
        key(Key::BackTab),
        key(Key::Tab),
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
