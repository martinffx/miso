use super::*;
use crate::prompt::test_support::keymap_binding;
use miso_ui_components::theme::default_theme;
use tuirealm::event::{Key, KeyEvent, KeyModifiers};

mod cursor_shape;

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
    assert_eq!(editor.cursor(), 3);
}

#[test]
fn paste_keeps_carriage_return_line_breaks() {
    let mut editor = editor();
    editor.paste("a\rb\r\nc");
    assert_eq!(editor.text(), "a\nb\nc");
    assert_eq!(editor.cursor(), 5);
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
fn a_word_back_skips_trailing_whitespace() {
    let mut editor = editor();
    editor.set_text("one two ", 8);
    editor.edit(&EditAction::MoveWordBack);
    assert_eq!(editor.cursor(), 4);
    editor.edit(&EditAction::MoveWordForward);
    assert_eq!(editor.cursor(), 8);
}

#[test]
fn set_text_places_the_cursor_by_char_offset_across_lines() {
    let mut editor = editor();
    editor.set_text("ab\ncdé\nf", 5);
    assert_eq!(editor.cursor(), 5);
    typed(&mut editor, "X");
    assert_eq!(editor.text(), "ab\ncdXé\nf");
    editor.set_text("ab\ncd", 99);
    assert_eq!(editor.cursor(), 5, "past the end lands at the end");
    editor.set_text("ab\ncd", 2);
    assert_eq!(editor.cursor(), 2, "the end of the first line");
}

#[test]
fn rows_wrap_the_text_at_the_width() {
    let mut editor = editor();
    assert_eq!(editor.rows(10), 1, "empty text is a row");
    editor.set_text(&"word ".repeat(10), 0);
    assert_eq!(editor.rows(51), 1, "the text and a cell for the cursor");
    assert_eq!(
        editor.rows(50),
        2,
        "the cursor after a full row needs its own"
    );
    assert!(editor.rows(10) >= 5, "{}", editor.rows(10));
    assert!(editor.rows(10) > editor.rows(20));
    editor.set_text("one\ntwo\nthree", 0);
    assert_eq!(editor.rows(80), 3);
    assert!(
        editor.rows(0) >= 3,
        "a zero width is measured as one column"
    );
}

#[test]
fn the_cursor_follows_edits_and_pastes() {
    let mut editor = editor();
    typed(&mut editor, "abc");
    assert_eq!(editor.cursor(), 3);
    editor.paste("x\ny");
    assert_eq!(editor.text(), "abcx\ny");
    assert_eq!(editor.cursor(), 6);
    press(&mut editor, Key::Up, KeyModifiers::NONE);
    assert_eq!(editor.cursor(), 1, "up keeps the column");
    press(&mut editor, Key::End, KeyModifiers::NONE);
    assert_eq!(editor.cursor(), 4, "to the end of the line");
}

pub(crate) fn press(editor: &mut TextEditor, code: Key, modifiers: KeyModifiers) {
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
    press(&mut editor, Key::Enter, KeyModifiers::SHIFT);
    typed(&mut editor, "b");
    assert_eq!(editor.text(), "a\nb");
}

#[test]
fn a_tab_after_sound_marks_reaches_the_next_stop() {
    let mut editor = editor();
    // Two cells as drawn, so two spaces reach the stop at four.
    editor.paste("ｶﾞ");
    press(&mut editor, Key::Tab, KeyModifiers::NONE);
    typed(&mut editor, "x");
    assert_eq!(editor.text(), "ｶﾞ  x");
}

#[test]
fn a_tab_after_a_hard_tab_reaches_the_next_stop() {
    let mut editor = editor();
    // A restored draft keeps its hard tab, which is drawn to the stop at four.
    editor.set_text("\ta", 2);
    press(&mut editor, Key::Tab, KeyModifiers::NONE);
    assert_eq!(editor.text(), "\ta   ");
}
