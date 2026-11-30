use super::*;

#[test]
fn shared_composer_limit_rejects_edits_atomically() {
    let mut composer = Composer::detached();
    composer.on(&Event::Paste("é".repeat(32_000)));
    let before = composer_text(&composer);
    let cursor = composer.editor.cursor();
    composer.on(&key(Key::Char('x')));
    assert_eq!(composer_text(&composer), before);
    assert_eq!(composer.editor.cursor(), cursor);
    composer.on(&Event::Paste("overflow".into()));
    assert_eq!(composer_text(&composer), before);
    composer.on(&key_with_modifiers(Key::Enter, KeyModifiers::ALT));
    assert_eq!(composer_text(&composer), before);
    composer.on(&key(Key::Backspace));
    composer.on(&key(Key::Char('x')));
    assert!(composer_text(&composer).ends_with('x'));
    assert_eq!(composer_text(&composer).chars().count(), 32_000);
}

#[test]
fn oversized_restored_composer_can_shrink_but_not_submit_or_grow() {
    let (mut composer, mut rx) = sending_composer();
    load(&mut composer, &"x".repeat(32_002));
    composer.on(&key(Key::Enter));
    assert!(rx.try_recv().is_err(), "too long to submit");
    composer.on(&key(Key::Char('x')));
    assert_eq!(composer_text(&composer).len(), 32_002);
    composer.on(&key(Key::Backspace));
    assert_eq!(composer_text(&composer).len(), 32_001);
    composer.on(&key(Key::Backspace));
    composer.on(&key(Key::Enter));
    assert!(matches!(rx.try_recv(), Ok(Command::SubmitComposer { .. })));
}

#[test]
fn composer_limit_covers_sanitized_paste_tabs_and_file_replacements() {
    let mut composer = Composer::detached();
    composer.on(&Event::Paste(format!("\u{1b}[31m{}", "x".repeat(31_999))));
    composer.on(&key(Key::Tab));
    assert_eq!(composer_text(&composer).chars().count(), 32_000);
    composer.on(&key(Key::Tab));
    assert_eq!(composer_text(&composer).chars().count(), 32_000);
    assert!(composer.editor.limit_error());

    let text = format!("{} @a", "x".repeat(31_997));
    load(&mut composer, &text);
    let cursor = composer.editor.cursor();
    composer.insert_file_reference("longer.rs");
    assert!(composer_text(&composer) == text);
    assert_eq!(composer.editor.cursor(), cursor);
    assert!(composer.editor.limit_error());
    composer.on(&key(Key::Backspace));
    assert!(!composer.editor.limit_error());
    let wide_text = format!("{}界", "x".repeat(31_998));
    load(&mut composer, &wide_text);
    composer.on(&key(Key::Tab));
    assert!(composer_text(&composer) == wide_text);
    assert!(composer.editor.limit_error());
    load(&mut composer, &format!("{}\n界x", "a".repeat(31_995)));
    composer.on(&ctrl_key(Key::Char('a')));
    composer.on(&key(Key::Right));
    composer.on(&key(Key::Tab));
    assert_eq!(composer_text(&composer).chars().count(), 32_000);
    assert!(composer_text(&composer).ends_with("界  x"));
    assert_eq!(composer.editor.cursor(), Some(31_999));
}
