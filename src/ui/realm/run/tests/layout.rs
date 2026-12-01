use super::*;

#[test]
fn validation_model_can_hold_command_sink_and_agent_view_together() {
    let (command_tx, mut command_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("", TurnStatus::Streaming));

    let mut model = Runtime::<RealmTerminal>::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_command_sink(command_tx),
    )
    .unwrap();
    model.publish_unsynced(session);

    model.submit_composer("hello".to_string());
    assert!(matches!(
        command_rx.try_recv().unwrap(),
        Command::SubmitComposer { text, .. } if text == "hello"
    ));
    model.observe_agent();
    assert_eq!(model.turn_summary(), TurnSummary::Streaming);
}

#[test]
fn process_realm_messages_updates_model_without_old_msg_channel() {
    let mut model =
        Runtime::<RealmTerminal>::new_test(RuntimeOpts::test(crate::ui::theme::default_theme()))
            .unwrap();

    model.process_realm_messages(vec![UiMsg::Tick]);
    model.request_quit();

    assert!(model.quit());
}

#[test]
fn idle_activity_is_blank_and_status_bar_shows_the_model() {
    let model =
        Runtime::<RealmTerminal>::new_test(RuntimeOpts::test(crate::ui::theme::default_theme()))
            .unwrap();

    assert_eq!(activity_text(&model), "");
    assert_eq!(status_text(&model), "  Model: openai/gpt-5.5");
}

#[test]
fn composer_height_tracks_text_line_count() {
    let mut model =
        Runtime::<RealmTerminal>::new_test(RuntimeOpts::test(crate::ui::theme::default_theme()))
            .unwrap();

    assert_eq!(
        measured(
            24,
            model.composer_store.borrow().line_count() as u16,
            false,
            None
        )
        .composer_height,
        3
    );
    let msg =
        model
            .app
            .get_component_mut(&Id::Composer)
            .unwrap()
            .on(&tuirealm::event::Event::Keyboard(
                tuirealm::event::KeyEvent {
                    code: tuirealm::event::Key::Char('a'),
                    modifiers: tuirealm::event::KeyModifiers::NONE,
                },
            ));
    model.process_realm_messages(msg.into_iter().collect());
    let msg =
        model
            .app
            .get_component_mut(&Id::Composer)
            .unwrap()
            .on(&tuirealm::event::Event::Keyboard(
                tuirealm::event::KeyEvent {
                    code: tuirealm::event::Key::Enter,
                    modifiers: tuirealm::event::KeyModifiers::SHIFT,
                },
            ));
    model.process_realm_messages(msg.into_iter().collect());

    assert_eq!(
        measured(
            24,
            model.composer_store.borrow().line_count() as u16,
            false,
            None
        )
        .composer_height,
        4
    );
}

#[test]
fn composer_height_uses_available_layout_space() {
    assert_eq!(measured(24, 30, false, None).composer_height, 20);
}

#[test]
fn composer_height_keeps_minimum_for_small_viewports() {
    assert_eq!(measured(4, 30, false, None).composer_height, 3);
}

#[test]
fn layout_metrics_use_full_terminal_height_cap() {
    let metrics = measured(10, 30, false, None);

    assert_eq!(metrics.viewport_height, 10);
    assert_eq!(metrics.stream_height, 1);
    assert_eq!(metrics.stream_composer_gap_height, 1);
    assert_eq!(metrics.activity_height, 0);
    assert_eq!(metrics.status_height, 1);
    assert_eq!(metrics.mode_line_height, 1);
    assert_eq!(metrics.composer_height, 6);
}

#[test]
fn layout_areas_order_stream_composer_status_mode_line() {
    let metrics = measured(10, 2, false, None);
    let areas = metrics.areas(ratatui::layout::Rect::new(
        0,
        0,
        80,
        metrics.viewport_height,
    ));

    assert_eq!(areas.stream.y, 0);
    assert_eq!(areas.activity.height, 0);
    assert_eq!(areas.composer.y, areas.stream.bottom() + 1);
    assert_eq!(areas.status.y, areas.composer.bottom());
    assert_eq!(areas.mode_line.y, areas.status.bottom());
    assert_eq!(areas.mode_line.height, 1);
    assert_eq!(areas.mode_line.bottom(), metrics.viewport_height);
}

#[test]
fn layout_areas_insert_activity_row_while_streaming() {
    let metrics = measured(10, 2, true, None);
    let areas = metrics.areas(ratatui::layout::Rect::new(
        0,
        0,
        80,
        metrics.viewport_height,
    ));

    assert_eq!(areas.stream.y, 0);
    assert_eq!(areas.activity.height, 1);
    assert_eq!(areas.activity.y, areas.stream.bottom() + 1);
    assert_eq!(areas.composer.y, areas.activity.bottom());
    assert_eq!(areas.status.y, areas.composer.bottom());
}
