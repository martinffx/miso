use super::*;

#[test]
fn selecting_file_reference_replaces_active_token_without_submitting() {
    let clock = FakeClock::new();
    let mut model = Runtime::<FakeTerminal>::new_test(
        RuntimeOpts::test(miso_core::config::ThemeName::Default)
            .with_clock(clock.clock())
            .with_terminal(FakeTerminal {
                screen_height: Some(24),
                ..Default::default()
            }),
    )
    .unwrap();
    let mut rx = model.receiver();

    type_text(&mut model, "@sr");
    finish_file_search(&mut model, &["src/main.rs"]);
    clock.advance(Duration::from_millis(500));
    send_key(&mut model, tuirealm::event::Key::Enter);
    // The blink restarts: shown, and a full period passes before it hides again.
    assert!(cursor_shown(&mut model));
    clock.advance(Duration::from_millis(250));
    assert!(cursor_shown(&mut model));

    assert_eq!(model.composer_text(), "@src/main.rs ");
    assert!(
        model
            .ui
            .borrow()
            .select(miso_ui_store::ui::picker_open)
            .is_none(),
        "selecting a file reference must close the Files picker"
    );
    assert!(
        model
            .app
            .query(&Id::Composer, Attribute::Focus)
            .unwrap()
            .unwrap()
            .as_ref()
            .unwrap_flag()
    );
    assert!(rx.try_recv().is_err());
}

#[test]
fn picker_state_changes_do_not_affect_the_transcript_projection() {
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("hello", TurnStatus::Finalized));
    let mut model = Runtime::<FakeTerminal>::new_test(
        RuntimeOpts::test(miso_core::config::ThemeName::Default).with_terminal(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        }),
    )
    .unwrap();
    model.publish(session);
    let before = line_texts(&model.exit_rows());

    type_text(&mut model, "/");
    send_key(&mut model, tuirealm::event::Key::Esc);

    assert_eq!(line_texts(&model.exit_rows()), before);
}
