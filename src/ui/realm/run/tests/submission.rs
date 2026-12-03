use super::*;
use crate::agent::types::apply_decider;

#[test]
fn restoration_waits_for_acceptance_and_deduplicates_delivery() {
    let (tx, mut rx) = crate::ui::store::test_support::command_channel();
    let mut model = Runtime::<RealmTerminal>::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    model
        .app
        .get_component_mut(&Id::Composer)
        .unwrap()
        .on(&tuirealm::event::Event::Paste("submitted".into()));
    model.submit_composer("submitted".into());
    let Action::SubmitComposer { submission_id, .. } = rx.try_recv().unwrap() else {
        panic!("expected SubmitComposer");
    };
    let mut restored = Session::default();
    for text in ["first", "second"] {
        let turn_id = apply_decider(&mut restored, |s| {
            s.create_pending_user_turn(UserMessage::new(text))
        })
        .unwrap();
        apply_decider(&mut restored, |s| s.reject_user_turn(turn_id)).unwrap();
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
    model.accept_submission(
        &rx,
        submission_id,
        crate::agent::protocol::Outcome::UserTurn,
    );
    assert_eq!(model.composer_text(), "first\n\nsecond");
    assert_eq!(
        rx.try_recv().unwrap(),
        Action::AcknowledgeRestoration {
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
fn rejected_submission_preserves_draft_before_buffered_restoration() {
    let (tx, mut rx) = crate::ui::store::test_support::command_channel();
    let mut model = Runtime::<RealmTerminal>::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    model
        .app
        .get_component_mut(&Id::Composer)
        .unwrap()
        .on(&tuirealm::event::Event::Paste("new draft".into()));
    model.submit_composer("new draft".into());
    let Action::SubmitComposer { submission_id, .. } = rx.try_recv().unwrap() else {
        panic!("expected SubmitComposer");
    };
    let mut restored = Session::default();
    let turn_id = apply_decider(&mut restored, |s| {
        s.create_pending_user_turn(UserMessage::new("old"))
    })
    .unwrap();
    apply_decider(&mut restored, |s| s.reject_user_turn(turn_id)).unwrap();
    model.publish(restored);
    model.reject_submission(
        &rx,
        submission_id,
        crate::agent::types::event::Rejection::NotIdle,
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
    let (tx, mut rx) = crate::ui::store::test_support::command_channel();
    let mut model = Runtime::<RealmTerminal>::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    let mut session = Session::default();
    apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("@file"))
    })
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
    assert!(model.activity_row_props().visible());
    ctrl_c(&mut model);
    assert_eq!(
        rx.try_recv_to().unwrap(),
        (
            model.agent.borrow().root().unwrap().id(),
            crate::ui::store::test_support::cancel_of(model.agent.borrow().root().unwrap())
        )
    );
    assert_eq!(model.composer_text(), "newer");
}

#[test]
fn submission_waits_for_matching_acceptance() {
    let (tx, mut rx) = crate::ui::store::test_support::command_channel();
    let mut model = Runtime::<RealmTerminal>::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    model
        .app
        .get_component_mut(&Id::Composer)
        .unwrap()
        .on(&tuirealm::event::Event::Paste("hello".into()));
    model.submit_composer("hello".into());
    let Action::SubmitComposer { submission_id, .. } = rx.try_recv().unwrap() else {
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
    send_key(&mut model, tuirealm::event::Key::Enter);
    assert!(rx.try_recv().is_err());
    model.accept_submission(
        &rx,
        submission_id,
        crate::agent::protocol::Outcome::UserTurn,
    );
    assert_eq!(model.composer_text(), "");
}

#[test]
fn submit_composer_sends_raw_text() {
    let (tx, mut rx) = crate::ui::store::test_support::command_channel();
    let mut model = Runtime::<RealmTerminal>::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();

    model.submit_composer("hello".to_string());

    assert!(matches!(
        rx.try_recv().unwrap(),
        Action::SubmitComposer { text, .. } if text == "hello"
    ));
    assert_eq!(activity_text(&model), "⠋ working...");
}

#[test]
fn submit_composer_preserves_input_and_surfaces_error_when_agent_channel_is_closed() {
    let (tx, rx) = crate::ui::store::test_support::command_channel();
    drop(rx);
    let mut model = Runtime::<RealmTerminal>::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    let composer = model.app.get_component_mut(&Id::Composer).unwrap();
    composer.on(&tuirealm::event::Event::Keyboard(
        tuirealm::event::KeyEvent {
            code: tuirealm::event::Key::Char('a'),
            modifiers: tuirealm::event::KeyModifiers::NONE,
        },
    ));

    model.submit_composer("a".to_string());

    assert!(!model.quit());
    assert_eq!(model.composer_text(), "a");
    assert_eq!(
        activity_text(&model),
        format!("error: {AGENT_COMMAND_CHANNEL_CLOSED_ERROR}")
    );
}

#[test]
fn accepted_submit_clears_and_refocuses_composer() {
    let (tx, mut rx) = crate::ui::store::test_support::command_channel();
    let mut model = Runtime::<RealmTerminal>::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    let composer = model.app.get_component_mut(&Id::Composer).unwrap();
    composer.on(&tuirealm::event::Event::Keyboard(
        tuirealm::event::KeyEvent {
            code: tuirealm::event::Key::Char('a'),
            modifiers: tuirealm::event::KeyModifiers::NONE,
        },
    ));

    model.submit_composer("a".to_string());
    let Action::SubmitComposer { submission_id, .. } = rx.try_recv().unwrap() else {
        panic!("expected SubmitComposer")
    };

    model.accept_submission(
        &rx,
        submission_id,
        crate::agent::protocol::Outcome::UserTurn,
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
    let (tx, mut rx) = crate::ui::store::test_support::command_channel();
    let mut model = Runtime::<RealmTerminal>::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    model.publish(Session::default());
    model.write_turn(TurnSummary::Streaming);

    ctrl_c(&mut model);

    assert_eq!(
        rx.try_recv_to().unwrap(),
        (
            model.agent.borrow().root().unwrap().id(),
            crate::ui::store::test_support::cancel_of(model.agent.borrow().root().unwrap())
        )
    );
    assert_eq!(model.turn_summary(), TurnSummary::Interrupted);
}

#[test]
fn interrupt_sends_cancel_when_waiting_for_tool_response() {
    let (tx, mut rx) = crate::ui::store::test_support::command_channel();
    let mut model = Runtime::<RealmTerminal>::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    model.publish(Session::default());
    model.write_turn(TurnSummary::AwaitingToolResponse);

    ctrl_c(&mut model);

    assert_eq!(
        rx.try_recv_to().unwrap(),
        (
            model.agent.borrow().root().unwrap().id(),
            crate::ui::store::test_support::cancel_of(model.agent.borrow().root().unwrap())
        )
    );
    assert_eq!(model.turn_summary(), TurnSummary::Interrupted);
}

#[test]
fn interrupt_idle_empty_prompts_then_quits_on_second_press() {
    let (tx, mut rx) = crate::ui::store::test_support::command_channel();
    let mut model = Runtime::<RealmTerminal>::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();

    ctrl_c(&mut model);

    assert!(rx.try_recv().is_err());
    assert_eq!(model.turn_summary(), TurnSummary::Idle);
    assert_eq!(mode_line_text(&model), "  Press Ctrl-C again to exit");
    assert!(!model.quit());

    ctrl_c(&mut model);

    assert!(model.quit());
}

#[test]
fn a_ready_turn_retained_after_a_provider_failure_does_not_block_exit() {
    let (tx, mut rx) = crate::ui::store::test_support::command_channel();
    let mut model = Runtime::<RealmTerminal>::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    let mut session = Session::default();
    let id = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("ok"))
    })
    .unwrap();
    apply_decider(&mut session, |s| s.mark_user_turn_ready(id)).unwrap();
    model.publish(session);
    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other("provider".into()))
    });

    ctrl_c(&mut model);

    assert!(rx.try_recv().is_err());
    assert_eq!(mode_line_text(&model), "  Press Ctrl-C again to exit");
    assert!(!model.quit());

    ctrl_c(&mut model);

    assert!(model.quit());
}

#[test]
fn interrupt_idle_non_empty_composer_clears_text() {
    let mut model =
        Runtime::<RealmTerminal>::new_test(RuntimeOpts::test(crate::ui::theme::default_theme()))
            .unwrap();
    let composer = model.app.get_component_mut(&Id::Composer).unwrap();
    composer.on(&tuirealm::event::Event::Keyboard(
        tuirealm::event::KeyEvent {
            code: tuirealm::event::Key::Char('a'),
            modifiers: tuirealm::event::KeyModifiers::NONE,
        },
    ));

    ctrl_c(&mut model);

    assert_eq!(model.composer_text(), "");
    assert!(!model.quit());
}

#[test]
fn a_submission_answered_failed_clears_the_draft_can_be_recalled_and_shows_why() {
    let (mut model, mut rx) = sink_model();
    let id = submit_pasted(&mut model, &mut rx, "taken");

    model.fail_submission(&rx, id, "disk full");

    assert_eq!(
        model.composer_text(),
        "",
        "the draft was taken like an acceptance"
    );
    assert_eq!(activity_text(&model), "error: disk full");
    send_key(&mut model, tuirealm::event::Key::Up);
    assert_eq!(model.composer_text(), "taken");
}
