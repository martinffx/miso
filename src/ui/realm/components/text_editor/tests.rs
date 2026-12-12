use super::cursor::move_cursor_by_word;
use super::*;
use crate::ui::realm::components::prompt::test_support::keymap_binding;
use crate::ui::theme::default_theme;
use tuirealm::event::{Key, KeyEvent, KeyModifiers};

fn key(code: Key) -> KeyEvent {
    KeyEvent {
        code,
        modifiers: KeyModifiers::NONE,
    }
}

fn editor() -> TextEditor {
    TextEditor::new(default_theme())
}

#[test]
fn limit_rejects_edits_atomically() {
    let mut editor = editor();
    assert!(editor.paste(&"é".repeat(32_000)).is_some());
    let before = editor.text();
    let cursor = editor.cursor();
    editor.on_key(&key(Key::Char('x')));
    assert_eq!(editor.text(), before);
    assert_eq!(editor.cursor(), cursor);
    assert!(editor.limit_error());
    editor.on_key(&KeyEvent {
        code: Key::Enter,
        modifiers: KeyModifiers::ALT,
    });
    assert_eq!(editor.text(), before);
    editor.on_key(&key(Key::Backspace));
    editor.on_key(&key(Key::Char('x')));
    assert!(editor.text().ends_with('x'));
    assert_eq!(editor.text().chars().count(), 32_000);
}

#[test]
fn paste_over_the_limit_is_refused() {
    let mut editor = editor();
    assert!(editor.paste(&"x".repeat(31_999)).is_some());
    assert_eq!(editor.paste("overflow"), None);
    assert_eq!(editor.text().chars().count(), 31_999);
    assert!(editor.limit_error());
    assert_eq!(editor.paste("y").as_deref(), Some("y"));
    assert_eq!(editor.text().chars().count(), 32_000);
}

#[test]
fn paste_is_cleaned_of_terminal_escapes_and_counts_sanitized_chars() {
    let mut editor = editor();
    assert_eq!(editor.paste("\u{1b}[31mred").as_deref(), Some("red"));
    assert_eq!(editor.text(), "red");
    assert_eq!(editor.cursor(), Some(3));
}

#[test]
fn keys_edit_the_text_and_move_the_cursor() {
    let mut editor = editor();
    for ch in "one two".chars() {
        editor.on_key(&key(Key::Char(ch)));
    }
    editor.on_key(&key(Key::Left));
    editor.on_key(&key(Key::Char('X')));
    assert_eq!(editor.text(), "one twXo");
    editor.on_key(&KeyEvent {
        code: Key::Enter,
        modifiers: KeyModifiers::SHIFT,
    });
    assert_eq!(editor.text(), "one twX\no");
    assert_eq!(editor.line_count(), 2);
}

#[test]
fn keys_that_do_not_edit_change_nothing() {
    let mut editor = editor();
    editor.on_key(&key(Key::Char('a')));
    for code in [Key::Enter, Key::Esc, Key::BackTab] {
        assert!(matches!(editor.on_key(&key(code)), CmdResult::NoChange));
    }
    editor.on_key(&key(Key::Up));
    editor.on_key(&key(Key::Down));
    assert_eq!(editor.text(), "a");
}

#[test]
fn set_text_over_the_limit_can_shrink_but_not_grow() {
    let mut editor = editor();
    editor.set_text(&"x".repeat(32_002), 32_002);
    assert!(editor.limit_error());
    editor.on_key(&key(Key::Char('x')));
    assert_eq!(editor.text().len(), 32_002);
    editor.on_key(&key(Key::Backspace));
    editor.on_key(&key(Key::Backspace));
    assert!(!editor.limit_error());
}

#[test]
fn backward_word_hint_skips_trailing_whitespace() {
    assert_eq!(move_cursor_by_word("one two ", 8, false), 4);
}

fn press(editor: &mut TextEditor, code: Key, modifiers: KeyModifiers) {
    editor.on_key(&KeyEvent { code, modifiers });
}

fn typed(editor: &mut TextEditor, text: &str) {
    for ch in text.chars() {
        editor.on_key(&key(Key::Char(ch)));
    }
}

#[test]
fn a_rebound_edit_runs_on_its_new_key_and_not_the_old_one() {
    let mut editor = editor().with_keymap(keymap_binding("editor.line.start", "ctrl+o"));
    typed(&mut editor, "abc");
    press(&mut editor, Key::Char('o'), KeyModifiers::CONTROL);
    typed(&mut editor, "X");
    assert_eq!(editor.text(), "Xabc");
    press(&mut editor, Key::Right, KeyModifiers::NONE);
    press(&mut editor, Key::Char('a'), KeyModifiers::CONTROL);
    press(&mut editor, Key::Home, KeyModifiers::NONE);
    typed(&mut editor, "Y");
    assert_eq!(editor.text(), "XaYbc", "ctrl+a and home are unbound now");
}

#[test]
fn the_default_keys_still_edit() {
    let mut editor = editor();
    typed(&mut editor, "abc");
    press(&mut editor, Key::Char('a'), KeyModifiers::CONTROL);
    typed(&mut editor, "X");
    assert_eq!(editor.text(), "Xabc");
    press(&mut editor, Key::Char('k'), KeyModifiers::CONTROL);
    assert_eq!(editor.text(), "X");
}

#[test]
fn a_modified_arrow_moves_one_character() {
    for modifiers in [KeyModifiers::SHIFT, KeyModifiers::CONTROL] {
        let mut editor = editor();
        typed(&mut editor, "ab");
        press(&mut editor, Key::Left, modifiers);
        typed(&mut editor, "X");
        assert_eq!(editor.text(), "aXb", "{modifiers:?}");
    }
}

#[test]
fn a_bound_newline_inserts_a_line_break() {
    let mut editor = editor();
    typed(&mut editor, "a");
    press(&mut editor, Key::Enter, KeyModifiers::CONTROL);
    typed(&mut editor, "b");
    assert_eq!(editor.text(), "a\nb");
}
