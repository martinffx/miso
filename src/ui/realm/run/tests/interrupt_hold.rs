use super::*;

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
