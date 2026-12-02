use super::*;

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
