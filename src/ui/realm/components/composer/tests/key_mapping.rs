use super::*;

#[test]
fn locked_composer_preserves_text_and_only_allows_interrupt() {
    let (mut composer, mut rx, fixture) = rooted_sending_composer();
    composer.on(&Event::Paste("submitted".into()));
    composer
        .agent
        .borrow_mut()
        .submit("submitted".into(), SubmissionSource::Picker)
        .unwrap();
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
        None
    );
    // The awaited submission is active work: the interrupt cancels it.
    let root = fixture.live.session().id();
    let sent: Vec<_> = std::iter::from_fn(|| rx.try_recv_to().ok()).collect();
    assert_eq!(
        sent.last(),
        Some(&(
            root,
            crate::ui::store::test_support::cancel_of(fixture.live.session())
        ))
    );
    assert_eq!(composer_text(&composer), "submitted");
    assert_eq!(draft(&composer), "submitted");
}

#[test]
fn key_to_action_maps_all_bindings() {
    assert_eq!(
        key_to_action(&key_event(Key::Enter, KeyModifiers::SHIFT)),
        Some(ComposerAction::Edit(EditAction::Newline))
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
        Some(ComposerAction::Edit(EditAction::Move(Direction::Left)))
    );
    assert_eq!(
        key_to_action(&key_event(Key::Char('f'), KeyModifiers::CONTROL)),
        Some(ComposerAction::Edit(EditAction::Move(Direction::Right)))
    );
    assert_eq!(
        key_to_action(&key_event(Key::Char('a'), KeyModifiers::CONTROL)),
        Some(ComposerAction::Edit(EditAction::GoTo(Position::Begin)))
    );
    assert_eq!(
        key_to_action(&key_event(Key::Char('e'), KeyModifiers::CONTROL)),
        Some(ComposerAction::Edit(EditAction::GoTo(Position::End)))
    );
    assert_eq!(
        key_to_action(&key_event(Key::Char('k'), KeyModifiers::CONTROL)),
        Some(ComposerAction::Edit(EditAction::DelLineByEnd))
    );
    assert_eq!(
        key_to_action(&key_event(Key::Char('u'), KeyModifiers::CONTROL)),
        Some(ComposerAction::Edit(EditAction::DelLineByHead))
    );
    assert_eq!(
        key_to_action(&key_event(Key::Char('w'), KeyModifiers::CONTROL)),
        Some(ComposerAction::Edit(EditAction::DelWord))
    );
    assert_eq!(
        key_to_action(&key_event(Key::Char('b'), KeyModifiers::ALT)),
        Some(ComposerAction::Edit(EditAction::MoveWordBack))
    );
    assert_eq!(
        key_to_action(&key_event(Key::Char('f'), KeyModifiers::ALT)),
        Some(ComposerAction::Edit(EditAction::MoveWordForward))
    );
    assert_eq!(
        key_to_action(&key_event(Key::Char('d'), KeyModifiers::ALT)),
        Some(ComposerAction::Edit(EditAction::DelNextWord))
    );
    assert_eq!(
        key_to_action(&key_event(Key::Backspace, KeyModifiers::ALT)),
        Some(ComposerAction::Edit(EditAction::DelWord))
    );
    assert_eq!(
        key_to_action(&key_event(Key::Esc, KeyModifiers::NONE)),
        Some(ComposerAction::Interrupt(InterruptSource::Esc))
    );
    assert_eq!(
        key_to_action(&key_event(Key::Backspace, KeyModifiers::NONE)),
        Some(ComposerAction::Edit(EditAction::Delete))
    );
    assert_eq!(
        key_to_action(&key_event(Key::Delete, KeyModifiers::NONE)),
        Some(ComposerAction::Edit(EditAction::Cancel))
    );
    assert_eq!(
        key_to_action(&key_event(Key::Left, KeyModifiers::NONE)),
        Some(ComposerAction::Edit(EditAction::Move(Direction::Left)))
    );
    assert_eq!(
        key_to_action(&key_event(Key::Right, KeyModifiers::NONE)),
        Some(ComposerAction::Edit(EditAction::Move(Direction::Right)))
    );
    assert_eq!(
        key_to_action(&key_event(Key::Up, KeyModifiers::NONE)),
        Some(ComposerAction::Edit(EditAction::Move(Direction::Up)))
    );
    assert_eq!(
        key_to_action(&key_event(Key::Down, KeyModifiers::NONE)),
        Some(ComposerAction::Edit(EditAction::Move(Direction::Down)))
    );
    assert_eq!(
        key_to_action(&key_event(Key::Home, KeyModifiers::NONE)),
        Some(ComposerAction::Edit(EditAction::GoTo(Position::Begin)))
    );
    assert_eq!(
        key_to_action(&key_event(Key::End, KeyModifiers::NONE)),
        Some(ComposerAction::Edit(EditAction::GoTo(Position::End)))
    );
    assert_eq!(
        key_to_action(&key_event(Key::Tab, KeyModifiers::NONE)),
        Some(ComposerAction::Edit(EditAction::Type('\t')))
    );
    assert_eq!(
        key_to_action(&key_event(Key::BackTab, KeyModifiers::SHIFT)),
        Some(ComposerAction::CycleMode)
    );
    assert_eq!(
        key_to_action(&key_event(Key::Char('a'), KeyModifiers::NONE)),
        Some(ComposerAction::Edit(EditAction::Type('a')))
    );
    assert_eq!(
        key_to_action(&key_event(Key::Char('A'), KeyModifiers::SHIFT)),
        Some(ComposerAction::Edit(EditAction::Type('A')))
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
