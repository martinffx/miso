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
