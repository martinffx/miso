use super::*;

#[test]
fn shared_composer_limit_rejects_edits_atomically() {
    for mut composer in [Composer::new(), Composer::note_editor(default_theme())] {
        composer.on(&Event::Paste("é".repeat(32_000)));
        let before = composer.current_text();
        let cursor = composer.cursor_index_hint;
        composer.on(&key(Key::Char('x')));
        assert_eq!(composer.current_text(), before);
        assert_eq!(composer.cursor_index_hint, cursor);
        composer.on(&Event::Paste("overflow".into()));
        assert_eq!(composer.current_text(), before);
        composer.on(&key_with_modifiers(Key::Enter, KeyModifiers::ALT));
        assert_eq!(composer.current_text(), before);
        composer.on(&key(Key::Backspace));
        composer.on(&key(Key::Char('x')));
        assert!(composer.current_text().ends_with('x'));
        assert_eq!(composer.current_text().chars().count(), 32_000);
    }
}

#[test]
fn oversized_restored_composer_can_shrink_but_not_submit_or_grow() {
    let mut composer = Composer::new();
    composer.attr(
        Attribute::Custom(COMPOSER_TEXT_ATTR),
        AttrValue::String("x".repeat(32_002)),
    );
    assert!(composer.submit().is_none());
    composer.on(&key(Key::Char('x')));
    assert_eq!(composer.current_text().len(), 32_002);
    composer.on(&key(Key::Backspace));
    assert_eq!(composer.current_text().len(), 32_001);
    composer.on(&key(Key::Backspace));
    assert!(matches!(composer.submit(), Some(UiMsg::SubmitComposer(_))));
}

#[test]
fn composer_limit_covers_sanitized_paste_tabs_and_file_replacements() {
    let mut composer = Composer::new();
    composer.on(&Event::Paste(format!("\u{1b}[31m{}", "x".repeat(31_999))));
    composer.on(&key(Key::Tab));
    assert_eq!(composer.current_text().chars().count(), 32_000);
    composer.on(&key(Key::Tab));
    assert_eq!(composer.current_text().chars().count(), 32_000);
    assert!(composer.limit_error);

    let text = format!("{} @a", "x".repeat(31_997));
    composer.attr(
        Attribute::Custom(COMPOSER_TEXT_ATTR),
        AttrValue::String(text.clone()),
    );
    let cursor = composer.cursor_index_hint;
    composer.attr(
        Attribute::Custom(COMPOSER_FILE_REFERENCE_REPLACEMENT_ATTR),
        AttrValue::String("longer.rs".into()),
    );
    assert!(composer.current_text() == text);
    assert_eq!(composer.cursor_index_hint, cursor);
    assert!(composer.limit_error);
    composer.on(&key(Key::Backspace));
    assert!(!composer.limit_error);
    let wide_text = format!("{}界", "x".repeat(31_998));
    composer.attr(
        Attribute::Custom(COMPOSER_TEXT_ATTR),
        AttrValue::String(wide_text.clone()),
    );
    composer.on(&key(Key::Tab));
    assert!(composer.current_text() == wide_text);
    assert!(composer.limit_error);
    composer.attr(
        Attribute::Custom(COMPOSER_TEXT_ATTR),
        AttrValue::String(format!("{}\n界x", "a".repeat(31_995))),
    );
    composer.on(&ctrl_key(Key::Char('a')));
    composer.on(&key(Key::Right));
    composer.on(&key(Key::Tab));
    assert_eq!(composer.current_text().chars().count(), 32_000);
    assert!(composer.current_text().ends_with("界  x"));
    assert_eq!(composer.cursor_index_hint, Some(31_999));
}
