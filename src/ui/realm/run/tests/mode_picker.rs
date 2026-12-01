use super::*;

#[test]
fn mode_picker_includes_modes_and_starts_on_current_mode() {
    let mut opts =
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_terminal(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        });
    opts.selection_metadata
        .modes
        .push(ModeCatalogEntry::new("review", "Review"));
    opts.selection_metadata.current_mode = "plan".to_string();
    let mut model = Runtime::new_test(opts).unwrap();

    open_picker(&mut model, PickerKind::Modes);

    let rows = rendered_picker(&mut model);
    let positions: Vec<_> = ["Code", "Plan", "Review"]
        .iter()
        .map(|label| {
            rows.iter()
                .position(|row| row.contains(label))
                .unwrap_or_else(|| panic!("{label} row visible in picker:\n{rows:?}"))
        })
        .collect();
    assert!(
        positions.windows(2).all(|pair| pair[0] < pair[1]),
        "modes must list in catalog order:\n{rows:?}"
    );
    assert!(
        rows[positions[1]].starts_with(crate::ui::realm::slash::render::PICKER_HIGHLIGHT_SYMBOL),
        "the current mode (plan) must start selected:\n{rows:?}"
    );
}

#[test]
fn mode_selection_sends_set_mode_and_waits_for_acknowledgement() {
    let (tx, mut rx) = crate::ui::store::test_support::command_channel();
    let mut model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme())
            .with_command_sink(tx)
            .with_terminal(FakeTerminal {
                screen_height: Some(24),
                ..Default::default()
            }),
    )
    .unwrap();
    open_picker(&mut model, PickerKind::Modes);
    send_key(&mut model, tuirealm::event::Key::Down);

    send_key(&mut model, tuirealm::event::Key::Enter);

    assert_eq!(rx.try_recv().unwrap(), Action::SetMode("plan".to_string()));
    assert!(
        !frame_text(&mut model).contains("prompt mode"),
        "PickerSelect must close the mode picker"
    );
    assert_eq!(current_mode(&model), "code");

    model.update_published(|session| session.live_mut().set_mode("plan"));

    assert_eq!(current_mode(&model), "plan");
}

#[test]
fn cycle_mode_sends_next_mode_without_submitting_composer_text() {
    let (tx, mut rx) = crate::ui::store::test_support::command_channel();
    let mut model = Runtime::<RealmTerminal>::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();

    send_key(&mut model, tuirealm::event::Key::BackTab);

    assert_eq!(rx.try_recv().unwrap(), Action::SetMode("plan".to_string()));
    assert!(rx.try_recv().is_err());
    assert_eq!(current_mode(&model), "code");
}

#[test]
fn cycle_mode_wraps_around_to_first_mode() {
    let (tx, mut rx) = crate::ui::store::test_support::command_channel();
    let mut model = Runtime::<RealmTerminal>::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    model.update_published(|session| session.live_mut().set_mode("plan"));

    send_key(&mut model, tuirealm::event::Key::BackTab);

    assert_eq!(rx.try_recv().unwrap(), Action::SetMode("code".to_string()));
}

#[test]
fn cycle_mode_is_ignored_while_picker_is_open() {
    let (tx, mut rx) = crate::ui::store::test_support::command_channel();
    let mut model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme())
            .with_command_sink(tx)
            .with_terminal(FakeTerminal {
                screen_height: Some(24),
                ..Default::default()
            }),
    )
    .unwrap();
    open_picker(&mut model, PickerKind::Modes);
    let before = frame_text(&mut model);

    send_key(&mut model, tuirealm::event::Key::BackTab);

    assert!(rx.try_recv().is_err());
    assert_eq!(
        frame_text(&mut model),
        before,
        "CycleMode must be a no-op while the mode picker is open"
    );
}

fn current_mode<T: MisoTerminal>(model: &Runtime<T>) -> String {
    crate::ui::store::agent::mode(
        &model.agent.borrow(),
        &model.selection_metadata.current_mode,
    )
}
