use super::*;

#[test]
fn control_a_and_e_move_to_line_boundaries() {
    let mut composer = Composer::detached();
    composer.on(&key(Key::Char('h')));
    composer.on(&key(Key::Char('i')));

    assert_eq!(composer.on(&ctrl_key(Key::Char('a'))), None);
    assert_in_step(&composer);
    assert_eq!(composer_lines(&composer).len(), 1);
    composer.on(&key(Key::Char('X')));
    assert_eq!(composer_text(&composer), "Xhi");

    assert_eq!(composer.on(&ctrl_key(Key::Char('e'))), None);
    assert_in_step(&composer);
    assert_eq!(composer_lines(&composer).len(), 1);
    composer.on(&key(Key::Char('!')));
    assert_eq!(composer_text(&composer), "Xhi!");
}

#[test]
fn control_u_and_k_delete_to_line_boundaries() {
    let mut composer = Composer::detached();
    for ch in "hello world".chars() {
        composer.on(&key(Key::Char(ch)));
    }

    assert_eq!(composer.on(&ctrl_key(Key::Char('u'))), None);
    assert_in_step(&composer);
    assert_eq!(composer_lines(&composer).len(), 1);
    assert!(composer_text(&composer).is_empty());

    for ch in "hello world".chars() {
        composer.on(&key(Key::Char(ch)));
    }
    composer.on(&ctrl_key(Key::Char('a')));

    assert_eq!(composer.on(&ctrl_key(Key::Char('k'))), None);
    assert_in_step(&composer);
    assert_eq!(composer_lines(&composer).len(), 1);
    assert!(composer_text(&composer).is_empty());
}

#[test]
fn control_y_yank_is_intentionally_not_supported() {
    let mut composer = Composer::detached();
    for ch in "hello".chars() {
        composer.on(&key(Key::Char(ch)));
    }
    composer.on(&ctrl_key(Key::Char('u')));

    assert_eq!(composer.on(&ctrl_key(Key::Char('y'))), None);
    assert!(composer_text(&composer).is_empty());
}

#[test]
fn alt_word_bindings_move_and_delete_words() {
    let mut composer = Composer::detached();
    for ch in "hello world".chars() {
        composer.on(&key(Key::Char(ch)));
    }

    assert_eq!(composer.on(&alt_key(Key::Char('b'))), None);
    assert_in_step(&composer);
    assert_eq!(composer_lines(&composer).len(), 1);
    composer.on(&key(Key::Char('X')));
    assert_eq!(composer_text(&composer), "hello Xworld");

    assert_eq!(composer.on(&alt_key(Key::Char('d'))), None);
    assert_in_step(&composer);
    assert_eq!(composer_lines(&composer).len(), 1);
    assert_eq!(composer_text(&composer), "hello X");
}

#[test]
fn paste_strips_terminal_control_sequences() {
    let mut composer = Composer::detached();

    assert_eq!(
        composer.on(&Event::Paste("hi\u{1b}[31m!".to_string())),
        None
    );
    assert_in_step(&composer);
    assert_eq!(composer_lines(&composer).len(), 1);

    assert_eq!(composer_text(&composer), "hi!");
}

#[test]
fn active_non_file_picker_ignores_paste_and_modified_enter() {
    let (mut composer, route) = composer_with_route();
    route.set(PickerRoute::Open);

    assert_eq!(composer.on(&Event::Paste("model".to_string())), None);
    assert_eq!(
        composer.on(&key_with_modifiers(Key::Enter, KeyModifiers::SHIFT)),
        None
    );
    assert_eq!(composer_text(&composer), "");
}
