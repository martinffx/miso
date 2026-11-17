use super::*;

#[test]
fn typing_changes_composer_state() {
    let mut composer = Composer::new();

    assert_eq!(
        composer.on(&key(Key::Char('h'))),
        Some(UiMsg::ComposerChanged)
    );
    assert_eq!(composer.line_count(), 1);
    assert_eq!(
        composer.on(&key(Key::Char('i'))),
        Some(UiMsg::ComposerChanged)
    );
    assert_eq!(composer.line_count(), 1);

    assert_eq!(composer_lines(&composer), vec!["hi".to_string()]);
}

#[test]
fn plain_tab_inserts_indentation_text() {
    let mut composer = Composer::new();

    assert_eq!(composer.on(&key(Key::Tab)), Some(UiMsg::ComposerChanged));
    assert_eq!(composer.line_count(), 1);
    assert_eq!(composer_text(&composer), "    ");
}

#[test]
fn backtab_cycles_mode_when_picker_is_inactive() {
    let mut composer = Composer::new();

    assert_eq!(composer.on(&key(Key::BackTab)), Some(UiMsg::CycleMode));
    assert!(composer_text(&composer).is_empty());
}

#[test]
fn modified_enter_inserts_newline_for_multiline_text() {
    let mut composer = Composer::new();

    composer.on(&key(Key::Char('h')));
    assert_eq!(
        composer.on(&key_with_modifiers(Key::Enter, KeyModifiers::SHIFT)),
        Some(UiMsg::ComposerChanged)
    );
    assert_eq!(composer.line_count(), 2);
    composer.on(&key(Key::Char('i')));

    assert_eq!(
        composer_lines(&composer),
        vec!["h".to_string(), "i".to_string()]
    );
}

#[test]
fn plain_enter_submits_and_preserves_text_for_model_clear() {
    let mut composer = Composer::new();

    composer.on(&key(Key::Char('h')));
    composer.on(&key_with_modifiers(Key::Enter, KeyModifiers::SHIFT));
    composer.on(&key(Key::Char('i')));

    assert_eq!(
        composer.on(&key(Key::Enter)),
        Some(UiMsg::SubmitComposer("h\ni".to_string()))
    );
    // Clearing is now owned by the model, not the component.
    assert_eq!(composer_text(&composer), "h\ni");
}

#[test]
fn plain_enter_ignores_empty_text() {
    let mut composer = Composer::new();

    assert_eq!(composer.on(&key(Key::Enter)), None);
    assert!(composer_text(&composer).is_empty());
}

#[test]
fn escape_uses_interrupt_semantics() {
    let mut composer = Composer::new();

    assert_eq!(
        composer.on(&key(Key::Esc)),
        Some(UiMsg::Interrupt(InterruptSource::Esc))
    );
}

#[test]
fn control_c_requests_interrupt() {
    let mut composer = Composer::new();

    assert_eq!(
        composer.on(&key_with_modifiers(
            Key::Char('c'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        )),
        Some(UiMsg::Interrupt(InterruptSource::CtrlC))
    );
}
