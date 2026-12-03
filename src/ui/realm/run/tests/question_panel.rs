use super::*;
use crate::agent::types::apply_decider;

/// The snapshot that follows the user's answer: the question call is completed.
fn complete_question<T: MisoTerminal>(
    model: &mut Runtime<T>,
    id: crate::agent::protocol::QuestionId,
) {
    settle_question(
        model,
        id,
        crate::tool::ToolResult::Completed {
            output: crate::tool::ToolOutput::from("answered"),
        },
    );
}

/// The snapshot that follows an interrupt: the question call is withdrawn.
fn withdraw_question<T: MisoTerminal>(
    model: &mut Runtime<T>,
    id: crate::agent::protocol::QuestionId,
) {
    settle_question(
        model,
        id,
        crate::tool::ToolResult::from_execution(Err(crate::tool::ToolError::cancelled()), true),
    );
}

fn settle_question<T: MisoTerminal>(
    model: &mut Runtime<T>,
    id: crate::agent::protocol::QuestionId,
    result: crate::tool::ToolResult,
) {
    let mut session = model.agent.borrow().select(Session::clone).unwrap();
    apply_decider(&mut session, |s| {
        s.settle_provider_tool(id.tool_item_id, result)
    })
    .unwrap();
    model.publish(session);
}

#[test]
fn root_question_is_visible_during_child_inspection_and_restores_focus() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(24),
        ..Default::default()
    });
    let root = Session::default();
    let root_id = harness.root(root.clone());
    let child = viewport_child(&root, "Reviewer");
    harness.child(root_id, child);
    harness.open_picker(PickerKind::Agents);
    harness.key(Key::Enter);
    assert_eq!(harness.focus(), Some(Id::AgentInspector));

    let id = present_question(&mut harness.model);
    // The question shows over the inspector and has the keyboard.
    let frame = harness.frame();
    assert_eq!(harness.focus(), Some(Id::Question));
    assert!(frame.contains("Choose language"), "{frame}");
    complete_question(&mut harness.model, id);
    assert_eq!(harness.focus(), Some(Id::AgentInspector));
    harness.frame();
    assert!(harness.model.terminal.as_ref().unwrap().inserted.is_empty());
}

#[test]
fn a_question_over_a_draft_takes_the_keyboard_and_gives_it_back() {
    let mut model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_terminal(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        }),
    )
    .unwrap();
    model.publish(todo_session(20));
    toggle_todos(&mut model);
    let top = rendered_todos(&mut model);
    page_todos(&mut model, true);
    let scrolled = rendered_todos(&mut model);
    assert!(scrolled[0].contains("Full"), "{scrolled:?}");
    assert_ne!(scrolled, top, "PgDn must move the rows");

    send_key(&mut model, tuirealm::event::Key::Char('x'));
    let base = model
        .agent
        .borrow()
        .select(Session::clone)
        .unwrap_or_default();
    let id = present_question(&mut model);
    // The question is not drawn over the full todo view; it has the keyboard, the draft waits.
    assert_eq!(model.app.focus(), Some(&Id::Question));
    assert_eq!(model.composer_text(), "x");
    // A call needing approval joins the response that holds the question: approvals come first.
    let waiting_id = uuid::Uuid::new_v4();
    model.publish(session_awaiting(
        base.clone(),
        vec![asked_item(id.tool_item_id), simple_call(waiting_id, "Run")],
    ));
    let frame = frame_text(&mut model);
    assert!(frame.contains("Approve"), "{frame}");
    assert!(!frame.contains("── Question "), "{frame}");
    // Once nothing is left to approve, the question is next.
    model.publish(session_awaiting(base, vec![asked_item(id.tool_item_id)]));
    let frame = frame_text(&mut model);
    assert!(frame.contains("── Question "), "{frame}");
    assert!(!frame.contains("Approve"), "{frame}");
    assert_eq!(model.app.focus(), Some(&Id::Question));
    complete_question(&mut model, id);
    assert_eq!(model.app.focus(), Some(&Id::Composer));
    assert_eq!(model.composer_text(), "x");
}

#[test]
fn question_focus_survives_delayed_composer_acknowledgment() {
    let (tx, mut rx) = crate::ui::store::test_support::command_channel();
    let mut model = Runtime::<RealmTerminal>::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_command_sink(tx),
    )
    .unwrap();
    model.submit_composer("sent".into());
    let Action::SubmitComposer { submission_id, .. } = rx.try_recv().unwrap() else {
        panic!("expected SubmitComposer")
    };
    present_question(&mut model);
    model.accept_submission(
        &rx,
        submission_id,
        crate::agent::protocol::Outcome::UserTurn,
    );
    assert_eq!(model.app.focus(), Some(&Id::Question));
}

fn question_key<T: MisoTerminal>(model: &mut Runtime<T>, code: tuirealm::event::Key) {
    // The prompt only acts on keys once it has been drawn, as in the running UI.
    model.draw();
    let msg =
        model
            .app
            .get_component_mut(&Id::Question)
            .unwrap()
            .on(&tuirealm::event::Event::Keyboard(
                tuirealm::event::KeyEvent {
                    code,
                    modifiers: tuirealm::event::KeyModifiers::NONE,
                },
            ));
    model.handle_event(msg.into_iter().collect());
}

#[test]
fn question_disconnect_keeps_the_question_without_success_or_quit() {
    let mut model = Runtime::<FakeTerminal>::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_terminal(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        }),
    )
    .unwrap();
    present_question(&mut model);
    question_key(&mut model, tuirealm::event::Key::Tab);
    question_key(&mut model, tuirealm::event::Key::Char('x'));
    model.disconnect_agent();
    assert!(!model.quit());
    assert_eq!(model.app.focus(), Some(&Id::Question));
    assert!(matches!(model.turn_summary(), TurnSummary::Error(_)));
    // The first Esc only leaves the note; the second declines, and with the agent gone that
    // dismisses the question locally.
    question_key(&mut model, tuirealm::event::Key::Esc);
    assert_eq!(model.app.focus(), Some(&Id::Question));
    assert!(frame_text(&mut model).contains("── Question "));
    question_key(&mut model, tuirealm::event::Key::Esc);
    assert!(!frame_text(&mut model).contains("── Question "));
    assert_eq!(model.app.focus(), Some(&Id::Composer));
    assert!(matches!(model.turn_summary(), TurnSummary::Error(_)));
    ctrl_c(&mut model);
    ctrl_c(&mut model);
    assert!(model.quit());
}

#[test]
fn session_render_cache_survives_height_only_changes_and_updates_on_new_content() {
    let clock = FakeClock::new();
    let mut model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme())
            .with_clock(clock.clock())
            .with_terminal(FakeTerminal::default()),
    )
    .unwrap();
    let mut session = Session::default();
    let cached_turn = apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("Cache me"))
    })
    .unwrap();
    model.publish(session.clone());
    for _ in 0..3 {
        model.draw();
    }
    // A rebuild replaces the cached `Arc`, so pointer identity is the
    // observable "was this re-rendered" signal (no `#[cfg(test)]` counter).
    let cached = |model: &Runtime<FakeTerminal>| model.ui.borrow().live_tail().rendered;
    let built = cached(&model);
    // Idle ticks and a screen-height-only change leave the rendered content
    // untouched: the cache is keyed on width/theme/thinking-tick, not height.
    for _ in 0..3 {
        // An idle Session animates nothing, so the phase moving does not re-render it.
        clock.advance(Duration::from_millis(250));
        model.draw();
    }
    set_composer_lines(&mut model, 3);
    model.terminal.as_mut().unwrap().screen_height = Some(12);
    model.draw();
    assert!(
        Arc::ptr_eq(&built, &cached(&model)),
        "idle ticks and a height-only change must not re-render the session"
    );
    // Width and theme each rebuild it, through the
    // real `Runtime` wiring of the Stream Section's inputs.
    model.terminal.as_mut().unwrap().width = 30;
    model.draw();
    let after_width = cached(&model);
    assert!(
        !Arc::ptr_eq(&built, &after_width),
        "a width change rebuilds"
    );
    model.apply_theme("catppuccin");
    model.draw();
    let after_theme = cached(&model);
    assert!(
        !Arc::ptr_eq(&after_width, &after_theme),
        "a theme change rebuilds"
    );
    apply_decider(&mut session, |s| s.mark_user_turn_ready(cached_turn)).unwrap();
    apply_decider(&mut session, |s| {
        s.create_pending_user_turn(UserMessage::new("New content"))
    })
    .unwrap();
    model.publish(session);
    assert!(live_text(&mut model).contains("New content"));
    let mut thinking = Session::default();
    thinking
        .turns_mut_for_test()
        .push(assistant_turn_with_thinking(
            "Thinking",
            "",
            TurnStatus::Streaming,
        ));
    model.publish(thinking);
    let old = live_text(&mut model);
    clock.advance(Duration::from_millis(250));
    model.draw();
    assert_ne!(
        live_text(&mut model),
        old,
        "a thinking tick change must reproject the live text"
    );
}

#[test]
fn question_panel_stays_shown_during_resizing_and_updates() {
    let terminal = FakeTerminal {
        screen_height: Some(24),
        ..FakeTerminal::default()
    };
    let mut model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_terminal(terminal),
    )
    .unwrap();
    let tool_item_id = uuid::Uuid::new_v4();
    let session = session_awaiting(todo_session(20), vec![asked_item(tool_item_id)]);
    let id = crate::agent::protocol::QuestionId {
        session_id: session.id(),
        tool_item_id,
    };
    model.publish(session);
    for (width, height) in [(80, 24), (30, 24), (30, 12)] {
        model.terminal.as_mut().unwrap().width = width;
        model.terminal.as_mut().unwrap().screen_height = Some(height);
        // Snapshots keep arriving while the question waits; each still holds it.
        let current = model.agent.borrow().select(Session::clone).unwrap();
        model.publish(current);
        model.handle_event(vec![(UiMsg::Tick)]);
        model.draw();
        let rendered: String = model
            .terminal
            .as_ref()
            .unwrap()
            .buffer
            .as_ref()
            .unwrap()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(rendered.contains("Choose language"));
        assert_eq!(model.app.focus(), Some(&Id::Question));
    }
    withdraw_question(&mut model, id);
    assert_eq!(model.app.focus(), Some(&Id::Composer));
}
