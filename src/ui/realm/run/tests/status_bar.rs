use super::*;
use crate::agent::types::apply_decider;

/// A `sink_model` whose clock the test moves, so successive frame Ticks each draw.
fn sink_model_with_clock() -> (
    Runtime<FakeTerminal>,
    crate::ui::store::test_support::ActionReceiver,
    FakeClock,
) {
    let clock = FakeClock::new();
    let (tx, rx) = crate::ui::store::test_support::command_channel();
    let model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme())
            .with_command_sink(tx)
            .with_clock(clock.clock())
            .with_terminal(FakeTerminal {
                screen_height: Some(24),
                ..Default::default()
            }),
    )
    .unwrap();
    (model, rx, clock)
}

/// One frame Tick, a frame interval after the last.
fn spaced_tick(model: &mut Runtime<FakeTerminal>, clock: &FakeClock) {
    clock.advance(Duration::from_millis(16));
    model.frame_or_wake(vec![UiMsg::Tick]).unwrap();
}

// --- Status Bar, git refresh, Mode Line and Exit Confirmation -------------------------------

#[test]
fn status_bar_starts_with_the_model_only() {
    let model = idle_model();

    assert_eq!(status_text(&model), "  Model: openai/gpt-5.5");
}

#[test]
fn git_snapshot_message_shows_branch_and_diff_in_the_status_bar() {
    let mut model = idle_model();

    model.handle_event(vec![UiMsg::GitProbeFinished(Some(git_snapshot(
        Some("main"),
        Some((3, 1)),
    )))]);

    assert_eq!(
        status_text(&model),
        "  Model: openai/gpt-5.5   ⎇ main  (+3,-1)"
    );
}

#[test]
fn a_later_failed_probe_keeps_the_previous_snapshot() {
    let mut model = idle_model();
    model.handle_event(vec![UiMsg::GitProbeFinished(Some(git_snapshot(
        Some("main"),
        Some((3, 1)),
    )))]);

    model.handle_event(vec![(UiMsg::GitProbeFinished(None))]);

    assert_eq!(
        status_text(&model),
        "  Model: openai/gpt-5.5   ⎇ main  (+3,-1)"
    );
}

#[test]
fn a_newer_snapshot_replaces_the_previous_one() {
    let mut model = idle_model();
    model.handle_event(vec![UiMsg::GitProbeFinished(Some(git_snapshot(
        Some("main"),
        Some((3, 1)),
    )))]);

    model.handle_event(vec![
        (UiMsg::GitProbeFinished(Some(git_snapshot(None, None)))),
    ]);

    assert_eq!(status_text(&model), "  Model: openai/gpt-5.5");
}

#[test]
fn model_switch_updates_the_status_bar() {
    let (tx, _rx) = crate::ui::store::test_support::command_channel();
    let mut opts = RuntimeOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx);
    opts.selection_metadata.provider_profile = crate::config::OPENAI_OAUTH_PROVIDER.to_string();
    opts.selection_metadata.current_model = "custom/model".to_string();
    let mut model = Runtime::<RealmTerminal>::new_test(opts).unwrap();
    model.handle_event(vec![UiMsg::GitProbeFinished(Some(git_snapshot(
        Some("main"),
        None,
    )))]);
    assert_eq!(status_text(&model), "  Model: custom/model   ⎇ main");

    open_picker(&mut model, PickerKind::Models);
    send_key(&mut model, tuirealm::event::Key::Up);
    send_key(&mut model, tuirealm::event::Key::Enter);

    assert_eq!(status_text(&model), "  Model: openai/gpt-5.6-luna   ⎇ main");
}

#[test]
fn theme_change_keeps_the_status_text() {
    let mut model = idle_model();
    model.handle_event(vec![UiMsg::GitProbeFinished(Some(git_snapshot(
        Some("main"),
        Some((0, 0)),
    )))]);

    model.apply_theme("catppuccin");

    assert_eq!(
        status_text(&model),
        "  Model: openai/gpt-5.5   ⎇ main  (+0,-0)"
    );
}

#[test]
fn turn_ending_requests_a_probe_and_shows_its_snapshot() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut model = idle_model().with_git_probe(counting_probe(
        calls.clone(),
        Some(git_snapshot(Some("feature"), Some((2, 0)))),
    ));
    start_work(&mut model);

    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other(
                "boom".to_string(),
            ))
    });
    deliver_background_message(&mut model);

    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(
        status_text(&model).ends_with("  ⎇ feature  (+2,-0)"),
        "{}",
        status_text(&model)
    );
}

#[test]
fn a_probe_result_reaches_the_status_bar_at_the_start_of_the_next_frame() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut model = idle_model().with_git_probe(counting_probe(
        calls,
        Some(git_snapshot(Some("feature"), Some((2, 0)))),
    ));
    model.request_git_probe();
    let deadline = Instant::now() + Duration::from_secs(5);
    while model.background_rx.is_empty() {
        assert!(Instant::now() < deadline, "the probe never reported");
        std::thread::yield_now();
    }

    model.begin_frame();

    assert_eq!(
        status_text(&model),
        "  Model: openai/gpt-5.5   ⎇ feature  (+2,-0)"
    );
}

#[test]
fn a_publish_updates_the_frame() {
    let mut harness = UiHarness::new();
    let mut session = Session::default();
    session.turns_mut_for_test().push(assistant_turn(
        "fresh from the agent",
        TurnStatus::Streaming,
    ));

    harness.root(session);

    assert!(harness.frame().contains("fresh from the agent"));
}

#[test]
fn a_publish_between_frames_is_shown_by_the_next_frame_tick_without_any_event() {
    let mut harness = UiHarness::new();
    harness.model.draw();
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("between frames", TurnStatus::Streaming));

    harness.model.publish_unsynced(session);
    assert!(!harness.last_frame().contains("between frames"));
    harness.model.frame_or_wake(vec![UiMsg::Tick]).unwrap();

    assert!(harness.last_frame().contains("between frames"));
}

#[test]
fn a_new_root_takes_effect_once_and_frames_over_an_unchanged_root_repeat_nothing() {
    let (mut model, mut rx, clock) = sink_model_with_clock();
    let id = submit_pasted(&mut model, &mut rx, "hello");
    model.accept_published(id, crate::agent::protocol::AcceptedSubmission::UserTurn);
    assert_eq!(
        model.composer_text(),
        "",
        "the new root settles the submission"
    );
    type_text(&mut model, "draft");
    model.update_published(|session| {
        session
            .turns_mut_for_test()
            .push(assistant_turn("first answer", TurnStatus::Finalized))
    });
    spaced_tick(&mut model, &clock);
    let history = inserted_text(&model);
    assert_eq!(history.matches("first answer").count(), 1, "{history}");
    let frame = frame_text(&mut model);

    for _ in 0..3 {
        spaced_tick(&mut model, &clock);
    }
    assert_eq!(
        inserted_text(&model),
        history,
        "an unchanged root commits nothing again"
    );
    assert_eq!(
        frame_text(&mut model),
        frame,
        "an unchanged root redraws the same frame"
    );
    assert_eq!(
        model.composer_text(),
        "draft",
        "the settled submission is not settled again"
    );
    assert!(rx.try_recv().is_err(), "an unchanged root sends no command");

    model.update_published(|session| {
        session
            .turns_mut_for_test()
            .push(assistant_turn("second answer", TurnStatus::Finalized))
    });
    spaced_tick(&mut model, &clock);
    spaced_tick(&mut model, &clock);
    let history = inserted_text(&model);
    assert_eq!(history.matches("first answer").count(), 1, "{history}");
    assert_eq!(history.matches("second answer").count(), 1, "{history}");
    assert_eq!(model.composer_text(), "draft");
    assert!(rx.try_recv().is_err());
}

#[test]
fn a_frame_notices_the_agent_is_gone_fails_the_awaiting_submission_and_shows_the_error() {
    let (mut model, mut rx, clock) = sink_model_with_clock();
    model.publish(Session::default());
    submit_pasted(&mut model, &mut rx, "keep me");
    assert!(
        frame_text(&mut model).contains("working..."),
        "the Activity Row shows the pending submission"
    );
    assert!(model.awaiting_any());
    // The Agent drops its Live Session; no event announces it.
    let publisher = model.publisher.take().unwrap();
    drop(publisher.live);
    assert!(!matches!(model.turn_summary(), TurnSummary::Error(_)));

    spaced_tick(&mut model, &clock);

    assert!(crate::ui::store::agent::agent_gone(
        model.agent.borrow().state()
    ));
    assert!(
        !model.awaiting_any(),
        "the submission is failed and the Composer unlocked"
    );
    assert!(!model.quit(), "a draft is left to send, so Miso stays");
    assert_eq!(model.composer_text(), "keep me");
    assert!(matches!(model.turn_summary(), TurnSummary::Error(_)));
    // Further frames do nothing more.
    spaced_tick(&mut model, &clock);
    assert!(matches!(model.turn_summary(), TurnSummary::Error(_)));
}

#[test]
fn restorations_buffered_while_awaiting_land_ahead_of_the_draft_when_the_agent_closes() {
    let (mut model, mut rx, clock) = sink_model_with_clock();
    model.publish(Session::default());
    submit_pasted(&mut model, &mut rx, "keep me");
    let mut restored = Session::default();
    let turn_id = apply_decider(&mut restored, |s| {
        s.create_pending_user_turn(UserMessage::new("old"))
    })
    .unwrap();
    apply_decider(&mut restored, |s| s.reject_user_turn(turn_id)).unwrap();
    model.publish(restored);
    assert_eq!(model.composer_text(), "keep me", "held while awaiting");
    let publisher = model.publisher.take().unwrap();
    drop(publisher.live);

    spaced_tick(&mut model, &clock);

    assert_eq!(model.composer_text(), "old\n\nkeep me");
}

#[test]
fn an_outcome_published_just_before_the_agent_closes_still_settles_the_submission() {
    use crate::agent::protocol::{AcceptedSubmission, Builtin};
    let (mut model, mut rx) = sink_model();
    model.publish(Session::default());
    let id = submit_pasted(&mut model, &mut rx, "/permissions");
    // The Agent publishes the outcome and drops its end within one frame.
    model.update_published_unsynced(|session| {
        session.live_mut().set_submission(
            id,
            Ok(AcceptedSubmission::Builtin(Builtin::OpenPermissions)),
        )
    });
    let publisher = model.publisher.take().unwrap();
    drop(publisher.live);

    model.frame_or_wake(vec![UiMsg::Tick]).unwrap();

    assert!(
        model.permissions_open(),
        "the accepted built-in took effect"
    );
    assert_eq!(model.composer_text(), "");
    assert!(crate::ui::store::agent::agent_gone(
        model.agent.borrow().state()
    ));
}

#[test]
fn a_frame_quits_when_the_agent_is_gone_and_nothing_is_left_to_send() {
    let (mut model, _rx) = sink_model();
    model.publish(Session::default());
    let publisher = model.publisher.take().unwrap();
    drop(publisher.live);
    assert!(!model.quit());

    model.frame_or_wake(vec![UiMsg::Tick]).unwrap();

    assert!(model.quit());
}

#[test]
fn a_probe_result_is_applied_by_the_frame_tick_without_a_wake_event() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut model = idle_model().with_git_probe(counting_probe(
        calls,
        Some(git_snapshot(Some("feature"), Some((2, 0)))),
    ));
    model.request_git_probe();
    let deadline = Instant::now() + Duration::from_secs(5);
    while model.background_rx.is_empty() {
        assert!(Instant::now() < deadline, "the probe never reported");
        std::thread::yield_now();
    }
    assert_eq!(status_text(&model), "  Model: openai/gpt-5.5");

    model.frame_or_wake(vec![UiMsg::Tick]).unwrap();

    assert_eq!(
        status_text(&model),
        "  Model: openai/gpt-5.5   ⎇ feature  (+2,-0)"
    );
}

#[test]
fn file_search_results_from_the_background_are_applied_by_the_frame_tick_without_a_wake_event() {
    let temp = TempDir::new().unwrap();
    let mut model = model_with_cwd(temp.path());
    type_text(&mut model, "@");
    picker(&model).deliver_search(
        picker(&model).search_generation(),
        vec![FileReference::from_path("src/main.rs")],
    );
    model.forward_to_picker(&tuirealm::event::Event::Tick);
    model.frame_or_wake(vec![UiMsg::Tick]).unwrap();

    let rows = rendered_picker(&mut model);
    assert!(
        rows.iter().any(|row| row.contains("src/main.rs")),
        "the Tick applied the search result:\n{rows:?}"
    );
}

#[test]
fn toggling_the_checklist_between_a_publish_and_the_tick_draws_both_from_one_root() {
    let mut model = todo_model();
    model.publish(todo_session(20));
    model.update_published_unsynced(|session| {
        apply_decider(session, |s| {
            s.replace_todos(
                (0..20)
                    .map(|index| crate::agent::todo::TodoItem {
                        content: format!("Fresh {index:02}"),
                        status: crate::agent::todo::TodoStatus::Todo,
                    })
                    .collect(),
            )
        })
        .unwrap();
    });

    toggle_todos(&mut model);
    model.frame_or_wake(vec![UiMsg::Tick]).unwrap();

    let rows = rendered_todos(&mut model);
    assert!(
        rows.iter().any(|row| row.contains("Fresh 00")),
        "the frame shows the todos published before the toggle: {rows:?}"
    );
    assert!(
        !frame_text(&mut model).contains("hidden"),
        "the toggle expanded the checklist in the same frame"
    );
}

#[test]
fn a_session_published_before_the_loop_starts_is_shown_without_another_publish() {
    let mut harness = UiHarness::new();
    let mut session = Session::default();
    session
        .turns_mut_for_test()
        .push(assistant_turn("resumed answer", TurnStatus::Streaming));
    harness.model.publish_unsynced(session);
    harness
        .model
        .set_external_quit(Arc::new(std::sync::atomic::AtomicBool::new(true)));

    harness.model.run_loop().unwrap();

    assert!(harness.frame().contains("resumed answer"));
}

#[test]
fn startup_runs_one_probe() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut model = idle_model().with_git_probe(counting_probe(
        calls.clone(),
        Some(git_snapshot(Some("main"), Some((0, 0)))),
    ));
    model.request_quit();

    model.run().unwrap();
    // The run's own frame may already have drained the result, so frame until it shows.
    let deadline = Instant::now() + Duration::from_secs(5);
    while status_text(&model) != "  Model: openai/gpt-5.5   ⎇ main  (+0,-0)" {
        assert!(Instant::now() < deadline, "the probe never reported");
        model.begin_frame();
        std::thread::sleep(Duration::from_millis(1));
    }

    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[test]
fn turn_endings_while_a_probe_runs_queue_exactly_one_rerun() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut model = idle_model().with_git_probe(counting_probe(
        calls.clone(),
        Some(git_snapshot(Some("main"), None)),
    ));
    let end_turn = |model: &mut Runtime<RealmTerminal>, text: &str| {
        start_work(model);
        model.update_published(|session| {
            session
                .live_mut()
                .set_error(crate::agent::protocol::AgentError::Other(text.to_string()))
        });
    };

    // Three turns end before the first probe's result is processed.
    end_turn(&mut model, "a");
    end_turn(&mut model, "b");
    end_turn(&mut model, "c");
    deliver_background_message(&mut model);
    deliver_background_message(&mut model);

    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    assert!(model.background_rx.try_recv().is_err());

    // Back to idle: the next turn ending probes immediately.
    end_turn(&mut model, "d");
    deliver_background_message(&mut model);
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 3);
}

#[test]
fn the_probe_gets_the_working_directory_and_configured_timeout() {
    let seen = Arc::new(Mutex::new(None));
    let probe_seen = seen.clone();
    let probe: GitProbeFn = Arc::new(move |root, timeout| {
        *probe_seen.lock().unwrap() = Some((root.to_path_buf(), timeout));
        None
    });
    let mut opts = RuntimeOpts::test(crate::ui::theme::default_theme());
    opts.selection_metadata.current_working_directory = "/work/tree".to_string();
    opts.selection_metadata.file_reference_git_timeout_ms = 250;
    let mut model = Runtime::<RealmTerminal>::new_test(opts)
        .unwrap()
        .with_git_probe(probe);
    start_work(&mut model);

    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other(
                "boom".to_string(),
            ))
    });
    deliver_background_message(&mut model);

    assert_eq!(
        *seen.lock().unwrap(),
        Some((PathBuf::from("/work/tree"), Duration::from_millis(250)))
    );
}
