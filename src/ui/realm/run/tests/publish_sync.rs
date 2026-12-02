use super::*;
use crate::agent::types::LiveChange;
use crate::agent::types::apply_decider;
use crate::agent::types::apply_model;

/// What the Agent publishes on an accepted submission: no error, no preparation failures.
fn clear_submit_outcome(session: &Session) -> Session {
    session
        .apply_live(&LiveChange::Error(None))
        .apply_live(&LiveChange::PreparationFailed {
            submission_id: uuid::Uuid::new_v4(),
            failures: Vec::new(),
        })
}

#[test]
fn a_new_root_publish_and_its_acceptance_in_one_observation_unlock_the_composer() {
    use crate::agent::protocol::Outcome;
    let (mut model, mut rx) = drained_model();
    model.publish(Session::default());
    let id = submit_pasted(&mut model, &mut rx, "/clear");

    let fresh = Session::default();
    model.publish_unsynced(fresh.clone());
    rx.reply_to_submission(
        id,
        crate::ui::store::test_support::accepted(Outcome::NewSession),
    );
    model.observe_session();

    assert_eq!(model.composer_text(), "");
    assert_eq!(model.agent.borrow().select(Session::id), Some(fresh.id()));
}

#[test]
fn a_frame_with_an_unchanged_session_runs_no_sync_step() {
    let (mut model, mut rx) = sink_model();
    model.publish(Session::default());
    let id = submit_pasted(&mut model, &mut rx, "hello");
    model.accept_published(&rx, id, crate::agent::protocol::Outcome::UserTurn);
    assert_eq!(model.composer_text(), "");
    // Local state a sync step would overwrite: the typed text, and a turn summary the Session
    // does not know about.
    type_text(&mut model, "next");
    model.write_turn(TurnSummary::Streaming);

    model.observe_agent();
    model.observe_agent();
    model.update_published(|_| {});

    assert_eq!(model.composer_text(), "next");
    assert_eq!(model.turn_summary(), TurnSummary::Streaming);

    publish_unrelated_change(&mut model);
    assert_eq!(
        model.turn_summary(),
        TurnSummary::Streaming,
        "a publish that changes no turn input derives nothing"
    );

    append_assistant_turn(&mut model, "done");
    assert_ne!(model.turn_summary(), TurnSummary::Streaming);
}

#[test]
fn an_interrupted_turn_stays_interrupted_when_a_publish_changes_nothing() {
    let (mut model, _rx) = drained_model();
    model.publish(Session::default());
    model.write_turn(TurnSummary::Streaming);

    ctrl_c(&mut model);
    assert_eq!(model.turn_summary(), TurnSummary::Interrupted);

    model.update_published(|_| {});
    model.observe_agent();
    assert_eq!(model.turn_summary(), TurnSummary::Interrupted);

    publish_unrelated_change(&mut model);
    assert_eq!(model.turn_summary(), TurnSummary::Interrupted);

    append_assistant_turn(&mut model, "done");
    assert_ne!(model.turn_summary(), TurnSummary::Interrupted);
}

#[test]
fn ctrl_c_while_awaiting_with_an_idle_root_survives_a_child_publish() {
    let (mut model, mut rx) = drained_model();
    model.publish(Session::default());
    submit_pasted(&mut model, &mut rx, "hello");
    ctrl_c(&mut model);
    assert_eq!(activity_text(&model), "interrupted");

    model.publish_child(Session::default());

    assert_eq!(activity_text(&model), "interrupted");
}

#[test]
fn the_prompt_panel_stays_armed_across_frames_when_the_session_is_unchanged() {
    use std::time::Duration;
    let clock = FakeClock::new();
    let mut harness = UiHarness::with_clock(clock.clock());
    harness.model.set_prompt_dwell(Duration::from_millis(300));
    let root = harness.root(Session::default());
    harness.waiting(root, vec![simple_call(uuid::Uuid::new_v4(), "root call")]);
    harness.frame();
    clock.advance(Duration::from_millis(300));

    for _ in 0..3 {
        harness.model.observe_agent();
        harness.frame();
        clock.advance(Duration::from_millis(16));
    }

    harness.key(tuirealm::event::Key::Enter);
    assert_eq!(harness.commands().len(), 1);
}

#[test]
fn an_accepted_submission_clears_the_composer_once_when_the_same_session_is_published_twice() {
    let (mut model, mut rx) = sink_model();
    let id = submit_pasted(&mut model, &mut rx, "hello");
    model.accept_published(&rx, id, crate::agent::protocol::Outcome::UserTurn);
    assert_eq!(model.composer_text(), "");

    type_text(&mut model, "next");
    model.observe_agent();
    model.observe_agent();
    // A new Session version with the same outcome goes through the slice guard and is_awaiting.
    publish_unrelated_change(&mut model);

    assert_eq!(model.composer_text(), "next");
    assert!(rx.try_recv().is_err());
}

#[test]
fn a_restoration_is_inserted_once_across_later_publishes() {
    let (mut model, mut rx) = sink_model();
    let mut restored = Session::default();
    let turn_id = apply_decider(&mut restored, |s| {
        s.create_pending_user_turn(UserMessage::new("again"))
    })
    .unwrap();
    apply_decider(&mut restored, |s| s.reject_user_turn(turn_id)).unwrap();
    let session_id = restored.id();

    model.publish(restored.clone());
    assert_eq!(model.composer_text(), "again");
    assert_eq!(
        rx.try_recv().unwrap(),
        Action::AcknowledgeRestoration {
            session_id,
            turn_ids: vec![turn_id]
        }
    );

    // The Agent has not yet cleared the restoration: the same list arrives again, in a new
    // version of the Session and in an unrelated one.
    model.update_published(|session| session.live_mut().set_mode("plan"));
    republish_unrelated(&mut model, 2);
    model.publish(restored);
    assert_eq!(model.composer_text(), "again");
    assert!(rx.try_recv().is_err());
}

#[test]
fn a_new_session_id_resets_the_prompt_and_the_transcript() {
    let mut harness = UiHarness::new();
    let mut old = Session::default();
    old.turns_mut_for_test()
        .push(assistant_turn("old words", TurnStatus::Finalized));
    let root = harness.root(old);
    harness.waiting(root, vec![simple_call(uuid::Uuid::new_v4(), "old call")]);
    let frame = harness.frame();
    assert!(frame.contains("old call"), "{frame}");
    assert_eq!(harness.focus(), Some(Id::Approval));

    let mut new = Session::default();
    new.turns_mut_for_test()
        .push(assistant_turn("new words", TurnStatus::Finalized));
    harness.root(new);

    let frame = harness.frame();
    assert!(!frame.contains("old call"), "{frame}");
    assert_eq!(harness.focus(), Some(Id::Composer));
    // The new Session's turn reaches scrollback exactly once, however often it is drawn.
    harness.frame();
    let committed = |harness: &UiHarness| {
        harness
            .model
            .terminal
            .as_ref()
            .unwrap()
            .inserted
            .iter()
            .flatten()
            .filter(|line| line_texts(std::slice::from_ref(line))[0].contains("new words"))
            .count()
    };
    assert_eq!(committed(&harness), 1);
}

#[test]
fn the_prompt_stays_armed_across_an_unrelated_child_publish() {
    use std::time::Duration;
    let clock = FakeClock::new();
    let mut harness = UiHarness::with_clock(clock.clock());
    harness.model.set_prompt_dwell(Duration::from_millis(300));
    let root = harness.root(Session::default());
    let child = harness.child(root, viewport_child(&Session::default(), "Reviewer"));
    harness.waiting(root, vec![simple_call(uuid::Uuid::new_v4(), "root call")]);
    harness.frame();
    clock.advance(Duration::from_millis(300));

    harness.update_child(child, |session| {
        session
            .turns_mut_for_test()
            .push(assistant_turn("working", TurnStatus::Finalized));
    });
    harness.frame();

    harness.key(tuirealm::event::Key::Enter);
    assert_eq!(harness.commands().len(), 1);
}

#[test]
fn an_approval_decided_in_a_child_retires_the_prompt_once() {
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    let item = uuid::Uuid::new_v4();
    let child = harness.waiting_child(vec![simple_call(item, "child call")]);
    assert_eq!(harness.focus(), Some(Id::Approval));

    harness.clear_waiting(child);
    assert_eq!(harness.focus(), Some(Id::Composer));
    let frame = harness.frame();
    assert!(!frame.contains("child call"), "{frame}");

    // Later publishes neither bring it back nor retire anything twice.
    harness.update_child(child, |session| {
        session
            .turns_mut_for_test()
            .push(assistant_turn("done", TurnStatus::Finalized));
    });
    harness.model.observe_agent();
    assert_eq!(harness.focus(), Some(Id::Composer));
    assert!(!harness.frame().contains("child call"));
    assert!(harness.commands().is_empty());
}

#[test]
fn a_prompt_in_a_published_session_is_shown_without_any_event() {
    let (mut model, _rx) = drained_model();
    let base = Session::default();
    model.publish(base.clone());
    assert_eq!(model.app.focus(), Some(&Id::Composer));

    model.publish(session_awaiting(
        base,
        vec![simple_call(uuid::Uuid::new_v4(), "Run")],
    ));

    assert!(model.prompt_active());
    assert_eq!(model.app.focus(), Some(&Id::Approval));
}

#[test]
fn published_mode_drives_the_mode_line_and_a_blank_mode_changes_nothing() {
    let mut model =
        Runtime::<RealmTerminal>::new_test(RuntimeOpts::test(crate::ui::theme::default_theme()))
            .unwrap();
    assert_eq!(
        mode_line_text(&model),
        "  ⏵⏵ code mode (shift+tab to cycle)"
    );

    model.publish(Session::default());
    assert_eq!(
        mode_line_text(&model),
        "  ⏵⏵ code mode (shift+tab to cycle)"
    );

    model.update_published(|session| session.live_mut().set_mode("plan"));
    assert_eq!(
        mode_line_text(&model),
        "  ⏵⏵ plan mode (shift+tab to cycle)"
    );
}

#[test]
fn published_error_shows_until_it_is_cleared_by_the_next_submit() {
    let mut model =
        Runtime::<RealmTerminal>::new_test(RuntimeOpts::test(crate::ui::theme::default_theme()))
            .unwrap();
    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other("boom".into()))
    });
    assert_eq!(model.turn_summary(), TurnSummary::Error("boom".into()));

    // Later publishes do not wipe it.
    model.update_published(|session| apply_model(session, "openai/other".parse().unwrap()));
    assert_eq!(model.turn_summary(), TurnSummary::Error("boom".into()));

    model.update_published(|session| *session = clear_submit_outcome(session));
    assert!(!matches!(model.turn_summary(), TurnSummary::Error(_)));
}

#[test]
fn published_preparation_failures_are_shown_once() {
    let mut model =
        Runtime::<RealmTerminal>::new_test(RuntimeOpts::test(crate::ui::theme::default_theme()))
            .unwrap();
    model.update_published(|session| {
        session.live_mut().set_preparation_failures(
            uuid::Uuid::new_v4(),
            vec![crate::agent::protocol::PreparationFailure {
                token: "@missing".into(),
                reason: crate::agent::protocol::PreparationFailureReason::MissingFile,
            }],
        )
    });
    assert_eq!(
        model.turn_summary(),
        TurnSummary::Error("@missing: file not found".into())
    );

    // Dismissed (the next submit does this): the same batch is not reported again.
    model.dispatch_turn(TurnAction::Notice(None));
    model.write_turn(TurnSummary::Idle);
    model.update_published(|session| apply_model(session, "openai/other".parse().unwrap()));
    assert_eq!(model.turn_summary(), TurnSummary::Idle);
}

#[test]
fn a_published_failure_stays_shown_when_the_session_changes() {
    let mut model =
        Runtime::<RealmTerminal>::new_test(RuntimeOpts::test(crate::ui::theme::default_theme()))
            .unwrap();
    model.update_published(|session| {
        session.live_mut().set_preparation_failures(
            uuid::Uuid::new_v4(),
            vec![crate::agent::protocol::PreparationFailure {
                token: "@missing".into(),
                reason: crate::agent::protocol::PreparationFailureReason::MissingFile,
            }],
        )
    });
    let shown = TurnSummary::Error("@missing: file not found".into());
    assert_eq!(model.turn_summary(), shown);

    // Unrelated publishes (progress, an acknowledgment, a model change) do not wipe it.
    model.update_published(|session| apply_model(session, "openai/other".parse().unwrap()));
    publish_unrelated_change(&mut model);
    assert_eq!(model.turn_summary(), shown);
}

#[test]
fn an_identical_failure_after_a_resubmit_is_shown_again_even_if_a_version_was_skipped() {
    let failure = || {
        vec![crate::agent::protocol::PreparationFailure {
            token: "@missing".into(),
            reason: crate::agent::protocol::PreparationFailureReason::MissingFile,
        }]
    };
    let mut model =
        Runtime::<RealmTerminal>::new_test(RuntimeOpts::test(crate::ui::theme::default_theme()))
            .unwrap();
    model.update_published(|session| {
        session
            .live_mut()
            .set_preparation_failures(uuid::Uuid::new_v4(), failure())
    });
    assert_eq!(
        model.turn_summary(),
        TurnSummary::Error("@missing: file not found".into())
    );
    model.dispatch_turn(TurnAction::Notice(None));
    model.write_turn(TurnSummary::Idle);

    // The Agent clears the failures on submit and reports the same ones again; the UI only
    // ever sees the final version.
    model.update_published(|session| {
        *session = clear_submit_outcome(session);
        session
            .live_mut()
            .set_preparation_failures(uuid::Uuid::new_v4(), failure());
    });
    assert_eq!(
        model.turn_summary(),
        TurnSummary::Error("@missing: file not found".into())
    );
}

#[test]
fn a_failed_submission_message_stays_shown_when_the_session_changes() {
    let (mut model, mut rx) = sink_model();
    let id = submit_pasted(&mut model, &mut rx, "rejected");
    model.fail_published(
        &rx,
        id,
        crate::agent::protocol::AgentError::Other("nope".into()),
    );
    assert_eq!(activity_text(&model), "error: nope");
    republish_unrelated(&mut model, 3);
    assert_eq!(activity_text(&model), "error: nope");
}

/// Publishes a change that is unrelated to submissions, so the UI re-observes the Session.
fn republish_unrelated(model: &mut Runtime<FakeTerminal>, times: usize) {
    for _ in 0..times {
        publish_unrelated_change(model);
    }
}

#[test]
fn accepted_user_turn_clears_the_composer_once_across_many_frames() {
    let (mut model, mut rx) = sink_model();
    let id = submit_pasted(&mut model, &mut rx, "hello");
    model.accept_published(&rx, id, crate::agent::protocol::Outcome::UserTurn);
    assert_eq!(model.composer_text(), "");

    // The user types again; the same outcome stays in the Session for many more frames.
    type_text(&mut model, "next");
    republish_unrelated(&mut model, 5);
    assert_eq!(model.composer_text(), "next");
    assert!(rx.try_recv().is_err());
}

#[test]
fn failed_submission_unlocks_the_composer_and_shows_the_error_once() {
    let (mut model, mut rx) = sink_model();
    let id = submit_pasted(&mut model, &mut rx, "rejected");
    model.fail_published(
        &rx,
        id,
        crate::agent::protocol::AgentError::Other("nope".into()),
    );
    assert_eq!(model.composer_text(), "rejected");
    assert_eq!(activity_text(&model), "error: nope");

    // The draft is editable again, and the stale outcome does not lock or re-report it.
    model.dispatch_turn(TurnAction::Notice(None));
    model.write_turn(TurnSummary::Idle);
    type_text(&mut model, "!");
    republish_unrelated(&mut model, 3);
    assert_eq!(model.composer_text(), "rejected!");
    assert_eq!(model.turn_summary(), TurnSummary::Idle);
}

#[test]
fn builtin_providers_config_exit_and_clear_act_exactly_once() {
    use crate::agent::protocol::Outcome;

    // The providers picker opens once; after it is closed, later frames do not reopen it.
    let (mut model, mut rx) = sink_model();
    model.publish(Session::default());
    let id = submit_pasted(&mut model, &mut rx, "/provider");
    let closed = rendered_picker(&mut model);
    accept(&mut model, &rx, id, Outcome::Providers(Vec::new()));
    assert_ne!(rendered_picker(&mut model), closed);
    send_key(&mut model, tuirealm::event::Key::Esc);
    let after_close = rendered_picker(&mut model);
    republish_unrelated(&mut model, 3);
    assert_eq!(rendered_picker(&mut model), after_close);

    // The permissions panel opens once.
    let (mut model, mut rx) = sink_model();
    paste_text(&mut model, "/permissions");
    send_key(&mut model, tuirealm::event::Key::Enter);
    assert!(rx.try_recv().is_err());
    assert!(model.permissions_open());
    model.ui.borrow_mut().dispatch(UiAction::ClosePermissions);
    republish_unrelated(&mut model, 3);
    assert!(!model.permissions_open());

    // /exit quits once.
    let (mut model, mut rx) = sink_model();
    let id = submit_pasted(&mut model, &mut rx, "/exit");
    model.accept_published(&rx, id, Outcome::Exit);
    assert!(model.quit());
    model.ui.borrow_mut().dispatch(UiAction::Quit(false));
    republish_unrelated(&mut model, 3);
    assert!(!model.quit());

    // /clear clears the draft once; what the user types afterwards stays.
    let (mut model, mut rx) = sink_model();
    let id = submit_pasted(&mut model, &mut rx, "/clear");
    model.accept_published(&rx, id, Outcome::NewSession);
    assert_eq!(model.composer_text(), "");
    type_text(&mut model, "fresh");
    republish_unrelated(&mut model, 3);
    assert_eq!(model.composer_text(), "fresh");
}
