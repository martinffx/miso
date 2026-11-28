use super::*;

#[test]
fn validation_app_mounts_initial_components() {
    let app = Model::<RealmTerminal>::validation_app().unwrap();

    assert!(app.mounted(&Id::Composer));
    assert!(app.mounted(&Id::GlobalEvents));
    assert_eq!(app.focus(), Some(&Id::Composer));
}

#[test]
fn run_restores_terminal_when_initial_view_fails() {
    let terminal = FakeTerminal {
        fail_draw: true,
        ..FakeTerminal::default()
    };
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();

    let result = model.run();

    assert!(result.is_err());
    assert!(model.terminal.as_ref().unwrap().restored);
}

#[test]
fn startup_banner_is_inserted_once_before_first_view() {
    let terminal = FakeTerminal {
        last_height: 24,
        ..FakeTerminal::default()
    };
    let mut model =
        Model::new_test(ModelOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal))
            .unwrap();

    model.insert_startup_banner_once();
    model.insert_startup_banner_once();

    let terminal = model.terminal.as_ref().unwrap();
    assert_eq!(terminal.inserted.len(), 1);
    let inserted = line_texts(&terminal.inserted[0]);
    assert_eq!(inserted[0], "");
    assert!(inserted[1].contains("version: 0.1.0"));
    assert!(
        inserted
            .iter()
            .any(|line| line.contains("run unsandboxed with full OS authority"))
    );
    assert!(inserted[2].contains("provider: openai_oauth"));
    assert!(inserted[4].contains("cwd: ."));
    assert!(inserted[5].contains("theme: default"));
    assert_eq!(inserted.last().cloned(), Some(String::new()));
}

#[test]
fn current_theme_name_tracks_configured_theme() {
    let model = Model::<RealmTerminal>::new_test(ModelOpts {
        agent: AgentStore::detached(),
        clock: system_clock(),
        terminal: None,
        theme: crate::ui::theme::dracula_theme(),
        selection_metadata: StartupSelectionMetadata {
            skills: Arc::default(),
            current_theme: "dracula".to_string(),
            ..StartupSelectionMetadata::default()
        },
    })
    .unwrap();

    assert_eq!(model.current_theme_name(), "dracula");
}

#[test]
fn apply_theme_updates_current_theme_name() {
    let mut model =
        Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
            .unwrap();

    model.apply_theme("solarized");

    assert_eq!(model.current_theme_name(), "solarized");
}

#[test]
fn update_handles_quit() {
    let mut model =
        Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
            .unwrap();

    model.update(crate::ui::realm::types::UiMsg::Quit);
    assert!(model.quit());
}

#[test]
fn status_changes_on_submit_snapshot_interrupt_and_error() {
    let mut model =
        Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
            .unwrap();

    model.update(UiMsg::SubmitComposer("hello".to_string()));
    assert_eq!(activity_text(&model), "⠋ working...");
    assert_no_exception_in_status_bar(&model);

    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("done", TurnStatus::Finalized));
    model.publish(session);
    assert_no_exception_in_status_bar(&model);

    model.write_turn(TurnSummary::Streaming);
    model.update(UiMsg::Interrupt(InterruptSource::CtrlC));
    assert_eq!(activity_text(&model), "interrupted");
    assert!(model.activity_visible());
    assert_no_exception_in_status_bar(&model);

    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other(
                "boom".to_string(),
            ))
    });
    assert_eq!(activity_text(&model), "error: boom");
    assert!(model.activity_visible());
    assert_no_exception_in_status_bar(&model);
}

#[test]
fn error_text_in_the_activity_row_is_sanitized() {
    let mut model =
        Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
            .unwrap();

    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other(
                "bo\u{1b}[31mom".to_string(),
            ))
    });

    assert_eq!(activity_text(&model), "error: boom");
}

#[test]
fn activity_row_hides_after_the_next_submit() {
    let mut model =
        Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
            .unwrap();
    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other(
                "boom".to_string(),
            ))
    });
    assert_eq!(activity_text(&model), "error: boom");

    model.update(UiMsg::SubmitComposer("again".to_string()));

    assert_eq!(activity_text(&model), "⠋ working...");
    assert!(!activity_text(&model).contains("error"));
}

#[test]
fn activity_text_spins_while_streaming() {
    let clock = FakeClock::new();
    let mut model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_clock(clock.clock()),
    )
    .unwrap();
    model.update(UiMsg::SubmitComposer("hello".to_string()));
    let first = activity_text(&model);

    clock.advance(Duration::from_millis(249));
    model.begin_frame();
    let inside = activity_text(&model);
    clock.advance(Duration::from_millis(1));
    model.begin_frame();
    let second = activity_text(&model);

    assert_eq!(first, "⠋ working...");
    assert_eq!(inside, "⠋ working...");
    assert_eq!(second, "⠙ working...");
}

#[test]
fn model_dispatches_existing_agent_command_protocol() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();

    model.agent.borrow_mut().dispatch(Command::SubmitComposer {
        submission_id: uuid::Uuid::nil(),
        text: "hello".into(),
    });
    model.agent.borrow_mut().dispatch(Command::Cancel);

    assert_eq!(
        rx.try_recv().unwrap(),
        Command::SubmitComposer {
            submission_id: uuid::Uuid::nil(),
            text: "hello".into(),
        }
    );
    assert_eq!(rx.try_recv().unwrap(), Command::Cancel);
}

#[test]
fn observe_agent_updates_model_from_the_published_session() {
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("", TurnStatus::Streaming));
    let mut model =
        Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
            .unwrap();
    model.publish_unsynced(session.clone());

    model.observe_agent();

    assert_eq!(live_text(&model), "");
    assert_eq!(activity_text(&model), "⠋ working...");
}

#[test]
fn disconnect_after_submission_failure_keeps_draft_available() {
    let (command_tx, mut command_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(command_tx),
    )
    .unwrap();
    model
        .app
        .get_component_mut(&Id::Composer)
        .unwrap()
        .on(&tuirealm::event::Event::Paste("keep me".into()));
    model.update(UiMsg::SubmitComposer("keep me".into()));
    let Command::SubmitComposer { submission_id, .. } = command_rx.try_recv().unwrap() else {
        panic!("expected SubmitComposer");
    };
    model.fail_published(
        submission_id,
        crate::agent::protocol::AgentError::Other("disk full".into()),
    );
    model.disconnect_agent();
    drop(command_rx);
    model.observe_agent();
    assert!(!model.quit());
    assert_eq!(model.composer_text(), "keep me");
    assert_eq!(activity_text(&model), "error: disk full");
    model
        .app
        .get_component_mut(&Id::Composer)
        .unwrap()
        .on(&tuirealm::event::Event::Paste("!".into()));
    assert_eq!(model.composer_text(), "keep me!");
    model.update(UiMsg::Interrupt(InterruptSource::CtrlC));
    assert_eq!(model.composer_text(), "");
}

#[test]
fn agent_closed_quits_when_the_agent_is_gone() {
    let mut model =
        Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
            .unwrap();

    model.disconnect_agent();

    assert!(model.quit());
}
