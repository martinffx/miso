use super::*;

#[test]
fn mode_line_starts_with_the_current_mode() {
    let model = idle_model();

    assert_eq!(
        mode_line_text(&model),
        "  ⏵⏵ code mode (shift+tab to cycle)"
    );
}

#[test]
fn mode_changed_updates_the_mode_line() {
    let mut model = idle_model();

    model.update_published(|session| session.live_mut().set_mode("plan"));

    assert_eq!(
        mode_line_text(&model),
        "  ⏵⏵ plan mode (shift+tab to cycle)"
    );
}

fn idle_model_with_clock() -> (Runtime<RealmTerminal>, FakeClock) {
    let clock = FakeClock::new();
    let model = Runtime::<RealmTerminal>::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_clock(clock.clock()),
    )
    .unwrap();
    (model, clock)
}

#[test]
fn ticks_inside_the_window_keep_the_exit_prompt() {
    let (mut model, clock) = idle_model_with_clock();
    ctrl_c(&mut model);

    clock.advance(Duration::from_millis(1499));
    model.handle_event(vec![(UiMsg::Tick)]);

    assert_eq!(mode_line_text(&model), "  Press Ctrl-C again to exit");
}

#[test]
fn ticks_past_the_window_restore_the_mode_line() {
    let (mut model, clock) = idle_model_with_clock();
    ctrl_c(&mut model);

    clock.advance(Duration::from_millis(1500));
    model.handle_event(vec![(UiMsg::Tick)]);

    assert_eq!(
        mode_line_text(&model),
        "  ⏵⏵ code mode (shift+tab to cycle)"
    );
}

#[test]
fn a_second_press_inside_the_window_quits() {
    let (mut model, clock) = idle_model_with_clock();
    ctrl_c(&mut model);

    clock.advance(Duration::from_millis(1499));
    ctrl_c(&mut model);

    assert!(model.quit());
}

#[test]
fn a_press_after_the_window_arms_again_instead_of_quitting() {
    let (mut model, clock) = idle_model_with_clock();
    ctrl_c(&mut model);

    clock.advance(Duration::from_millis(1500));
    ctrl_c(&mut model);

    assert!(!model.quit());
    assert_eq!(mode_line_text(&model), "  Press Ctrl-C again to exit");
}

#[test]
fn editing_the_composer_disarms_the_exit_prompt() {
    let mut model = idle_model();
    ctrl_c(&mut model);

    send_key(&mut model, tuirealm::event::Key::Char('x'));
    send_key(&mut model, tuirealm::event::Key::Backspace);

    assert_eq!(
        mode_line_text(&model),
        "  ⏵⏵ code mode (shift+tab to cycle)"
    );
    ctrl_c(&mut model);
    assert!(!model.quit(), "the next press must arm again, not quit");
}

#[test]
fn running_a_built_in_from_the_command_picker_disarms_the_exit_prompt() {
    let (tx, _rx) = crate::ui::store::test_support::command_channel();
    let mut model = Runtime::<RealmTerminal>::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    ctrl_c(&mut model);
    assert_eq!(mode_line_text(&model), "  Press Ctrl-C again to exit");

    send_key(&mut model, tuirealm::event::Key::Char('/'));
    send_key(&mut model, tuirealm::event::Key::Enter);

    assert_eq!(
        mode_line_text(&model),
        "  ⏵⏵ code mode (shift+tab to cycle)"
    );
}

#[test]
fn clearing_the_draft_with_ctrl_c_leaves_no_exit_prompt() {
    let mut model = idle_model();
    send_key(&mut model, tuirealm::event::Key::Char('x'));

    ctrl_c(&mut model);

    assert_eq!(model.composer_text(), "");
    assert_eq!(
        mode_line_text(&model),
        "  ⏵⏵ code mode (shift+tab to cycle)"
    );
}

#[test]
fn submitting_disarms_the_exit_prompt() {
    let mut model = idle_model();
    ctrl_c(&mut model);

    model.submit_composer("hello".to_string());

    assert_eq!(
        mode_line_text(&model),
        "  ⏵⏵ code mode (shift+tab to cycle)"
    );
}

#[test]
fn a_mode_change_while_armed_shows_once_the_window_ends() {
    let (mut model, clock) = idle_model_with_clock();
    ctrl_c(&mut model);

    model.update_published(|session| session.live_mut().set_mode("plan"));
    assert_eq!(mode_line_text(&model), "  Press Ctrl-C again to exit");

    clock.advance(Duration::from_millis(1500));
    model.handle_event(vec![(UiMsg::Tick)]);
    assert_eq!(
        mode_line_text(&model),
        "  ⏵⏵ plan mode (shift+tab to cycle)"
    );
}

#[test]
fn interrupt_while_streaming_does_not_arm_the_exit_prompt() {
    let mut model = idle_model();
    start_work(&mut model);

    ctrl_c(&mut model);

    assert_eq!(
        mode_line_text(&model),
        "  ⏵⏵ code mode (shift+tab to cycle)"
    );
}

#[test]
fn interrupt_with_a_non_empty_composer_does_not_arm_the_exit_prompt() {
    let mut model = idle_model();
    model
        .app
        .get_component_mut(&Id::Composer)
        .unwrap()
        .on(&tuirealm::event::Event::Paste("draft".into()));

    ctrl_c(&mut model);

    assert_eq!(model.composer_text(), "");
    assert_eq!(
        mode_line_text(&model),
        "  ⏵⏵ code mode (shift+tab to cycle)"
    );
    ctrl_c(&mut model);
    assert_eq!(mode_line_text(&model), "  Press Ctrl-C again to exit");
    assert!(!model.quit());
}

#[test]
fn theme_change_keeps_the_mode_line_text() {
    let mut model = idle_model();

    model.apply_theme("catppuccin");

    assert_eq!(
        mode_line_text(&model),
        "  ⏵⏵ code mode (shift+tab to cycle)"
    );
}

#[test]
fn input_limit_error_reaches_the_activity_row_without_waiting_for_a_tick() {
    let (tx, mut rx) = crate::ui::store::test_support::command_channel();
    let mut model = Runtime::<RealmTerminal>::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();

    // The Composer refuses over-long text itself; the Agent owns what it is sent otherwise, and
    // a built-in run from a picker reaches it unchanged.
    model.submit(
        "x".repeat(crate::input_limits::MAX_USER_INPUT_CHARS + 1),
        SubmissionSource::Picker,
    );
    let Action::SubmitComposer { submission_id, .. } = rx.try_recv().unwrap() else {
        panic!("submission");
    };
    model.fail_published(
        &rx,
        submission_id,
        crate::agent::protocol::SubmissionError::TooLarge.into(),
    );

    assert_eq!(
        activity_text(&model),
        format!("error: {}", crate::input_limits::INPUT_LIMIT_ERROR)
    );
    assert!(model.activity_row_props().visible());
}

#[test]
fn esc_on_an_idle_empty_composer_neither_arms_nor_quits() {
    let mut model = idle_model();

    esc(&mut model);
    esc(&mut model);

    assert!(!model.quit());
    assert_eq!(
        mode_line_text(&model),
        "  ⏵⏵ code mode (shift+tab to cycle)"
    );
}

#[test]
fn esc_inside_the_exit_window_does_not_confirm_the_exit() {
    let mut model = idle_model();
    ctrl_c(&mut model);

    esc(&mut model);

    assert!(!model.quit());
    assert_eq!(mode_line_text(&model), "  Press Ctrl-C again to exit");
    ctrl_c(&mut model);
    assert!(model.quit());
}

#[test]
fn esc_still_cancels_active_work() {
    let (tx, mut rx) = crate::ui::store::test_support::command_channel();
    let mut model = Runtime::<RealmTerminal>::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    start_work(&mut model);

    esc(&mut model);

    assert_eq!(
        rx.try_recv_to().unwrap(),
        (
            model.agent.borrow().root().unwrap().id(),
            crate::ui::store::test_support::cancel_of(model.agent.borrow().root().unwrap())
        )
    );
    assert_eq!(activity_text(&model), "interrupted");
}

#[test]
fn esc_still_clears_a_draft() {
    let mut model = idle_model();
    model
        .app
        .get_component_mut(&Id::Composer)
        .unwrap()
        .on(&tuirealm::event::Event::Paste("draft".into()));

    esc(&mut model);

    assert_eq!(model.composer_text(), "");
    assert!(!model.quit());
}
