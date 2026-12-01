use super::*;

fn slash_edit(composer: &mut Composer, text: &str, cursor: usize) {
    preview_outside(composer, text, CursorPlacement::AfterToken(cursor));
    render_composer_buffer(composer, 80, 3);
}

#[test]
fn slash_edit_attr_sets_text_and_leaves_the_cursor_after_the_command() {
    let mut composer = Composer::detached();
    composer.on(&Event::Paste("stale".into()));

    slash_edit(&mut composer, "/help foo", 6);
    assert_eq!(composer_text(&composer), "/help foo");
    composer.on(&key(Key::Char('X')));
    assert_eq!(composer_text(&composer), "/help Xfoo");
}

#[test]
fn set_text_cursor_attr_places_the_cursor_from_either_edge() {
    for (cursor, expected) in [
        (0, "Xabcdef"),
        (2, "abXcdef"),
        (5, "abcdeXf"),
        (6, "abcdefX"),
    ] {
        let mut composer = Composer::detached();
        slash_edit(&mut composer, "abcdef", cursor);
        composer.on(&key(Key::Char('X')));
        assert_eq!(composer_text(&composer), expected, "cursor {cursor}");
    }
}

#[test]
fn slash_edit_attr_restores_text_with_the_cursor_at_the_start() {
    let mut composer = Composer::detached();
    slash_edit(&mut composer, "foo", 0);
    composer.on(&key(Key::Char('Y')));
    composer.on(&key(Key::Char('Z')));
    assert_eq!(composer_text(&composer), "YZfoo");

    slash_edit(&mut composer, "", 0);
    assert_eq!(composer_text(&composer), "");
}
