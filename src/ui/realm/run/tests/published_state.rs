use super::*;
use crate::agent::types::apply_certain_decider;
use crate::agent::types::apply_decider;

#[test]
fn the_terminal_size_is_read_once_per_draw_and_stays_until_the_next() {
    let mut model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_terminal(FakeTerminal {
            width: 40,
            ..FakeTerminal::default()
        }),
    )
    .unwrap();
    model.draw();
    assert_eq!(model.terminal_width(), 40);

    model.terminal.as_mut().unwrap().width = 20;
    assert_eq!(model.terminal_width(), 40, "no read between frames");
    model.draw();
    assert_eq!(model.terminal_width(), 20);
}

#[test]
fn a_harness_sets_the_size_without_a_terminal() {
    let mut model =
        Runtime::<FakeTerminal>::new_test(RuntimeOpts::test(crate::ui::theme::default_theme()))
            .unwrap();
    model.set_terminal_size(50, 10);
    assert_eq!(model.terminal_width(), 50);
}

#[test]
fn a_question_does_not_accept_keys_before_it_has_been_drawn() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    harness.waiting(root, vec![asked_item(uuid::Uuid::new_v4())]);
    assert_eq!(harness.focus(), Some(Id::Question));

    // No frame has shown the question yet: the key was meant for something else.
    harness.key(tuirealm::event::Key::Enter);
    assert_eq!(harness.commands(), vec![]);

    harness.frame();
    harness.key(tuirealm::event::Key::Enter);
    assert_eq!(harness.commands().len(), 1);
}

#[test]
fn the_question_stays_armed_across_an_unrelated_child_publish() {
    use std::time::Duration;
    let clock = FakeClock::new();
    let mut harness = UiHarness::with_clock(clock.clock());
    harness.model.set_prompt_dwell(Duration::from_millis(300));
    let root = harness.root(Session::default());
    let child = harness.child(root, viewport_child(&Session::default(), "Reviewer"));
    harness.waiting(root, vec![asked_item(uuid::Uuid::new_v4())]);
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
fn question_drafts_do_not_survive_a_new_session() {
    let mut harness = UiHarness::new();
    let first = harness.root(Session::default());
    let tool_item_id = uuid::Uuid::new_v4();
    harness.waiting(first, vec![asked_two_questions(tool_item_id)]);
    harness.frame();
    harness.key(tuirealm::event::Key::Char('2'));
    harness.key(tuirealm::event::Key::Enter);
    let frame = harness.frame();
    assert!(frame.contains("✔ Question 1"), "{frame}");

    // A new session asks a question with the same call id: nothing answered carries over.
    let second = harness.root(Session::default());
    assert_ne!(first, second);
    harness.waiting(second, vec![asked_two_questions(tool_item_id)]);
    let frame = harness.frame();
    assert!(frame.contains("Choose language"), "{frame}");
    assert!(!frame.contains('✔'), "{frame}");
    assert!(frame.contains("❯ 1. Rust"), "{frame}");
}

/// Submits `draft` from the Composer and returns the submission id the Agent was sent.
fn submit_draft(
    model: &mut Runtime<RealmTerminal>,
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<Command>,
    draft: &str,
) -> uuid::Uuid {
    model
        .app
        .get_component_mut(&Id::Composer)
        .unwrap()
        .on(&tuirealm::event::Event::Paste(draft.into()));
    model.submit_composer(draft.into());
    let Command::SubmitComposer { submission_id, .. } = rx.try_recv().unwrap() else {
        panic!("expected SubmitComposer");
    };
    submission_id
}

fn reject_restored_user_turn(session: &mut Session, text: &str) {
    let turn_id = apply_decider(session, |s| {
        s.create_pending_user_turn(UserMessage::new(text))
    })
    .unwrap();
    apply_decider(session, |s| s.reject_user_turn(turn_id)).unwrap();
}

fn sink_realm_model() -> (
    Runtime<RealmTerminal>,
    tokio::sync::mpsc::UnboundedReceiver<Command>,
) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let model = Runtime::<RealmTerminal>::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    (model, rx)
}

#[test]
fn restorations_appear_in_the_publish_that_accepts_the_submission() {
    let (mut model, mut rx) = sink_realm_model();
    let id = submit_draft(&mut model, &mut rx, "submitted");

    model.update_published(|session| {
        reject_restored_user_turn(session, "restored");
        session
            .live_mut()
            .set_submission(id, Ok(crate::agent::protocol::AcceptedSubmission::UserTurn));
    });

    // The accepted draft is cleared first, then the restoration is put in the empty Composer.
    assert_eq!(model.composer_text(), "restored");
    assert!(matches!(
        rx.try_recv().unwrap(),
        Command::AcknowledgeRestoration { .. }
    ));
}

#[test]
fn restorations_appear_in_the_publish_that_fails_the_submission() {
    let (mut model, mut rx) = sink_realm_model();
    let id = submit_draft(&mut model, &mut rx, "new draft");

    model.update_published(|session| {
        reject_restored_user_turn(session, "restored");
        session.live_mut().set_submission(
            id,
            Err(crate::agent::protocol::AgentError::Other(
                "disk full".into(),
            )),
        );
    });

    assert_eq!(model.composer_text(), "restored\n\nnew draft");
    assert_eq!(activity_text(&model), "error: disk full");
}

#[test]
fn a_batch_buffered_across_the_wait_lands_behind_the_batch_of_the_settling_publish() {
    let (mut model, mut rx) = sink_realm_model();
    let id = submit_draft(&mut model, &mut rx, "draft");
    model.update_published(|session| reject_restored_user_turn(session, "A"));
    assert_eq!(model.composer_text(), "draft");

    model.update_published(|session| {
        reject_restored_user_turn(session, "B");
        session.live_mut().set_submission(
            id,
            Err(crate::agent::protocol::AgentError::Other(
                "disk full".into(),
            )),
        );
    });

    assert_eq!(model.composer_text(), "B\n\nA\n\ndraft");
}

#[test]
fn ctrl_c_over_a_live_error_shows_interrupted_until_the_turn_inputs_change() {
    let (mut model, _rx) = drained_model();
    model.publish(streaming_root());
    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other("boom".into()))
    });
    assert_eq!(activity_text(&model), "error: boom");

    ctrl_c(&mut model);
    assert_eq!(activity_text(&model), "interrupted");

    // A child's progress is no turn input: the interruption stays.
    model.publish_child(Session::default());
    assert_eq!(activity_text(&model), "interrupted");

    // A turn input moves: the live error is shown again.
    model.update_published(|session| {
        session
            .turns_mut_for_test()
            .push(assistant_turn("more", TurnStatus::Streaming))
    });
    assert_eq!(activity_text(&model), "error: boom");
}

#[test]
fn after_the_hold_is_released_a_later_turn_at_the_same_ordinal_shows_the_spinner() {
    let (mut model, _rx) = drained_model();
    model.publish(streaming_root());
    ctrl_c(&mut model);
    assert_eq!(activity_text(&model), "interrupted");

    // The cancelled turn settles: the hold is released.
    replace_turns(
        &mut model,
        vec![assistant_turn("par", TurnStatus::Interrupted)],
    );
    assert_eq!(activity_text(&model), "interrupted");

    // A later open turn lands at the ordinal that was held.
    replace_turns(
        &mut model,
        vec![assistant_turn("again", TurnStatus::Streaming)],
    );
    assert_eq!(activity_text(&model), "⠋ working...");
}

#[test]
fn a_plain_end_of_work_probes_git_once() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (model, _rx) = drained_model();
    let mut model = model.with_git_probe(counting_probe(
        calls.clone(),
        Some(git_snapshot(Some("feature"), Some((2, 0)))),
    ));
    model.publish(streaming_root());
    replace_turns(
        &mut model,
        vec![assistant_turn("par", TurnStatus::Finalized)],
    );
    deliver_background_message(&mut model);
    // Later publishes that leave the work ended probe nothing more.
    append_assistant_turn(&mut model, "next");
    std::thread::sleep(Duration::from_millis(100));

    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(model.background_rx.is_empty());
}

#[test]
fn work_ending_under_a_shown_error_still_probes_git() {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (model, _rx) = drained_model();
    let mut model = model.with_git_probe(counting_probe(
        calls.clone(),
        Some(git_snapshot(Some("feature"), Some((2, 0)))),
    ));
    let probes = || calls.load(std::sync::atomic::Ordering::SeqCst);
    model.publish(streaming_root());
    assert_eq!(probes(), 0);

    // An error is shown over work that goes on: the shown turn stops being active.
    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other("boom".into()))
    });
    deliver_background_message(&mut model);
    assert_eq!(probes(), 1);

    model.update_published(|session| {
        session
            .turns_mut_for_test()
            .push(assistant_turn("more", TurnStatus::Streaming))
    });
    assert_eq!(activity_text(&model), "error: boom");

    // The work ends under the error: it probes again.
    replace_turns(
        &mut model,
        vec![
            assistant_turn("par", TurnStatus::Finalized),
            assistant_turn("more", TurnStatus::Finalized),
        ],
    );
    deliver_background_message(&mut model);
    std::thread::sleep(Duration::from_millis(100));

    assert_eq!(probes(), 2);
    assert_eq!(activity_text(&model), "error: boom");
}

#[test]
fn a_handled_error_does_not_clear_a_later_pending_model() {
    let (mut model, _rx) = sink_model();
    model.publish(snapshot_with_model("openai/gpt-6.1-sol"));
    model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other("boom".into()))
    });

    model
        .agent
        .borrow_mut()
        .set_model("openai/gpt-5.5".parse().unwrap(), None);
    assert_eq!(status_text(&model), "  Model: openai/gpt-5.5");

    // The error is still on the Session while an unrelated turn lands: it is not new.
    append_assistant_turn(&mut model, "next");

    assert_eq!(status_text(&model), "  Model: openai/gpt-5.5");
}

#[test]
fn a_root_that_starts_waiting_after_a_child_leaves_the_childs_prompt_shown() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    harness.waiting_child(vec![simple_call(uuid::Uuid::new_v4(), "child call")]);
    let frame = harness.frame();
    assert!(frame.contains("child call"), "{frame}");

    // The root's own call arrives while the user is answering the child: it queues behind it,
    // however the Session lists the two.
    harness.waiting(root, vec![simple_call(uuid::Uuid::new_v4(), "root call")]);

    let frame = harness.frame();
    assert!(frame.contains("child call"), "{frame}");
    assert!(!frame.contains("root call"), "{frame}");
}

#[test]
fn a_root_compaction_keeps_the_prompt_order_and_the_delivered_outcomes() {
    use crate::agent::types::RunOutcome;
    let mut harness = UiHarness::new();
    let mut root = Session::new();
    let root_id = harness.root(root.clone());

    // One child finished and its result reached the root's turns: it is delivered.
    let mut done = viewport_child_labeled(&root, "Finished", None, "Finished Task".into());
    harness.child(root_id, done.clone());
    apply_decider(&mut done, |s| {
        s.settle_delegation(RunOutcome::Completed {
            response: "done".into(),
        })
    })
    .unwrap();
    harness.child(root_id, done.clone());
    apply_certain_decider(&mut root, |s| s.import_child_result(&done));
    apply_certain_decider(&mut root, |s| s.select_child_results(true));
    apply_certain_decider(&mut root, Session::accept_child_results);
    harness.root(root.clone());
    assert!(
        !agent_viewport_text(&mut harness.model).contains("Finished"),
        "a delivered child is not live"
    );

    // Another child waits first; the root waits after it.
    harness.waiting_child(vec![simple_call(uuid::Uuid::new_v4(), "child call")]);
    let waiting_root = session_awaiting(
        root.clone(),
        vec![simple_call(uuid::Uuid::new_v4(), "root call")],
    );
    harness.model.publish(waiting_root.clone());
    let frame = harness.frame();
    assert!(frame.contains("child call") && !frame.contains("root call"));

    // Compaction drops the root's `DelegatedResult` turn and leaves the rest.
    let mut compacted = waiting_root;
    compacted.turns_mut_for_test().remove(0);
    harness.model.publish(compacted);

    let frame = harness.frame();
    assert!(frame.contains("child call"), "{frame}");
    assert!(!frame.contains("root call"), "{frame}");
    let live = agent_viewport_text(&mut harness.model);
    assert!(live.contains("Reviewing Authentication"), "{live}");
    assert!(
        !live.contains("Finished"),
        "the delivered outcome outlives the turn that carried it:\n{live}"
    );
}

fn agent_viewport_text(model: &mut Runtime<FakeTerminal>) -> String {
    agent_viewport_lines(model, 80, 10)
        .iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn after_a_clear_the_new_sessions_streamed_lines_reach_scrollback_and_the_old_ones_do_not_replay() {
    let mut model = scrollback_model(40);
    let mut old = Session::new();
    for index in 0..4 {
        old.turns_mut_for_test()
            .push(user_turn(&format!("old q{index}")));
        old.turns_mut_for_test().push(assistant_turn(
            &format!("old a{index}"),
            TurnStatus::Finalized,
        ));
    }
    model.publish(old.clone());
    assert!(model.ui.borrow().live_tail().committed_line_cursor > 4);

    // `/clear`: a new Session starts streaming, then settles.
    let mut fresh = Session::new();
    fresh.turns_mut_for_test().push(user_turn("new q"));
    fresh
        .turns_mut_for_test()
        .push(assistant_turn("new a", TurnStatus::Streaming));
    model.publish(fresh.clone());
    assert!(!inserted_text(&model).contains("new a"));
    fresh.turns_mut_for_test().pop();
    fresh
        .turns_mut_for_test()
        .push(assistant_turn("new a", TurnStatus::Finalized));
    model.publish(fresh.clone());
    model.draw();

    let history = inserted_text(&model);
    assert_once_in_order(
        &history,
        &["old q0", "old a0", "old q3", "old a3", "new q", "new a"],
    );
}

#[test]
fn todos_rebuilt_with_the_same_content_keep_the_checklist_scroll_and_replaced_ones_reset_it_once() {
    let mut model = todo_model();
    model.publish(todo_session(20));
    toggle_todos(&mut model);
    let top = rendered_todos(&mut model);
    page_todos(&mut model, true);
    let scrolled = rendered_todos(&mut model);
    assert_ne!(scrolled, top);

    // The same todos in a new allocation: equal by value, so the scroll stays.
    model.update_published(|session| {
        let items: Vec<_> = session.todos().iter().cloned().collect();
        *session.todos_mut_for_test() = items.into_iter().collect();
    });
    assert_eq!(rendered_todos(&mut model), scrolled);

    // A replaced list resets the scroll once; later unrelated publishes leave it.
    model.update_published(|session| session.todos_mut_for_test()[1].content = "changed".into());
    assert_eq!(rendered_todos(&mut model), top);
    page_todos(&mut model, true);
    let paged = rendered_todos(&mut model);
    assert_ne!(paged, top);
    model.update_published(|session| session.live_mut().set_mode("plan"));
    assert_eq!(rendered_todos(&mut model), paged);
}

/// The rows the prompt shows in `frame`: from its heading to the separator above the Composer.
fn prompt_rows_shown(frame: &str) -> usize {
    let rows: Vec<&str> = frame.lines().collect();
    let heading = rows
        .iter()
        .position(|row| row.starts_with("── Approve") || row.starts_with("── Question"))
        .unwrap_or_else(|| panic!("no prompt on screen:\n{frame}"));
    let separator = rows[heading + 1..]
        .iter()
        .position(|row| row.starts_with('─') && row.trim_matches('─').trim().is_empty())
        .unwrap_or_else(|| panic!("the prompt has no end:\n{frame}"));
    separator + 1
}

#[test]
fn the_shown_prompt_is_measured_at_the_frames_width() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    let long = format!("run {}", "a long command ".repeat(8));
    let first = simple_call(uuid::Uuid::new_v4(), &long);
    harness.waiting(root, vec![first.clone()]);
    let wide = prompt_rows_shown(&harness.frame());

    // A resize is wrapped at the new width in the very next frame.
    harness.model.terminal.as_mut().unwrap().width = 30;
    let narrow = prompt_rows_shown(&harness.frame());
    assert!(narrow > wide, "{narrow} rows at 30 columns, {wide} at 80");

    // A question replaces the approval with a prompt of another kind.
    harness.clear_waiting(root);
    harness.waiting(root, vec![asked_two_questions(uuid::Uuid::new_v4())]);
    let frame = harness.frame();
    assert_eq!(harness.model.waiting_prompt(), Some(WaitingKind::Question));
    let question = prompt_rows_shown(&frame);
    assert_ne!(question, narrow, "a question wants rows of its own");
}

#[test]
fn a_second_call_changes_the_prompts_body_and_the_layout_follows() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    harness.model.terminal.as_mut().unwrap().width = 30;
    let first = simple_call(
        uuid::Uuid::new_v4(),
        &format!("run {}", "a long command ".repeat(8)),
    );
    harness.waiting(root, vec![first.clone()]);
    let frame = harness.frame();
    assert!(!frame.contains("←/→ call"), "{frame}");
    let one_call = prompt_rows_shown(&frame);

    harness.waiting(
        root,
        vec![
            first,
            simple_call(
                uuid::Uuid::new_v4(),
                &format!("run {}", "more words ".repeat(12)),
            ),
        ],
    );
    let frame = harness.frame();
    assert!(frame.contains("←/→ call"), "{frame}");
    assert!(prompt_rows_shown(&frame) >= one_call, "{frame}");
}

#[test]
fn the_prompt_gets_the_rows_it_wants() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    harness.waiting(root, vec![simple_call(uuid::Uuid::new_v4(), "a call")]);
    let wanted = prompt_rows_shown(&harness.frame());

    // A prompt that wants more rows is given more.
    let long = format!("run {}", "a long command ".repeat(8));
    harness.waiting(root, vec![simple_call(uuid::Uuid::new_v4(), &long)]);
    let more = prompt_rows_shown(&harness.frame());
    assert!(
        more > wanted,
        "{more} rows for a long call, {wanted} for a short one"
    );
}
