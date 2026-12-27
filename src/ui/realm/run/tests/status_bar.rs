use super::*;
use crate::agent::types::apply_decider;

/// A `sink_model` whose clock the test moves, so successive frame Ticks each draw.
fn sink_model_with_clock() -> (
    Runtime<FakeTerminal>,
    crate::ui::store::test_support::ActionReceiver,
    FakeClock,
) {
    let clock = FakeClock::new();
    let model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::components::theme::default_theme())
            .with_clock(clock.clock())
            .with_terminal(FakeTerminal {
                screen_height: Some(24),
                ..Default::default()
            }),
    )
    .unwrap();
    let rx = model.receiver();
    (model, rx, clock)
}

/// One frame Tick, a frame interval after the last.
fn spaced_tick(model: &mut Runtime<FakeTerminal>, clock: &FakeClock) {
    clock.advance(Duration::from_millis(16));
    model.frame_or_wake(vec![UiMsg::Tick]).unwrap();
}

// --- Status Bar, git refresh, Mode Line and Exit Confirmation -------------------------------

#[test]
fn a_later_failed_probe_keeps_the_previous_snapshot() {
    let mut model = idle_model();
    model.request_git_probe();
    answer_git(&mut model, Some(git_snapshot(Some("main"), Some((3, 1)))));

    model.request_git_probe();
    answer_git(&mut model, None);

    assert_eq!(status_text(&model), "  gpt-6.2-sol   ⎇ main  (+3,-1)");
    // The failed answer freed the probe schedule: the next request reaches the Daemon.
    let asked = git_probes(&model).len();
    model.request_git_probe();
    assert_eq!(git_probes(&model).len(), asked + 1);
}

#[test]
fn model_switch_updates_the_status_bar() {
    let mut opts = RuntimeOpts::test(crate::ui::components::theme::default_theme());
    opts.selection_metadata.provider_profile = crate::config::OPENAI_OAUTH_PROVIDER.to_string();
    opts.selection_metadata.current_model = "custom/model".to_string();
    let mut model = Runtime::<RealmTerminal>::new_test(opts).unwrap();
    // The Session carries the model in force: a Client always attaches to one.
    model.update_published(|session| {
        crate::agent::types::apply_model(session, "openai/custom/model".parse().unwrap())
    });
    model.request_git_probe();
    answer_git(&mut model, Some(git_snapshot(Some("main"), None)));
    assert_eq!(status_text(&model), "  model   ⎇ main");

    open_picker(&mut model, PickerKind::Models);
    send_key(&mut model, tuirealm::event::Key::Up);
    send_key(&mut model, tuirealm::event::Key::Enter);

    assert_eq!(status_text(&model), "  gpt-6-luna   ⎇ main");
}

#[test]
fn turn_ending_requests_a_probe_and_shows_its_snapshot() {
    let mut model = idle_model();
    start_work(&mut model);

    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other(
                "boom".to_string(),
            ))
    });
    answer_git(
        &mut model,
        Some(git_snapshot(Some("feature"), Some((2, 0)))),
    );

    assert_eq!(git_probes(&model).len(), 1);
    assert!(
        status_text(&model).ends_with("  ⎇ feature  (+2,-0)"),
        "{}",
        status_text(&model)
    );
}

#[test]
fn a_probe_result_reaches_the_status_bar_at_the_start_of_the_next_frame() {
    let mut model = idle_model();
    model.request_git_probe();
    git_answers(&model, Some(git_snapshot(Some("feature"), Some((2, 0)))));

    model.begin_frame();

    assert_eq!(status_text(&model), "  gpt-6.2-sol   ⎇ feature  (+2,-0)");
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
    model.accept_submission(&rx, id, crate::agent::protocol::Outcome::UserTurn);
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
    model.agent_drops();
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
    model.restores(&mut rx, "old");
    assert_eq!(model.composer_text(), "keep me", "held while awaiting");
    model.agent_drops();

    spaced_tick(&mut model, &clock);

    assert_eq!(model.composer_text(), "old\n\nkeep me");
}

#[test]
fn an_outcome_published_just_before_the_agent_closes_still_settles_the_submission() {
    use crate::agent::protocol::Outcome;
    let (mut model, mut rx) = sink_model();
    model.publish(Session::default());
    let id = submit_pasted(&mut model, &mut rx, "/config");
    // The Agent publishes the outcome and drops its end within one frame.
    rx.reply_to_submission(
        id,
        crate::ui::store::test_support::accepted(Outcome::Config(Vec::new())),
    );
    model.agent_drops();

    model.frame_or_wake(vec![UiMsg::Tick]).unwrap();

    assert!(
        model.ui.borrow().select(crate::ui::store::ui::config_open),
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
    model.agent_drops();
    assert!(!model.quit());

    model.frame_or_wake(vec![UiMsg::Tick]).unwrap();

    assert!(model.quit());
}

#[test]
fn a_probe_result_is_applied_by_the_frame_tick_without_a_wake_event() {
    let mut model = idle_model();
    model.request_git_probe();
    git_answers(&model, Some(git_snapshot(Some("feature"), Some((2, 0)))));
    assert_eq!(status_text(&model), "  gpt-6.2-sol");

    model.frame_or_wake(vec![UiMsg::Tick]).unwrap();

    assert_eq!(status_text(&model), "  gpt-6.2-sol   ⎇ feature  (+2,-0)");
}

#[test]
fn file_search_results_from_the_daemon_are_taken_in_by_the_frame() {
    let mut model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::components::theme::default_theme()).with_terminal(
            FakeTerminal {
                screen_height: Some(24),
                ..Default::default()
            },
        ),
    )
    .unwrap();
    type_text(&mut model, "@");
    model.receiver().finds_files(&["src/main.rs"]);
    // Events between frames read the store as the last frame left it: the answer is not in yet.
    model.forward_to_picker(&tuirealm::event::Event::Tick);
    let before = rendered_picker(&mut model);
    assert!(
        !before.iter().any(|row| row.contains("src/main.rs")),
        "the answer is not in before the frame:\n{before:?}"
    );

    // The frame drains what the Daemon sent; the Picker takes it in at the next event.
    model.frame_or_wake(vec![UiMsg::Tick]).unwrap();
    model.forward_to_picker(&tuirealm::event::Event::Tick);

    let rows = rendered_picker(&mut model);
    assert!(
        rows.iter().any(|row| row.contains("src/main.rs")),
        "the frame took the search result in:\n{rows:?}"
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
    let mut model = idle_model();
    model.request_quit();

    model.run().unwrap();
    git_answers(&model, Some(git_snapshot(Some("main"), Some((0, 0)))));
    model.begin_frame();

    assert_eq!(status_text(&model), "  gpt-6.2-sol   ⎇ main  (+0,-0)");
    assert_eq!(git_probes(&model).len(), 1);
}

#[test]
fn turn_endings_while_a_probe_runs_queue_exactly_one_rerun() {
    let mut model = idle_model();
    // Every turn is on one root: another root's probe would supersede the one running.
    let mut working = Session::default();
    apply_decider(&mut working, |s| {
        s.create_pending_user_turn(UserMessage::new("work"))
    })
    .unwrap();
    let end_turn = |model: &mut Runtime<RealmTerminal>, text: &str| {
        model.publish(working.clone());
        model.update_published(|session| {
            *session = session.apply_live(&crate::agent::types::LiveChange::Error(None))
        });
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
    assert_eq!(git_probes(&model).len(), 1, "one probe is out");
    answer_git(&mut model, Some(git_snapshot(Some("main"), None)));
    answer_git(&mut model, Some(git_snapshot(Some("main"), None)));

    assert_eq!(
        git_probes(&model).len(),
        2,
        "the three endings left one rerun"
    );

    // Back to idle: the next turn ending probes immediately.
    end_turn(&mut model, "d");
    assert_eq!(git_probes(&model).len(), 3);
}

#[test]
fn the_probe_names_the_root_session() {
    let opts = RuntimeOpts::test(crate::ui::components::theme::default_theme());
    let mut model = Runtime::<RealmTerminal>::new_test(opts).unwrap();
    start_work(&mut model);

    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other(
                "boom".to_string(),
            ))
    });

    let probes = git_probes(&model);
    assert_eq!(probes.len(), 1);
    assert!(
        matches!(&probes[0].call, crate::protocol::ClientCall::Git(git)
            if git.session_id == model.root().unwrap().id()),
        "{probes:?}"
    );
}

#[test]
fn an_unrelated_publish_and_viewing_a_child_probe_nothing() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    let parent = harness.sessions[&root].clone();
    harness.child(root, viewport_child(&parent, "Reviewer"));
    let asked = git_probes(&harness.model).len();

    publish_unrelated_change(&mut harness.model);
    harness.inspect_first_agent();
    harness.frame();

    assert_eq!(git_probes(&harness.model).len(), asked);
}

#[test]
fn leaving_a_root_mid_turn_leaves_one_probe_and_no_rerun() {
    let mut model = idle_model();
    start_work(&mut model);
    assert!(git_probes(&model).is_empty());

    model.publish(Session::default());
    answer_git(&mut model, Some(git_snapshot(Some("new"), None)));

    assert_eq!(git_probes(&model).len(), 1);
}
