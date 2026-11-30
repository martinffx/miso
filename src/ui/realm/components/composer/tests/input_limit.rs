use super::*;

#[test]
fn shared_composer_limit_rejects_edits_atomically() {
    let mut composer = Composer::new();
    composer.on(&Event::Paste("é".repeat(32_000)));
    let before = composer.text();
    let cursor = composer.editor.cursor();
    composer.on(&key(Key::Char('x')));
    assert_eq!(composer.text(), before);
    assert_eq!(composer.editor.cursor(), cursor);
    composer.on(&Event::Paste("overflow".into()));
    assert_eq!(composer.text(), before);
    composer.on(&key_with_modifiers(Key::Enter, KeyModifiers::ALT));
    assert_eq!(composer.text(), before);
    composer.on(&key(Key::Backspace));
    composer.on(&key(Key::Char('x')));
    assert!(composer.text().ends_with('x'));
    assert_eq!(composer.text().chars().count(), 32_000);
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
    assert_eq!(composer.text().len(), 32_002);
    composer.on(&key(Key::Backspace));
    assert_eq!(composer.text().len(), 32_001);
    composer.on(&key(Key::Backspace));
    assert!(matches!(composer.submit(), Some(UiMsg::SubmitComposer(_))));
}

#[test]
fn composer_limit_covers_sanitized_paste_tabs_and_file_replacements() {
    let mut composer = Composer::new();
    composer.on(&Event::Paste(format!("\u{1b}[31m{}", "x".repeat(31_999))));
    composer.on(&key(Key::Tab));
    assert_eq!(composer.text().chars().count(), 32_000);
    composer.on(&key(Key::Tab));
    assert_eq!(composer.text().chars().count(), 32_000);
    assert!(composer.editor.limit_error());

    let text = format!("{} @a", "x".repeat(31_997));
    composer.attr(
        Attribute::Custom(COMPOSER_TEXT_ATTR),
        AttrValue::String(text.clone()),
    );
    let cursor = composer.editor.cursor();
    composer.insert_file_reference("longer.rs");
    assert!(composer.text() == text);
    assert_eq!(composer.editor.cursor(), cursor);
    assert!(composer.editor.limit_error());
    composer.on(&key(Key::Backspace));
    assert!(!composer.editor.limit_error());
    let wide_text = format!("{}界", "x".repeat(31_998));
    composer.attr(
        Attribute::Custom(COMPOSER_TEXT_ATTR),
        AttrValue::String(wide_text.clone()),
    );
    composer.on(&key(Key::Tab));
    assert!(composer.text() == wide_text);
    assert!(composer.editor.limit_error());
    composer.attr(
        Attribute::Custom(COMPOSER_TEXT_ATTR),
        AttrValue::String(format!("{}\n界x", "a".repeat(31_995))),
    );
    composer.on(&ctrl_key(Key::Char('a')));
    composer.on(&key(Key::Right));
    composer.on(&key(Key::Tab));
    assert_eq!(composer.text().chars().count(), 32_000);
    assert!(composer.text().ends_with("界  x"));
    assert_eq!(composer.editor.cursor(), Some(31_999));
}
