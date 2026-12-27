use super::*;
use crate::agent::types::LiveChange;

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
    let (mut model, mut rx) = sink_model();
    model.publish(Session::default());
    let id = submit_pasted(&mut model, &mut rx, "/clear");

    // The Daemon seats this Client on a fresh root and answers the attach with its Snapshot.
    let fresh = Session::default();
    rx.reply_to_submission(
        id,
        crate::ui::store::test_support::accepted(Outcome::NewSession {
            session_id: Some(fresh.id()),
        }),
    );
    let publisher = model.publisher.as_mut().unwrap();
    publisher
        .live
        .edit_for_test(|current| *current.live_mut() = Default::default());
    publisher.publish(&fresh);
    model.agent.borrow_mut().drain_inbound();
    model.observe_session();

    assert_eq!(model.composer_text(), "");
    assert_eq!(model.agent.borrow().select(Session::id), Some(fresh.id()));
}

#[test]
fn an_interrupted_turn_stays_interrupted_when_a_publish_changes_nothing() {
    let (mut model, _rx) = sink_model();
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
    let (mut model, mut rx) = sink_model();
    model.publish(Session::default());
    submit_pasted(&mut model, &mut rx, "hello");
    ctrl_c(&mut model);
    assert_eq!(activity_text(&model), "interrupted");

    let child = viewport_child(model.root().as_ref().unwrap(), "Reviewer");
    model.publish_child(child);

    assert_eq!(activity_text(&model), "interrupted");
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
    let (mut model, _rx) = sink_model();
    let base = Session::default();
    model.publish(base.clone());
    assert_eq!(model.app.focus(), Some(&Id::Composer));

    model.publish(session_awaiting(
        base,
        vec![simple_call(uuid::Uuid::new_v4(), "Run")],
    ));

    assert!(crate::ui::store::agent::waiting_kind(model.agent.borrow().state()).is_some());
    assert_eq!(model.app.focus(), Some(&Id::Approval));
}

#[test]
fn published_mode_drives_the_mode_line_and_a_blank_mode_changes_nothing() {
    let mut model = Runtime::<RealmTerminal>::new_test(RuntimeOpts::test(
        crate::ui::components::theme::default_theme(),
    ))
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
fn an_identical_failure_after_a_resubmit_is_shown_again_even_if_a_version_was_skipped() {
    let failure = || {
        vec![crate::agent::protocol::PreparationFailure {
            token: "@missing".into(),
            reason: crate::agent::protocol::PreparationFailureReason::MissingFile,
        }]
    };
    let mut model = Runtime::<RealmTerminal>::new_test(RuntimeOpts::test(
        crate::ui::components::theme::default_theme(),
    ))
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

/// Publishes a change that is unrelated to submissions, so the UI re-observes the Session.
fn republish_unrelated(model: &mut Runtime<FakeTerminal>, times: usize) {
    for _ in 0..times {
        publish_unrelated_change(model);
    }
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

    // /quit quits once.
    let (mut model, mut rx) = sink_model();
    let id = submit_pasted(&mut model, &mut rx, "/quit");
    model.accept_submission(&rx, id, Outcome::Exit);
    assert!(model.quit());
    model.ui.borrow_mut().dispatch(UiAction::Quit(false));
    republish_unrelated(&mut model, 3);
    assert!(!model.quit());

    // /clear clears the draft once; what the user types afterwards stays.
    let (mut model, mut rx) = sink_model();
    let id = submit_pasted(&mut model, &mut rx, "/clear");
    model.accept_submission(&rx, id, Outcome::NewSession { session_id: None });
    assert_eq!(model.composer_text(), "");
    type_text(&mut model, "fresh");
    republish_unrelated(&mut model, 3);
    assert_eq!(model.composer_text(), "fresh");
}
