use super::*;

#[test]
fn restoration_waits_for_acceptance_and_deduplicates_delivery() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    model
        .app
        .get_component_mut(&Id::Composer)
        .unwrap()
        .on(&tuirealm::event::Event::Paste("submitted".into()));
    model.update(UiMsg::SubmitComposer("submitted".into()));
    let Command::SubmitComposer { submission_id, .. } = rx.try_recv().unwrap() else {
        panic!("expected SubmitComposer");
    };
    let mut restored = Session::default();
    for text in ["first", "second"] {
        let turn_id = restored
            .create_pending_user_turn(UserMessage::new(text))
            .unwrap();
        restored.reject_user_turn(turn_id).unwrap();
    }
    let session_id = restored.id();
    let turn_ids: Vec<_> = restored
        .pending_restorations()
        .iter()
        .map(|turn| turn.turn_id)
        .collect();
    model.publish(restored.clone());
    // The Composer is global: delayed delivery still belongs to its original session.
    assert_eq!(model.composer_text(), "submitted");
    assert!(rx.try_recv().is_err());
    model.accept_published(
        submission_id,
        crate::agent::protocol::AcceptedSubmission::UserTurn,
    );
    assert_eq!(model.composer_text(), "first\n\nsecond");
    assert_eq!(
        rx.try_recv().unwrap(),
        Command::AcknowledgeRestoration {
            session_id,
            turn_ids: turn_ids.clone()
        }
    );
    // The same restorations published again are neither inserted nor acknowledged twice.
    model.publish(restored);
    assert_eq!(model.composer_text(), "first\n\nsecond");
    assert!(rx.try_recv().is_err());
}

#[test]
fn failed_submission_preserves_draft_before_buffered_restoration() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    model
        .app
        .get_component_mut(&Id::Composer)
        .unwrap()
        .on(&tuirealm::event::Event::Paste("new draft".into()));
    model.update(UiMsg::SubmitComposer("new draft".into()));
    let Command::SubmitComposer { submission_id, .. } = rx.try_recv().unwrap() else {
        panic!("expected SubmitComposer");
    };
    let mut restored = Session::default();
    let turn_id = restored
        .create_pending_user_turn(UserMessage::new("old"))
        .unwrap();
    restored.reject_user_turn(turn_id).unwrap();
    model.publish(restored);
    model.fail_published(
        submission_id,
        crate::agent::protocol::AgentError::Other("disk full".into()),
    );
    assert_eq!(model.composer_text(), "old\n\nnew draft");
    model
        .app
        .get_component_mut(&Id::Composer)
        .unwrap()
        .on(&tuirealm::event::Event::Paste("!".into()));
    assert_eq!(model.composer_text(), "old\n\nnew draft!");
}

#[test]
fn materializing_after_provider_error_still_cancels_and_preserves_draft() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    let mut session = Session::default();
    session
        .create_pending_user_turn(UserMessage::new("@file"))
        .unwrap();
    let Turn::User(user) = &mut session.turns_mut_for_test()[0] else {
        panic!("user");
    };
    user.set_status_for_test(UserTurnStatus::Materializing);
    model.publish(session);
    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other("provider".into()))
    });
    model
        .app
        .get_component_mut(&Id::Composer)
        .unwrap()
        .on(&tuirealm::event::Event::Paste("newer".into()));
    assert_eq!(activity_text(&model), "Reading files...");
    assert!(model.activity_visible());
    model.update(UiMsg::Interrupt(InterruptSource::CtrlC));
    assert_eq!(rx.try_recv().unwrap(), Command::Cancel);
    assert_eq!(model.composer_text(), "newer");
}

#[test]
fn submission_waits_for_matching_acceptance() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    model
        .app
        .get_component_mut(&Id::Composer)
        .unwrap()
        .on(&tuirealm::event::Event::Paste("hello".into()));
    model.update(UiMsg::SubmitComposer("hello".into()));
    let Command::SubmitComposer { submission_id, .. } = rx.try_recv().unwrap() else {
        panic!("expected SubmitComposer");
    };
    assert_eq!(model.composer_text(), "hello");
    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other(
                "previous provider failed".into(),
            ))
    });
    model
        .app
        .get_component_mut(&Id::Composer)
        .unwrap()
        .on(&tuirealm::event::Event::Paste("ignored".into()));
    assert_eq!(model.composer_text(), "hello");
    model.update(UiMsg::SubmitComposer("duplicate".into()));
    assert!(rx.try_recv().is_err());
    model.accept_published(
        uuid::Uuid::new_v4(),
        crate::agent::protocol::AcceptedSubmission::UserTurn,
    );
    assert_eq!(model.composer_text(), "hello");
    model.accept_published(
        submission_id,
        crate::agent::protocol::AcceptedSubmission::UserTurn,
    );
    assert_eq!(model.composer_text(), "");
}

#[test]
fn submit_composer_sends_raw_text() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();

    model.update(UiMsg::SubmitComposer("hello".to_string()));

    assert!(matches!(
        rx.try_recv().unwrap(),
        Command::SubmitComposer { text, .. } if text == "hello"
    ));
    assert_eq!(activity_text(&model), "⠋ working...");
}

#[test]
fn submit_composer_preserves_input_and_surfaces_error_when_agent_channel_is_closed() {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    drop(rx);
    let mut model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    let composer = model.app.get_component_mut(&Id::Composer).unwrap();
    composer.on(&tuirealm::event::Event::Keyboard(
        tuirealm::event::KeyEvent {
            code: tuirealm::event::Key::Char('a'),
            modifiers: tuirealm::event::KeyModifiers::NONE,
        },
    ));

    model.update(UiMsg::SubmitComposer("a".to_string()));

    assert!(!model.quit());
    assert_eq!(model.composer_text(), "a");
    assert_eq!(
        activity_text(&model),
        format!("error: {AGENT_COMMAND_CHANNEL_CLOSED_ERROR}")
    );
}

#[test]
fn accepted_submit_clears_and_refocuses_composer() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    let composer = model.app.get_component_mut(&Id::Composer).unwrap();
    composer.on(&tuirealm::event::Event::Keyboard(
        tuirealm::event::KeyEvent {
            code: tuirealm::event::Key::Char('a'),
            modifiers: tuirealm::event::KeyModifiers::NONE,
        },
    ));

    model.update(UiMsg::SubmitComposer("a".to_string()));
    let Command::SubmitComposer { submission_id, .. } = rx.try_recv().unwrap() else {
        panic!("expected SubmitComposer")
    };

    model.accept_published(
        submission_id,
        crate::agent::protocol::AcceptedSubmission::UserTurn,
    );
    assert_eq!(model.composer_text(), "");
    assert_eq!(model.app.focus(), Some(&Id::Composer));
    assert!(
        model
            .app
            .query(&Id::Composer, Attribute::Focus)
            .unwrap()
            .unwrap()
            .as_ref()
            .unwrap_flag()
    );
}

#[test]
fn interrupt_sends_cancel_when_work_is_active() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    model.write_turn(TurnSummary::Streaming);

    model.update(UiMsg::Interrupt(InterruptSource::CtrlC));

    assert_eq!(rx.try_recv().unwrap(), Command::Cancel);
    assert_eq!(model.turn_summary(), TurnSummary::Interrupted);
}

#[test]
fn interrupt_sends_cancel_when_waiting_for_tool_response() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    model.write_turn(TurnSummary::AwaitingToolResponse);

    model.update(UiMsg::Interrupt(InterruptSource::CtrlC));

    assert_eq!(rx.try_recv().unwrap(), Command::Cancel);
    assert_eq!(model.turn_summary(), TurnSummary::Interrupted);
}

#[test]
fn interrupt_idle_empty_prompts_then_quits_on_second_press() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();

    model.update(UiMsg::Interrupt(InterruptSource::CtrlC));

    assert!(rx.try_recv().is_err());
    assert_eq!(model.turn_summary(), TurnSummary::Idle);
    assert_eq!(mode_line_text(&model), "  Press Ctrl-C again to exit");
    assert!(!model.quit());

    model.update(UiMsg::Interrupt(InterruptSource::CtrlC));

    assert!(model.quit());
}

#[test]
fn a_ready_turn_retained_after_a_provider_failure_does_not_block_exit() {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut model = Model::<RealmTerminal>::new_test(
        ModelOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    let mut session = Session::default();
    let id = session
        .create_pending_user_turn(UserMessage::new("ok"))
        .unwrap();
    session.mark_user_turn_ready(id).unwrap();
    model.publish(session);
    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other("provider".into()))
    });

    model.update(ctrl_c());

    assert!(rx.try_recv().is_err());
    assert_eq!(mode_line_text(&model), "  Press Ctrl-C again to exit");
    assert!(!model.quit());

    model.update(ctrl_c());

    assert!(model.quit());
}

#[test]
fn interrupt_idle_non_empty_composer_clears_text() {
    let mut model =
        Model::<RealmTerminal>::new_test(ModelOpts::test(crate::ui::theme::default_theme()))
            .unwrap();
    let composer = model.app.get_component_mut(&Id::Composer).unwrap();
    composer.on(&tuirealm::event::Event::Keyboard(
        tuirealm::event::KeyEvent {
            code: tuirealm::event::Key::Char('a'),
            modifiers: tuirealm::event::KeyModifiers::NONE,
        },
    ));

    model.update(UiMsg::Interrupt(InterruptSource::CtrlC));

    assert_eq!(model.composer_text(), "");
    assert!(!model.quit());
}
