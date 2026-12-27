use super::*;

#[test]
fn a_keystroke_updates_the_store_draft() {
    let mut composer = Composer::detached();

    assert_eq!(composer.on(&key(Key::Char('h'))), None);
    assert_eq!(draft(&composer), "h");
    assert_eq!(composer.on(&key(Key::Char('i'))), None);
    assert_eq!(draft(&composer), "hi");

    assert_eq!(composer_lines(&composer), vec!["hi".to_string()]);
}

#[test]
fn a_write_of_the_same_text_with_a_new_cursor_moves_the_next_key() {
    let mut composer = Composer::detached();
    for ch in "abcdef".chars() {
        composer.on(&key(Key::Char(ch)));
    }

    preview_outside(&composer, "abcdef", CursorPlacement::AfterToken(2));
    composer.on(&key(Key::Char('X')));

    assert_eq!(draft(&composer), "abXcdef");
}

#[test]
fn a_keystroke_moves_the_store_cursor() {
    let mut composer = Composer::detached();
    composer.on(&key(Key::Char('h')));
    composer.on(&key(Key::Char('i')));

    composer.on(&ctrl_key(Key::Char('a')));

    assert_eq!(composer.store.borrow().cursor(), 0);
}

#[test]
fn plain_tab_inserts_indentation_text() {
    let mut composer = Composer::detached();

    assert_eq!(composer.on(&key(Key::Tab)), None);
    assert_eq!(draft(&composer), "    ");
}

fn mode_composer(startup: &str) -> (Composer, crate::ui::store::test_support::ActionReceiver) {
    let (composer, rx) = sending_composer();
    let modes = vec![
        ModeCatalogEntry::new("code", "Code"),
        ModeCatalogEntry::new("plan", "Plan"),
    ];
    (composer.with_modes(modes, startup.into()), rx)
}

#[test]
fn backtab_sends_the_next_mode_without_submitting_the_draft() {
    let (mut composer, mut rx) = mode_composer("code");
    composer.on(&key(Key::Char('h')));

    assert_eq!(composer.on(&key(Key::BackTab)), None);

    assert_eq!(rx.try_recv().unwrap(), Action::SetMode("plan".into()));
    assert!(rx.try_recv().is_err());
    assert_eq!(draft(&composer), "h");
}

#[test]
fn backtab_wraps_around_to_the_first_mode() {
    let (mut composer, mut rx) = mode_composer("plan");

    composer.on(&key(Key::BackTab));

    assert_eq!(rx.try_recv().unwrap(), Action::SetMode("code".into()));
}

#[test]
fn backtab_is_ignored_while_a_modal_picker_is_open() {
    let (mut composer, mut rx) = mode_composer("code");
    composer
        .ui
        .borrow_mut()
        .dispatch(UiAction::OpenPicker(PickerRequest::Modes));

    composer.on(&key(Key::BackTab));

    assert!(rx.try_recv().is_err());
}

#[test]
fn modified_enter_inserts_newline_for_multiline_text() {
    let mut composer = Composer::detached();

    composer.on(&key(Key::Char('h')));
    assert_eq!(
        composer.on(&key_with_modifiers(Key::Enter, KeyModifiers::SHIFT)),
        None
    );
    assert_eq!(draft(&composer), "h\n");
    composer.on(&key(Key::Char('i')));

    assert_eq!(
        composer_lines(&composer),
        vec!["h".to_string(), "i".to_string()]
    );
    assert_eq!(draft(&composer), "h\ni");
}

#[test]
fn plain_enter_sends_the_draft_to_the_agent_and_keeps_it_until_it_is_accepted() {
    let (mut composer, mut rx) = sending_composer();

    composer.on(&key(Key::Char('h')));
    composer.on(&key_with_modifiers(Key::Enter, KeyModifiers::SHIFT));
    composer.on(&key(Key::Char('i')));

    assert_eq!(composer.on(&key(Key::Enter)), None);

    let Ok(Action::SubmitComposer {
        submission_id,
        text,
    }) = rx.try_recv()
    else {
        panic!("one submission was sent");
    };
    assert_eq!(text, "h\ni");
    assert!(rx.try_recv().is_err());
    assert!(is_awaiting(composer.agent.borrow().state(), submission_id));
    assert_eq!(
        draft(&composer),
        "h\ni",
        "clearing waits for the acceptance"
    );
}

#[test]
fn plain_enter_ignores_empty_text() {
    let (mut composer, mut rx) = sending_composer();

    assert_eq!(composer.on(&key(Key::Enter)), None);

    assert!(rx.try_recv().is_err());
    assert!(draft(&composer).is_empty());
}

#[test]
fn escape_cancels_active_work() {
    let (mut composer, mut rx, fixture) = rooted_sending_composer();
    composer
        .agent
        .borrow_mut()
        .submit("hi".into(), SubmissionSource::Picker)
        .unwrap();
    let _submitted = rx.try_recv().unwrap();

    assert_eq!(composer.on(&key(Key::Esc)), None);

    assert_eq!(
        rx.try_recv_to().unwrap(),
        (
            fixture.live.session().id(),
            crate::ui::store::test_support::cancel_of(fixture.live.session())
        )
    );
}

#[test]
fn control_c_clears_the_draft() {
    let mut composer = Composer::detached();
    load(&mut composer, "keep");

    assert_eq!(
        composer.on(&key_with_modifiers(
            Key::Char('c'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        )),
        None
    );

    assert!(draft(&composer).is_empty());
}

#[test]
fn an_outside_write_replaces_the_editor_text_before_the_next_key() {
    let mut composer = Composer::detached();
    composer.on(&key(Key::Char('a')));

    preview_outside(&composer, "outside", CursorPlacement::End);
    composer.on(&key(Key::Char('!')));

    assert_eq!(draft(&composer), "outside!");
    assert_eq!(composer_text(&composer), "outside!");
}

#[test]
fn an_outside_write_places_the_cursor_where_the_store_says() {
    let mut composer = Composer::detached();

    preview_outside(&composer, "/help foo", CursorPlacement::AfterToken(6));
    composer.on(&key(Key::Char('X')));

    assert_eq!(draft(&composer), "/help Xfoo");
}

#[test]
fn an_outside_edit_in_a_multi_line_draft_puts_the_cursor_on_its_own_line() {
    let mut composer = Composer::detached();

    composer
        .store
        .borrow_mut()
        .edit("line one @src/main.rs \nline two", 22);
    composer.on(&key(Key::Char('X')));

    assert_eq!(draft(&composer), "line one @src/main.rs X\nline two");
}

#[test]
fn an_outside_write_is_shown_when_drawing_without_a_key() {
    let mut composer = Composer::detached();

    preview_outside(&composer, "previewed", CursorPlacement::End);
    let buffer = render_composer_buffer(&mut composer, 20, 3);

    assert!(buffer_row_string(&buffer, 1).contains("previewed"));
}

#[test]
fn an_outside_write_keeps_the_keyboard() {
    let mut composer = Composer::detached();
    composer.attr(Attribute::Focus, AttrValue::Flag(true));

    preview_outside(&composer, "outside", CursorPlacement::End);
    composer.on(&key(Key::Char('!')));

    assert!(matches!(
        composer
            .query(Attribute::Focus)
            .map(|found| found.into_attr()),
        Some(AttrValue::Flag(true))
    ));
}

#[test]
fn a_composer_without_the_keyboard_stays_without_it_after_an_outside_write() {
    let mut composer = Composer::detached();
    composer.attr(Attribute::Focus, AttrValue::Flag(false));

    preview_outside(&composer, "outside", CursorPlacement::End);
    render_composer_buffer(&mut composer, 20, 3);

    assert!(matches!(
        composer
            .query(Attribute::Focus)
            .map(|found| found.into_attr()),
        Some(AttrValue::Flag(false))
    ));
}

#[test]
fn the_composer_is_locked_exactly_while_a_submission_is_awaiting() {
    let (mut composer, _rx) = sending_composer();
    composer.on(&key(Key::Char('a')));
    assert_eq!(draft(&composer), "a");

    let id = composer
        .agent
        .borrow_mut()
        .submit("a".into(), SubmissionSource::Picker)
        .unwrap();
    composer.on(&key(Key::Char('b')));
    assert_eq!(draft(&composer), "a", "locked while awaiting");

    composer.agent.borrow_mut().settle(id).unwrap();
    composer.on(&key(Key::Char('b')));
    assert_eq!(draft(&composer), "ab", "unlocked once settled");
}

#[test]
fn submitting_shows_the_cursor_and_restarts_its_blink() {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    let now = Arc::new(Mutex::new(Instant::now()));
    let reader = now.clone();
    let (composer, _rx) = sending_composer();
    let mut composer = composer.with_clock(Arc::new(move || *reader.lock().unwrap()));
    composer.attr(Attribute::Focus, AttrValue::Flag(true));
    composer.on(&key(Key::Char('h')));
    composer.on(&key(Key::Char('i')));
    let cursor_shown = |composer: &mut Composer| {
        let buffer = render_composer_buffer(composer, 12, 3);
        buffer[(4, 1)]
            .style()
            .add_modifier
            .contains(ratatui::style::Modifier::REVERSED)
    };
    assert!(cursor_shown(&mut composer));
    *now.lock().unwrap() += Duration::from_millis(500);
    assert!(!cursor_shown(&mut composer), "the blink hid the cursor");
    *now.lock().unwrap() += Duration::from_millis(100);

    composer.on(&key(Key::Enter));

    assert!(cursor_shown(&mut composer));
}

#[test]
fn coming_back_from_a_modal_picker_shows_the_cursor_and_restarts_its_blink() {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    let now = Arc::new(Mutex::new(Instant::now()));
    let reader = now.clone();
    let mut composer = Composer::detached().with_clock(Arc::new(move || *reader.lock().unwrap()));
    composer.attr(Attribute::Focus, AttrValue::Flag(true));
    composer.on(&key(Key::Char('h')));
    let cursor_shown = |composer: &mut Composer| {
        let buffer = render_composer_buffer(composer, 12, 3);
        buffer[(3, 1)]
            .style()
            .add_modifier
            .contains(ratatui::style::Modifier::REVERSED)
    };
    assert!(cursor_shown(&mut composer));
    *now.lock().unwrap() += Duration::from_millis(500);
    assert!(!cursor_shown(&mut composer), "the blink hid the cursor");

    // A Modal was asked for and closed while the Composer was hidden; it draws again.
    composer
        .ui
        .borrow_mut()
        .dispatch(UiAction::OpenPicker(PickerRequest::Themes));
    composer.ui.borrow_mut().dispatch(UiAction::ClosePicker);

    assert!(cursor_shown(&mut composer));
}
