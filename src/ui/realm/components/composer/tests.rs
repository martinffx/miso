use super::cursor::move_cursor_by_word;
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
    assert!(matches!(composer.submit(), Some(UiMsg::Redraw)));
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
use crate::ui::realm::types::AppEvent;
use tuirealm::component::AppComponent;
use tuirealm::event::{Key, KeyEvent, KeyModifiers};
use tuirealm::props::Attribute;
use tuirealm::state::StateValue;

fn key(code: Key) -> Event<AppEvent> {
    Event::Keyboard(KeyEvent {
        code,
        modifiers: KeyModifiers::NONE,
    })
}

fn ctrl_key(code: Key) -> Event<AppEvent> {
    Event::Keyboard(KeyEvent {
        code,
        modifiers: KeyModifiers::CONTROL,
    })
}

fn alt_key(code: Key) -> Event<AppEvent> {
    Event::Keyboard(KeyEvent {
        code,
        modifiers: KeyModifiers::ALT,
    })
}

fn key_with_modifiers(code: Key, modifiers: KeyModifiers) -> Event<AppEvent> {
    Event::Keyboard(KeyEvent { code, modifiers })
}

fn key_event(code: Key, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent { code, modifiers }
}

#[test]
fn locked_composer_preserves_text_and_only_allows_interrupt() {
    let mut composer = Composer::new();
    composer.on(&Event::Paste("submitted".into()));
    composer.attr(
        Attribute::Custom(COMPOSER_LOCKED_ATTR),
        AttrValue::Flag(true),
    );
    assert_eq!(composer.on(&Event::Paste("more".into())), None);
    assert_eq!(
        composer.on(&Event::Keyboard(KeyEvent {
            code: Key::Enter,
            modifiers: KeyModifiers::NONE
        })),
        None
    );
    assert_eq!(
        composer.on(&Event::Keyboard(KeyEvent {
            code: Key::Char('x'),
            modifiers: KeyModifiers::NONE
        })),
        None
    );
    assert_eq!(
        composer.on(&Event::Keyboard(KeyEvent {
            code: Key::Char('c'),
            modifiers: KeyModifiers::CONTROL
        })),
        Some(UiMsg::Interrupt(InterruptSource::CtrlC))
    );
    composer.attr(
        Attribute::Custom(COMPOSER_FILE_REFERENCE_REPLACEMENT_ATTR),
        AttrValue::String("changed".into()),
    );
    assert_eq!(composer.current_text(), "submitted");
}

#[test]
fn key_to_action_maps_all_bindings() {
    assert_eq!(
        key_to_action(&key_event(Key::Enter, KeyModifiers::SHIFT)),
        Some(ComposerAction::Newline)
    );
    assert_eq!(
        key_to_action(&key_event(Key::Enter, KeyModifiers::NONE)),
        Some(ComposerAction::Submit)
    );
    assert_eq!(
        key_to_action(&key_event(Key::Char('c'), KeyModifiers::CONTROL)),
        Some(ComposerAction::Interrupt(InterruptSource::CtrlC))
    );
    assert_eq!(
        key_to_action(&key_event(Key::Char('b'), KeyModifiers::CONTROL)),
        Some(ComposerAction::Move(Direction::Left))
    );
    assert_eq!(
        key_to_action(&key_event(Key::Char('f'), KeyModifiers::CONTROL)),
        Some(ComposerAction::Move(Direction::Right))
    );
    assert_eq!(
        key_to_action(&key_event(Key::Char('a'), KeyModifiers::CONTROL)),
        Some(ComposerAction::GoTo(Position::Begin))
    );
    assert_eq!(
        key_to_action(&key_event(Key::Char('e'), KeyModifiers::CONTROL)),
        Some(ComposerAction::GoTo(Position::End))
    );
    assert_eq!(
        key_to_action(&key_event(Key::Char('k'), KeyModifiers::CONTROL)),
        Some(ComposerAction::DelLineByEnd)
    );
    assert_eq!(
        key_to_action(&key_event(Key::Char('u'), KeyModifiers::CONTROL)),
        Some(ComposerAction::DelLineByHead)
    );
    assert_eq!(
        key_to_action(&key_event(Key::Char('w'), KeyModifiers::CONTROL)),
        Some(ComposerAction::DelWord)
    );
    assert_eq!(
        key_to_action(&key_event(Key::Char('b'), KeyModifiers::ALT)),
        Some(ComposerAction::MoveWordBack)
    );
    assert_eq!(
        key_to_action(&key_event(Key::Char('f'), KeyModifiers::ALT)),
        Some(ComposerAction::MoveWordForward)
    );
    assert_eq!(
        key_to_action(&key_event(Key::Char('d'), KeyModifiers::ALT)),
        Some(ComposerAction::DelNextWord)
    );
    assert_eq!(
        key_to_action(&key_event(Key::Backspace, KeyModifiers::ALT)),
        Some(ComposerAction::DelWord)
    );
    assert_eq!(
        key_to_action(&key_event(Key::Esc, KeyModifiers::NONE)),
        Some(ComposerAction::Interrupt(InterruptSource::Esc))
    );
    assert_eq!(
        key_to_action(&key_event(Key::Backspace, KeyModifiers::NONE)),
        Some(ComposerAction::Delete)
    );
    assert_eq!(
        key_to_action(&key_event(Key::Delete, KeyModifiers::NONE)),
        Some(ComposerAction::Cancel)
    );
    assert_eq!(
        key_to_action(&key_event(Key::Left, KeyModifiers::NONE)),
        Some(ComposerAction::Move(Direction::Left))
    );
    assert_eq!(
        key_to_action(&key_event(Key::Right, KeyModifiers::NONE)),
        Some(ComposerAction::Move(Direction::Right))
    );
    assert_eq!(
        key_to_action(&key_event(Key::Up, KeyModifiers::NONE)),
        Some(ComposerAction::Move(Direction::Up))
    );
    assert_eq!(
        key_to_action(&key_event(Key::Down, KeyModifiers::NONE)),
        Some(ComposerAction::Move(Direction::Down))
    );
    assert_eq!(
        key_to_action(&key_event(Key::Home, KeyModifiers::NONE)),
        Some(ComposerAction::GoTo(Position::Begin))
    );
    assert_eq!(
        key_to_action(&key_event(Key::End, KeyModifiers::NONE)),
        Some(ComposerAction::GoTo(Position::End))
    );
    assert_eq!(
        key_to_action(&key_event(Key::Tab, KeyModifiers::NONE)),
        Some(ComposerAction::Type('\t'))
    );
    assert_eq!(
        key_to_action(&key_event(Key::BackTab, KeyModifiers::SHIFT)),
        Some(ComposerAction::CycleMode)
    );
    assert_eq!(
        key_to_action(&key_event(Key::Char('a'), KeyModifiers::NONE)),
        Some(ComposerAction::Type('a'))
    );
    assert_eq!(
        key_to_action(&key_event(Key::Char('A'), KeyModifiers::SHIFT)),
        Some(ComposerAction::Type('A'))
    );
    assert_eq!(
        key_to_action(&key_event(Key::Char('1'), KeyModifiers::CONTROL)),
        None
    );
    assert_eq!(
        key_to_action(&key_event(Key::Char('x'), KeyModifiers::ALT)),
        None
    );
}

fn composer_lines(composer: &Composer) -> Vec<String> {
    composer
        .state()
        .unwrap_vec()
        .into_iter()
        .map(StateValue::unwrap_string)
        .collect()
}

fn composer_text(composer: &Composer) -> String {
    composer_lines(composer).join("\n")
}

fn render_composer_buffer(
    composer: &mut Composer,
    width: u16,
    height: u16,
) -> ratatui::buffer::Buffer {
    let backend = ratatui::backend::TestBackend::new(width, height);
    let mut terminal = ratatui::Terminal::new(backend).expect("TestBackend never fails");
    terminal
        .draw(|frame| composer.view(frame, Rect::new(0, 0, width, height)))
        .expect("composer render should succeed");
    terminal.backend().buffer().clone()
}

fn buffer_row_string(buffer: &ratatui::buffer::Buffer, row: u16) -> String {
    let area = buffer.area();
    let width = usize::from(area.width);
    let start = usize::from(row) * width;
    buffer.content()[start..start + width]
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>()
}

fn buffer_cell_bg(
    buffer: &ratatui::buffer::Buffer,
    column: u16,
    row: u16,
) -> ratatui::style::Color {
    let area = buffer.area();
    let width = usize::from(area.width);
    buffer.content()[usize::from(row) * width + usize::from(column)].bg
}

#[test]
fn typing_changes_composer_state() {
    let mut composer = Composer::new();

    assert_eq!(
        composer.on(&key(Key::Char('h'))),
        Some(UiMsg::ComposerChanged(1))
    );
    assert_eq!(
        composer.on(&key(Key::Char('i'))),
        Some(UiMsg::ComposerChanged(1))
    );

    assert_eq!(composer_lines(&composer), vec!["hi".to_string()]);
}

#[test]
fn plain_tab_inserts_indentation_text() {
    let mut composer = Composer::new();

    assert_eq!(composer.on(&key(Key::Tab)), Some(UiMsg::ComposerChanged(1)));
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
        Some(UiMsg::ComposerChanged(2))
    );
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

#[test]
fn textarea_has_no_status_bar() {
    let composer = Composer::new();

    assert!(
        composer
            .query(Attribute::Custom(tui_realm_textarea::TEXTAREA_STATUS_FMT))
            .is_none()
    );
}

#[test]
fn input_limit_error_takes_priority_over_skill_hint_and_clear_resets_both() {
    let mut composer = Composer::new();
    composer.attr(
        Attribute::Custom(COMPOSER_ARGUMENT_HINT_ATTR),
        AttrValue::String("<path>".into()),
    );
    composer.limit_error = true;
    let buffer = render_composer_buffer(&mut composer, 60, 3);
    assert!(buffer_row_string(&buffer, 2).contains(INPUT_LIMIT_ERROR));
    assert!(!buffer_row_string(&buffer, 2).contains("<path>"));
    composer.limit_error = false;
    let buffer = render_composer_buffer(&mut composer, 60, 3);
    assert!(buffer_row_string(&buffer, 2).contains("<path>"));
    composer.limit_error = true;
    composer.clear();
    assert!(!composer.limit_error);
    assert!(composer.argument_hint.is_empty());
}

#[test]
fn argument_hint_renders_sanitized_without_changing_submission() {
    let mut composer = Composer::new();
    composer.attr(
        Attribute::Custom(COMPOSER_TEXT_ATTR),
        AttrValue::String("/review ".into()),
    );
    composer.attr(
        Attribute::Custom(COMPOSER_ARGUMENT_HINT_ATTR),
        AttrValue::String("<path>\u{1b}[31m\nfocus".into()),
    );
    let buffer = render_composer_buffer(&mut composer, 30, 3);
    assert!(buffer_row_string(&buffer, 2).contains("<path> focus"));
    assert_eq!(composer.current_text(), "/review ");
    composer.clear();
    assert!(composer.argument_hint.is_empty());
}

#[test]
fn composer_renders_separator_chrome() {
    let mut composer = Composer::new();

    let buffer = render_composer_buffer(&mut composer, 12, 3);

    assert_eq!(buffer_row_string(&buffer, 0), "────────────");
    assert_eq!(buffer_row_string(&buffer, 1), ">           ");
    assert_eq!(buffer_row_string(&buffer, 2), "────────────");
}

#[test]
fn theme_change_preserves_borderless_separator_chrome() {
    let mut composer = Composer::new();
    composer.attr(
        Attribute::Custom(COMPOSER_THEME_ATTR),
        AttrValue::String("catppuccin".to_string()),
    );

    let buffer = render_composer_buffer(&mut composer, 12, 3);

    assert_eq!(buffer_row_string(&buffer, 0), "────────────");
    assert_eq!(buffer_row_string(&buffer, 1), ">           ");
    assert_eq!(buffer_row_string(&buffer, 2), "────────────");
}

#[test]
fn composer_inner_rows_use_plain_terminal_background() {
    let mut composer = Composer::new();

    let buffer = render_composer_buffer(&mut composer, 12, 3);

    assert_eq!(buffer_cell_bg(&buffer, 0, 1), ratatui::style::Color::Reset);
    assert_eq!(buffer_cell_bg(&buffer, 5, 1), ratatui::style::Color::Reset);
}

#[test]
fn textarea_has_no_title() {
    let composer = Composer::new();

    assert!(composer.query(Attribute::Title).is_none());
}

#[test]
fn multiline_composer_renders_first_line_prompt_and_indented_continuations() {
    let mut composer = Composer::new();
    for event in [
        key(Key::Char('a')),
        key(Key::Char('s')),
        key(Key::Char('d')),
        key(Key::Char('a')),
        key(Key::Char('s')),
        key(Key::Char('f')),
        key(Key::Char('f')),
        key(Key::Char('a')),
        key(Key::Char('s')),
        key_with_modifiers(Key::Enter, KeyModifiers::SHIFT),
        key(Key::Char('a')),
        key(Key::Char('s')),
        key(Key::Char('d')),
        key(Key::Char('a')),
        key(Key::Char('d')),
        key_with_modifiers(Key::Enter, KeyModifiers::SHIFT),
        key(Key::Char('q')),
        key(Key::Char('s')),
        key(Key::Char('d')),
        key(Key::Char('a')),
        key(Key::Char('f')),
        key(Key::Char('a')),
        key(Key::Char('s')),
        key(Key::Char('d')),
        key(Key::Char('g')),
        key(Key::Char('d')),
    ] {
        composer.on(&event);
    }

    let buffer = render_composer_buffer(&mut composer, 14, 5);

    assert_eq!(buffer_row_string(&buffer, 0), "──────────────");
    assert_eq!(buffer_row_string(&buffer, 1), "> asdasffas   ");
    assert_eq!(buffer_row_string(&buffer, 2), "  asdad       ");
    assert_eq!(buffer_row_string(&buffer, 3), "  qsdafasdgd  ");
    assert_eq!(buffer_row_string(&buffer, 4), "──────────────");
}

#[test]
fn control_a_and_e_move_to_line_boundaries() {
    let mut composer = Composer::new();
    composer.on(&key(Key::Char('h')));
    composer.on(&key(Key::Char('i')));

    assert_eq!(
        composer.on(&ctrl_key(Key::Char('a'))),
        Some(UiMsg::ComposerChanged(1))
    );
    composer.on(&key(Key::Char('X')));
    assert_eq!(composer_text(&composer), "Xhi");

    assert_eq!(
        composer.on(&ctrl_key(Key::Char('e'))),
        Some(UiMsg::ComposerChanged(1))
    );
    composer.on(&key(Key::Char('!')));
    assert_eq!(composer_text(&composer), "Xhi!");
}

#[test]
fn control_u_and_k_delete_to_line_boundaries() {
    let mut composer = Composer::new();
    for ch in "hello world".chars() {
        composer.on(&key(Key::Char(ch)));
    }

    assert_eq!(
        composer.on(&ctrl_key(Key::Char('u'))),
        Some(UiMsg::ComposerChanged(1))
    );
    assert!(composer_text(&composer).is_empty());

    for ch in "hello world".chars() {
        composer.on(&key(Key::Char(ch)));
    }
    composer.on(&ctrl_key(Key::Char('a')));

    assert_eq!(
        composer.on(&ctrl_key(Key::Char('k'))),
        Some(UiMsg::ComposerChanged(1))
    );
    assert!(composer_text(&composer).is_empty());
}

#[test]
fn control_y_yank_is_intentionally_not_supported() {
    let mut composer = Composer::new();
    for ch in "hello".chars() {
        composer.on(&key(Key::Char(ch)));
    }
    composer.on(&ctrl_key(Key::Char('u')));

    assert_eq!(composer.on(&ctrl_key(Key::Char('y'))), None);
    assert!(composer_text(&composer).is_empty());
}

#[test]
fn alt_word_bindings_move_and_delete_words() {
    let mut composer = Composer::new();
    for ch in "hello world".chars() {
        composer.on(&key(Key::Char(ch)));
    }

    assert_eq!(
        composer.on(&alt_key(Key::Char('b'))),
        Some(UiMsg::ComposerChanged(1))
    );
    composer.on(&key(Key::Char('X')));
    assert_eq!(composer_text(&composer), "hello Xworld");

    assert_eq!(
        composer.on(&alt_key(Key::Char('d'))),
        Some(UiMsg::ComposerChanged(1))
    );
    assert_eq!(composer_text(&composer), "hello X");
}

#[test]
fn paste_strips_terminal_control_sequences() {
    let mut composer = Composer::new();

    assert_eq!(
        composer.on(&Event::Paste("hi\u{1b}[31m!".to_string())),
        Some(UiMsg::ComposerChanged(1))
    );

    assert_eq!(composer_text(&composer), "hi!");
}

#[test]
fn active_non_file_picker_ignores_paste_and_modified_enter() {
    let mut composer = Composer::new();
    let _ = composer.perform(Cmd::Custom(COMPOSER_CMD_PICKER_ACTIVE));

    assert_eq!(composer.on(&Event::Paste("model".to_string())), None);
    assert_eq!(
        composer.on(&key_with_modifiers(Key::Enter, KeyModifiers::SHIFT)),
        None
    );
    assert_eq!(composer_text(&composer), "");
}

#[test]
fn typing_slash_from_empty_opens_command_picker() {
    let mut composer = Composer::new();

    assert_eq!(
        composer.on(&key(Key::Char('/'))),
        Some(UiMsg::OpenPicker(PickerKind::Commands))
    );
    assert!(composer_text(&composer).is_empty());
}

#[test]
fn typing_slash_inside_text_remains_normal_input() {
    let mut composer = Composer::new();
    composer.on(&key(Key::Char('a')));

    assert_eq!(
        composer.on(&key(Key::Char('/'))),
        Some(UiMsg::ComposerChanged(1))
    );
    assert_eq!(composer_text(&composer), "a/");
}

#[test]
fn typing_at_from_empty_opens_file_picker_and_inserts_at() {
    let mut composer = Composer::new();

    assert_eq!(
        composer.on(&key(Key::Char('@'))),
        Some(UiMsg::OpenPicker(PickerKind::Files))
    );
    assert_eq!(composer_text(&composer), "@");
}

#[test]
fn typing_at_after_space_opens_file_picker_and_inserts_at() {
    let mut composer = Composer::new();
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
    let mut composer = Composer::new();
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
    let mut composer = Composer::new();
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
    let mut composer = Composer::new();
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
    let mut composer = Composer::new();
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
    let mut composer = Composer::new();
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
    let mut composer = Composer::new();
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

    let _ = composer.perform(Cmd::Custom(COMPOSER_CMD_FILE_PICKER_ACTIVE));
    assert_eq!(
        composer.on(&key(Key::Backspace)),
        Some(UiMsg::FilePickerBackspace {
            line_count: 2,
            trigger_removed: true,
            query_changed: false,
        })
    );
}

#[test]
fn backward_word_hint_skips_trailing_whitespace() {
    assert_eq!(move_cursor_by_word("one two ", 8, false), 4);
}

#[test]
fn typing_at_inside_token_remains_normal_input() {
    let mut composer = Composer::new();
    composer.on(&key(Key::Char('a')));

    assert_eq!(
        composer.on(&key(Key::Char('@'))),
        Some(UiMsg::ComposerChanged(1))
    );
    assert_eq!(composer_text(&composer), "a@");
}

#[test]
fn typing_email_address_does_not_open_file_picker() {
    let mut composer = Composer::new();
    for ch in "name".chars() {
        composer.on(&key(Key::Char(ch)));
    }

    assert_eq!(
        composer.on(&key(Key::Char('@'))),
        Some(UiMsg::ComposerChanged(1))
    );
    for ch in "example.com".chars() {
        composer.on(&key(Key::Char(ch)));
    }

    assert_eq!(composer_text(&composer), "name@example.com");
}

#[test]
fn modified_enter_still_inserts_newline_instead_of_selecting_file() {
    let mut composer = Composer::new();
    composer.on(&key(Key::Char('@')));
    let _ = composer.perform(Cmd::Custom(COMPOSER_CMD_FILE_PICKER_ACTIVE));

    assert_eq!(
        composer.on(&key_with_modifiers(Key::Enter, KeyModifiers::SHIFT)),
        Some(UiMsg::ComposerChanged(2))
    );
    assert_eq!(composer_text(&composer), "@\n");
}

#[test]
fn typing_slash_at_start_position_opens_command_picker() {
    let mut composer = Composer::new();
    composer.on(&key(Key::Char('a')));
    composer.on(&ctrl_key(Key::Char('a')));

    assert_eq!(
        composer.on(&key(Key::Char('/'))),
        Some(UiMsg::OpenPicker(PickerKind::Commands))
    );
    assert_eq!(composer_text(&composer), "a");
}

#[test]
fn typing_slash_after_left_arrow_to_column_zero_opens_command_picker() {
    let mut composer = Composer::new();
    composer.on(&key(Key::Char('a')));
    composer.on(&key(Key::Left));

    assert_eq!(
        composer.on(&key(Key::Char('/'))),
        Some(UiMsg::OpenPicker(PickerKind::Commands))
    );
    assert_eq!(composer_text(&composer), "a");
}

#[test]
fn typing_slash_after_home_then_delete_still_opens_command_picker() {
    let mut composer = Composer::new();
    for ch in "ab".chars() {
        composer.on(&key(Key::Char(ch)));
    }
    composer.on(&key(Key::Home));
    composer.on(&key(Key::Delete));

    assert_eq!(
        composer.on(&key(Key::Char('/'))),
        Some(UiMsg::OpenPicker(PickerKind::Commands))
    );
    assert_eq!(composer_text(&composer), "b");
}

#[test]
fn typing_question_mark_from_empty_opens_help() {
    let mut composer = Composer::new();

    assert_eq!(
        composer.on(&key(Key::Char('?'))),
        Some(UiMsg::OpenPicker(PickerKind::Help))
    );
    assert!(composer_text(&composer).is_empty());
}

#[test]
fn typing_question_mark_in_ordinary_text_remains_normal_input() {
    let mut composer = Composer::new();
    composer.on(&key(Key::Char('a')));

    assert_eq!(
        composer.on(&key(Key::Char('?'))),
        Some(UiMsg::ComposerChanged(1))
    );
    assert_eq!(composer_text(&composer), "a?");
}

#[test]
fn active_picker_consumes_filter_and_navigation_keys() {
    let mut composer = Composer::new();
    let _ = composer.perform(Cmd::Custom(COMPOSER_CMD_PICKER_ACTIVE));

    assert_eq!(
        composer.on(&key(Key::Char('m'))),
        Some(UiMsg::PickerAppend('m'))
    );
    assert_eq!(composer.on(&key(Key::Down)), Some(UiMsg::PickerMoveNext));
    assert_eq!(composer.on(&key(Key::Up)), Some(UiMsg::PickerMovePrevious));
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
    let mut composer = Composer::new();
    composer.on(&key(Key::Char('@')));
    let _ = composer.perform(Cmd::Custom(COMPOSER_CMD_FILE_PICKER_ACTIVE));

    assert_eq!(
        composer.on(&key(Key::Char('s'))),
        Some(UiMsg::FilePickerAppend {
            ch: 's',
            line_count: 1
        })
    );
    assert_eq!(
        composer.on(&key(Key::Char('r'))),
        Some(UiMsg::FilePickerAppend {
            ch: 'r',
            line_count: 1
        })
    );

    assert_eq!(composer_text(&composer), "@sr");
}

#[test]
fn active_file_picker_paste_keeps_sanitized_query_in_composer_text() {
    let mut composer = Composer::new();
    composer.on(&key(Key::Char('@')));
    let _ = composer.perform(Cmd::Custom(COMPOSER_CMD_FILE_PICKER_ACTIVE));

    assert_eq!(
        composer.on(&Event::Paste("tests\u{1b}[31m main".to_string())),
        Some(UiMsg::FilePickerPaste {
            text: "tests main".to_string(),
            line_count: 1,
        })
    );
    assert_eq!(composer_text(&composer), "@tests main");
}

#[test]
fn file_reference_replacement_spans_multi_word_query() {
    let mut composer = Composer::new();
    for ch in "@tests main".chars() {
        composer.on(&key(Key::Char(ch)));
    }

    composer.attr(
        Attribute::Custom(COMPOSER_FILE_REFERENCE_REPLACEMENT_ATTR),
        AttrValue::String("tests/main.rs".to_string()),
    );

    assert_eq!(composer_text(&composer), "@tests/main.rs ");
}

#[test]
fn file_reference_replacement_quotes_unquoted_path_terminators() {
    let mut composer = Composer::new();
    composer.on(&key(Key::Char('@')));

    composer.attr(
        Attribute::Custom(COMPOSER_FILE_REFERENCE_REPLACEMENT_ATTR),
        AttrValue::String("report,final.rs".to_string()),
    );

    assert_eq!(composer_text(&composer), "@\"report,final.rs\" ");
}

#[test]
fn active_file_picker_backspace_updates_composer_text() {
    let mut composer = Composer::new();
    composer.on(&key(Key::Char('@')));
    let _ = composer.perform(Cmd::Custom(COMPOSER_CMD_FILE_PICKER_ACTIVE));
    composer.on(&key(Key::Char('s')));

    assert_eq!(
        composer.on(&key(Key::Backspace)),
        Some(UiMsg::FilePickerBackspace {
            line_count: 1,
            trigger_removed: false,
            query_changed: true,
        })
    );

    assert_eq!(composer_text(&composer), "@");
}

#[test]
fn active_picker_treats_ctrl_c_as_close_only() {
    let mut composer = Composer::new();
    let _ = composer.perform(Cmd::Custom(COMPOSER_CMD_PICKER_ACTIVE));

    assert_eq!(
        composer.on(&ctrl_key(Key::Char('c'))),
        Some(UiMsg::PickerClose)
    );
}

#[test]
fn theme_change_preserves_slash_picker_start_detection() {
    let mut composer = Composer::new();
    composer.on(&key(Key::Char('a')));
    composer.on(&ctrl_key(Key::Char('a')));

    composer.attr(
        Attribute::Custom(COMPOSER_THEME_ATTR),
        AttrValue::String("catppuccin".to_string()),
    );

    assert_eq!(
        composer.on(&key(Key::Char('/'))),
        Some(UiMsg::OpenPicker(PickerKind::Commands))
    );
    assert_eq!(composer_text(&composer), "a");
}

fn slash_edit(composer: &mut Composer, text: &str, cursor: usize) {
    composer.attr(
        Attribute::Custom(COMPOSER_SET_TEXT_CURSOR_ATTR),
        AttrValue::Payload(tuirealm::props::PropPayload::Pair((
            tuirealm::props::PropValue::Str(text.into()),
            tuirealm::props::PropValue::Usize(cursor),
        ))),
    );
}

#[test]
fn slash_edit_attr_sets_text_and_leaves_the_cursor_after_the_command() {
    let mut composer = Composer::new();
    composer.on(&Event::Paste("stale".into()));

    slash_edit(&mut composer, "/help foo", 6);
    assert_eq!(composer.current_text(), "/help foo");
    composer.on(&key(Key::Char('X')));
    assert_eq!(composer.current_text(), "/help Xfoo");
}

#[test]
fn set_text_cursor_attr_places_the_cursor_from_either_edge() {
    for (cursor, expected) in [
        (0, "Xabcdef"),
        (2, "abXcdef"),
        (5, "abcdeXf"),
        (6, "abcdefX"),
    ] {
        let mut composer = Composer::new();
        slash_edit(&mut composer, "abcdef", cursor);
        composer.on(&key(Key::Char('X')));
        assert_eq!(composer.current_text(), expected, "cursor {cursor}");
    }
}

#[test]
fn slash_edit_attr_restores_text_with_the_cursor_at_the_start() {
    let mut composer = Composer::new();
    slash_edit(&mut composer, "foo", 0);
    composer.on(&key(Key::Char('Y')));
    composer.on(&key(Key::Char('Z')));
    assert_eq!(composer.current_text(), "YZfoo");

    slash_edit(&mut composer, "", 0);
    assert_eq!(composer.current_text(), "");
}

fn type_two_lines(composer: &mut Composer) {
    for ch in "top".chars() {
        composer.on(&key(Key::Char(ch)));
    }
    composer.on(&key_with_modifiers(Key::Enter, KeyModifiers::SHIFT));
    for ch in "word".chars() {
        composer.on(&key(Key::Char(ch)));
    }
}

#[test]
fn up_on_a_single_line_draft_asks_for_an_older_entry() {
    let mut composer = Composer::new();
    for ch in "hello".chars() {
        composer.on(&key(Key::Char(ch)));
    }

    assert_eq!(composer.on(&key(Key::Up)), Some(UiMsg::HistoryOlder));
    assert_eq!(composer_text(&composer), "hello");
    assert_eq!(
        composer.on(&ctrl_key(Key::Char('p'))),
        Some(UiMsg::HistoryOlder)
    );
}

#[test]
fn up_in_a_multi_line_draft_moves_before_asking_for_an_older_entry() {
    let mut composer = Composer::new();
    type_two_lines(&mut composer);

    assert_eq!(composer.on(&key(Key::Up)), Some(UiMsg::ComposerChanged(2)));
    composer.on(&key(Key::Char('X')));
    assert_eq!(
        composer_text(&composer),
        "topX\nword",
        "Up moved to line one"
    );
    assert_eq!(composer.on(&key(Key::Up)), Some(UiMsg::HistoryOlder));
}

#[test]
fn a_word_jump_across_a_blank_line_leaves_the_cursor_unknown_so_up_never_recalls() {
    let mut composer = Composer::new();
    for text in ["abc", "", "def"] {
        for ch in text.chars() {
            composer.on(&key(Key::Char(ch)));
        }
        if text != "def" {
            composer.on(&key_with_modifiers(Key::Enter, KeyModifiers::SHIFT));
        }
    }
    composer.on(&alt_key(Key::Char('b')));
    composer.on(&alt_key(Key::Char('b')));

    assert_ne!(composer.on(&key(Key::Up)), Some(UiMsg::HistoryOlder));
    assert_ne!(
        composer.on(&key(Key::Down)),
        Some(UiMsg::HistoryNewer {
            agents_shortcut: true
        })
    );
}

#[test]
fn down_in_a_multi_line_draft_moves_before_asking_for_a_newer_entry() {
    let mut composer = Composer::new();
    type_two_lines(&mut composer);
    composer.on(&key(Key::Up));

    assert_eq!(
        composer.on(&key(Key::Down)),
        Some(UiMsg::ComposerChanged(2))
    );
    composer.on(&key(Key::Char('X')));
    assert_eq!(
        composer_text(&composer),
        "top\nworXd",
        "Down moved to line two"
    );
    assert_eq!(
        composer.on(&key(Key::Down)),
        Some(UiMsg::HistoryNewer {
            agents_shortcut: true
        })
    );
}

#[test]
fn history_still_works_after_a_delete_word_that_deleted_nothing() {
    for delete_word in [
        ctrl_key(Key::Char('w')),
        key_with_modifiers(Key::Backspace, KeyModifiers::ALT),
    ] {
        let mut composer = Composer::new();
        type_two_lines(&mut composer);
        composer.on(&key(Key::Up));
        composer.on(&ctrl_key(Key::Char('a')));

        composer.on(&delete_word);

        assert_eq!(composer_text(&composer), "top\nword", "nothing to delete");
        assert_eq!(composer.on(&key(Key::Up)), Some(UiMsg::HistoryOlder));
    }
}

#[test]
fn modified_arrows_do_not_ask_for_history() {
    let mut composer = Composer::new();

    for modifiers in [
        KeyModifiers::SHIFT,
        KeyModifiers::ALT,
        KeyModifiers::CONTROL,
    ] {
        for code in [Key::Up, Key::Down] {
            assert_ne!(
                composer.on(&key_with_modifiers(code, modifiers)),
                Some(UiMsg::HistoryOlder)
            );
            assert!(!matches!(
                composer.on(&key_with_modifiers(code, modifiers)),
                Some(UiMsg::HistoryNewer { .. })
            ));
        }
    }
}

#[test]
fn only_plain_down_carries_the_agents_shortcut() {
    let mut composer = Composer::new();

    assert_eq!(
        composer.on(&key(Key::Down)),
        Some(UiMsg::HistoryNewer {
            agents_shortcut: true
        })
    );
    assert_eq!(
        composer.on(&ctrl_key(Key::Char('n'))),
        Some(UiMsg::HistoryNewer {
            agents_shortcut: false
        })
    );
}

#[test]
fn history_intents_are_not_sent_by_the_note_editor_or_a_locked_composer() {
    let mut notes = Composer::note_editor(default_theme());
    notes.on(&key(Key::Char('x')));
    assert_ne!(notes.on(&key(Key::Up)), Some(UiMsg::HistoryOlder));
    assert!(!matches!(
        notes.on(&key(Key::Down)),
        Some(UiMsg::HistoryNewer { .. })
    ));

    let mut locked = Composer::new();
    locked.attr(
        Attribute::Custom(COMPOSER_LOCKED_ATTR),
        AttrValue::Flag(true),
    );
    assert_eq!(locked.on(&key(Key::Up)), None);
    assert_eq!(locked.on(&key(Key::Down)), None);
}
