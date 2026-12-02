use super::*;

fn preparation_failure() -> Vec<crate::agent::protocol::PreparationFailure> {
    vec![crate::agent::protocol::PreparationFailure {
        token: "@missing".into(),
        reason: crate::agent::protocol::PreparationFailureReason::MissingFile,
    }]
}

#[test]
fn an_interrupt_survives_an_unrelated_child_publish() {
    let (mut model, _rx) = drained_model();
    model.publish(streaming_root());
    ctrl_c(&mut model);
    assert_eq!(activity_text(&model), "interrupted");

    model.publish_child(Session::default());

    assert_eq!(activity_text(&model), "interrupted");
    assert!(model.activity_row_props().visible());
}

#[test]
fn a_delta_published_while_the_agent_drains_a_cancelled_stream_keeps_interrupted() {
    let (mut model, _rx) = drained_model();
    model.publish(streaming_root());
    ctrl_c(&mut model);

    model.update_published(|session| {
        session
            .turns_mut_for_test()
            .push(assistant_turn("partial", TurnStatus::Streaming))
    });
    assert_eq!(activity_text(&model), "interrupted");

    // The Session catches up with the cancel: the cancelled turn settles, the override is released.
    settle_cancelled_turn_then_finish(&mut model);
    assert_eq!(activity_text(&model), "");
    assert!(!model.activity_row_props().visible());
}

fn user_turn_with(status: UserTurnStatus) -> Turn {
    Turn::User(UserTurn::for_test(
        uuid::Uuid::new_v4(),
        timestamp(),
        &["steer"],
        status,
    ))
}

/// The same Session reports the cancelled turn Interrupted and the work finished.
fn settle_cancelled_turn_then_finish<T: MisoTerminal>(model: &mut Runtime<T>) {
    replace_turns(
        model,
        vec![
            assistant_turn("par", TurnStatus::Interrupted),
            assistant_turn("partial", TurnStatus::Finalized),
        ],
    );
}

#[test]
fn a_steering_turn_coalesced_with_the_cancel_shows_the_spinner() {
    let (mut model, _rx) = drained_model();
    let mut session = streaming_root();
    session
        .turns_mut_for_test()
        .push(user_turn_with(UserTurnStatus::Ready));
    model.publish(session);
    ctrl_c(&mut model);
    assert_eq!(activity_text(&model), "interrupted");

    replace_turns(
        &mut model,
        vec![
            assistant_turn("par", TurnStatus::Interrupted),
            user_turn_with(UserTurnStatus::Submitting),
        ],
    );

    assert_eq!(activity_text(&model), "⠋ working...");
}

#[test]
fn the_hold_read_through_the_ui_store_wins_over_an_active_turn_but_not_over_an_error() {
    let (mut model, _rx) = drained_model();
    let mut session = Session::default();
    for turn in [
        user_turn_with(UserTurnStatus::Done),
        assistant_turn("working", TurnStatus::Streaming),
    ] {
        session.turns_mut_for_test().push(turn);
    }
    model.publish(session);
    ctrl_c(&mut model);

    model.write_turn(TurnSummary::Streaming);
    assert_eq!(activity_text(&model), "interrupted");

    model.write_turn(TurnSummary::Error("boom".into()));
    assert_eq!(activity_text(&model), "error: boom");
}

#[test]
fn the_hold_follows_the_open_assistant_turn_not_the_turn_index() {
    let (mut model, _rx) = drained_model();
    let mut session = Session::default();
    for turn in [
        user_turn_with(UserTurnStatus::Done),
        assistant_turn("first", TurnStatus::Finalized),
        user_turn_with(UserTurnStatus::Done),
        assistant_turn("second", TurnStatus::Streaming),
    ] {
        session.turns_mut_for_test().push(turn);
    }
    model.publish(session);
    ctrl_c(&mut model);
    assert_eq!(activity_text(&model), "interrupted");

    replace_turns(
        &mut model,
        vec![
            user_turn_with(UserTurnStatus::Done),
            assistant_turn("first", TurnStatus::Finalized),
            user_turn_with(UserTurnStatus::Done),
            assistant_turn("second, more text", TurnStatus::Streaming),
        ],
    );
    assert_eq!(activity_text(&model), "interrupted");

    replace_turns(
        &mut model,
        vec![
            user_turn_with(UserTurnStatus::Done),
            assistant_turn("first", TurnStatus::Finalized),
            user_turn_with(UserTurnStatus::Done),
            assistant_turn("second", TurnStatus::Interrupted),
            user_turn_with(UserTurnStatus::Submitting),
        ],
    );
    assert_eq!(activity_text(&model), "⠋ working...");
}

#[test]
fn a_steering_reply_already_streaming_after_the_cancel_shows_the_spinner() {
    let (mut model, _rx) = drained_model();
    model.publish(streaming_root());
    ctrl_c(&mut model);

    replace_turns(
        &mut model,
        vec![
            assistant_turn("par", TurnStatus::Interrupted),
            assistant_turn("reply", TurnStatus::Streaming),
        ],
    );

    assert_eq!(activity_text(&model), "⠋ working...");
}

#[test]
fn a_stale_view_of_the_cancel_still_releases_for_the_steering_turn() {
    let (mut model, _rx) = drained_model();
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(user_turn_with(UserTurnStatus::Submitting));
    session
        .turns_mut_for_test()
        .push(user_turn_with(UserTurnStatus::Ready));
    model.publish(session);
    ctrl_c(&mut model);
    assert_eq!(activity_text(&model), "interrupted");

    replace_turns(
        &mut model,
        vec![
            user_turn_with(UserTurnStatus::Done),
            assistant_turn("par", TurnStatus::Interrupted),
            user_turn_with(UserTurnStatus::Submitting),
        ],
    );

    assert_eq!(activity_text(&model), "⠋ working...");
}

#[test]
fn a_session_that_reports_the_interruption_releases_the_override() {
    let (mut model, _rx) = drained_model();
    let mut session = streaming_root();
    model.publish(session.clone());
    ctrl_c(&mut model);

    session.turns_mut_for_test().clear();
    session
        .turns_mut_for_test()
        .push(assistant_turn("partial", TurnStatus::Interrupted));
    model.publish(session);
    assert_eq!(model.turn_summary(), TurnSummary::Interrupted);

    // A later streaming turn is genuine work again.
    model.update_published(|session| {
        session
            .turns_mut_for_test()
            .push(assistant_turn("next", TurnStatus::Streaming))
    });
    assert_eq!(activity_text(&model), "⠋ working...");
}

#[test]
fn a_published_error_survives_a_publish_that_appends_a_turn() {
    let mut model = idle_model();
    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other("boom".into()))
    });
    assert_eq!(activity_text(&model), "error: boom");

    append_assistant_turn(&mut model, "next");

    assert_eq!(activity_text(&model), "error: boom");
}

#[test]
fn a_preparation_failure_notice_survives_a_turn_append() {
    let mut model = idle_model();
    model.update_published(|session| {
        session
            .live_mut()
            .set_preparation_failures(uuid::Uuid::new_v4(), preparation_failure())
    });
    let shown = activity_text(&model);
    assert!(shown.starts_with("error: @missing"), "{shown}");

    append_assistant_turn(&mut model, "next");

    assert_eq!(activity_text(&model), shown);
}

#[test]
fn live_error_wins_over_a_preparation_failure_arriving_in_the_same_publish() {
    let mut model = idle_model();
    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other("boom".into()));
        session
            .live_mut()
            .set_preparation_failures(uuid::Uuid::new_v4(), preparation_failure());
    });
    assert_eq!(activity_text(&model), "error: boom");

    append_assistant_turn(&mut model, "next");

    assert_eq!(activity_text(&model), "error: boom");
}

#[test]
fn live_error_still_shows_when_a_child_publishes_a_preparation_failure() {
    let mut model = idle_model();
    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other("boom".into()))
    });
    assert_eq!(activity_text(&model), "error: boom");

    let mut child = Session::default();
    child
        .live_mut()
        .set_preparation_failures(uuid::Uuid::new_v4(), preparation_failure());
    model.publish_child(child);

    assert_eq!(activity_text(&model), "error: boom");
}

#[test]
fn the_git_probe_is_requested_once_when_work_ends_even_after_an_interrupt() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (model, _rx) = drained_model();
    let mut model = model.with_git_probe(counting_probe(
        calls.clone(),
        Some(git_snapshot(Some("feature"), Some((2, 0)))),
    ));
    model.publish(streaming_root());
    ctrl_c(&mut model);
    model.update_published(|session| {
        session
            .turns_mut_for_test()
            .push(assistant_turn("partial", TurnStatus::Streaming))
    });
    settle_cancelled_turn_then_finish(&mut model);
    deliver_background_message(&mut model);
    std::thread::sleep(Duration::from_millis(100));

    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(model.background_rx.is_empty());
}

#[test]
fn a_steering_reply_ending_after_the_hold_releases_probes_git_again() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (model, _rx) = drained_model();
    let mut model = model.with_git_probe(counting_probe(
        calls.clone(),
        Some(git_snapshot(Some("feature"), Some((2, 0)))),
    ));
    model.publish(streaming_root());
    ctrl_c(&mut model);
    replace_turns(
        &mut model,
        vec![
            assistant_turn("par", TurnStatus::Interrupted),
            assistant_turn("reply", TurnStatus::Streaming),
        ],
    );
    deliver_background_message(&mut model);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);

    replace_turns(
        &mut model,
        vec![
            assistant_turn("par", TurnStatus::Interrupted),
            assistant_turn("reply", TurnStatus::Finalized),
        ],
    );
    deliver_background_message(&mut model);
    std::thread::sleep(Duration::from_millis(100));

    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[test]
fn a_refused_child_decision_shows_its_failure_and_does_not_hold_a_later_turn_interrupted() {
    let mut harness = UiHarness::new();
    harness.root(streaming_root());
    let item = uuid::Uuid::new_v4();
    let child = harness.waiting_child(vec![simple_call(item, "child call")]);
    harness.ctrl_c();
    assert_eq!(activity_text(&harness.model), "interrupted");

    harness.decide(Decision::Approve { note: None });
    harness.commands();
    harness.fail_prompt(
        child,
        item,
        crate::agent::types::event::Rejection::UnknownSession,
    );
    let frame = harness.frame();
    assert!(
        frame.contains("that call is no longer waiting for a decision"),
        "{frame}"
    );

    // The child's call settles and the cancelled turn settles; the user submits again and a new
    // turn streams.
    harness.clear_waiting(child);
    replace_turns(
        &mut harness.model,
        vec![assistant_turn("par", TurnStatus::Interrupted)],
    );
    harness.model.submit_composer("again".into());
    replace_turns(
        &mut harness.model,
        vec![
            assistant_turn("par", TurnStatus::Interrupted),
            assistant_turn("fresh", TurnStatus::Streaming),
        ],
    );

    assert_eq!(activity_text(&harness.model), "⠋ working...");
}
