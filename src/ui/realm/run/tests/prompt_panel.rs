use super::*;

fn proposing_batch_for(command: &str) -> Vec<Item> {
    vec![awaiting_item(
        uuid::Uuid::new_v4(),
        "Run shell command",
        serde_json::json!({
            "command": command,
            "timeout_ms": 1000,
            "workspace_root": "/workspace",
            "shell": "/bin/sh",
        }),
        Some(crate::tool::ShellApproval {
            command: command.into(),
            offer: Vec::new(),
        }),
    )]
}

#[test]
fn a_question_call_shows_a_tab_per_question_and_sends_one_reply_when_all_are_answered() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    let tool_item_id = uuid::Uuid::new_v4();
    harness.waiting(root, vec![asked_two_questions(tool_item_id)]);
    assert_eq!(harness.focus(), Some(Id::Question));

    let frame = harness.frame();
    assert!(frame.contains("Question 1"), "{frame}");
    assert!(frame.contains("Question 2"), "{frame}");
    assert!(frame.contains("Choose language"), "{frame}");

    // The first answer moves to the second question and sends nothing yet.
    harness.key(tuirealm::event::Key::Char('2'));
    harness.key(tuirealm::event::Key::Enter);
    assert_eq!(harness.commands(), vec![]);
    harness.frame();
    harness.key(tuirealm::event::Key::Char('2'));
    harness.key(tuirealm::event::Key::Enter);

    let sent = harness.commands();
    let [Command::QuestionResponse(response)] = sent.as_slice() else {
        panic!("expected one reply, got {sent:?}");
    };
    assert_eq!(
        response.id,
        crate::agent::protocol::QuestionId {
            session_id: root,
            tool_item_id
        }
    );
    let crate::agent::question::QuestionReply::Answered { answers } = &response.reply else {
        panic!("expected answers");
    };
    assert_eq!(
        answers["a"],
        crate::agent::question::QuestionSelection::Option {
            option_index: 1,
            note: None
        }
    );
    // "Choose editor" has one option, so 2 is "None of the above".
    assert_eq!(
        answers["b"],
        crate::agent::question::QuestionSelection::None { note: None }
    );
}

#[test]
fn a_refused_reply_reopens_the_question_and_shows_the_error() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    let tool_item_id = uuid::Uuid::new_v4();
    harness.waiting(root, vec![asked_item(tool_item_id)]);
    harness.frame();
    harness.key(tuirealm::event::Key::Enter);
    assert_eq!(harness.commands().len(), 1);
    assert!(harness.frame().contains("Sent; waiting"));

    harness.fail_prompt(
        root,
        tool_item_id,
        PromptFailure::Question(crate::agent::protocol::AgentError::Other(
            "could not save".into(),
        )),
    );

    let frame = harness.frame();
    assert!(frame.contains("could not save"), "{frame}");
    assert!(!frame.contains("Sent; waiting"), "{frame}");
    harness.key(tuirealm::event::Key::Enter);
    assert_eq!(harness.commands().len(), 1);
}

#[test]
fn a_failed_question_reply_is_shown_once_across_many_frames_and_resubmitting_adds_no_second_error()
{
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    let tool_item_id = uuid::Uuid::new_v4();
    harness.waiting(root, vec![asked_item(tool_item_id)]);
    harness.frame();
    harness.key(tuirealm::event::Key::Enter);
    assert_eq!(harness.commands().len(), 1);
    harness.fail_prompt(
        root,
        tool_item_id,
        PromptFailure::Question(crate::agent::protocol::AgentError::Other(
            "could not save".into(),
        )),
    );
    assert!(harness.frame().contains("could not save"));

    // Resubmitting: the same, already handled entry is still published for every frame.
    harness.key(tuirealm::event::Key::Enter);
    assert_eq!(harness.commands().len(), 1);
    for _ in 0..5 {
        publish_unrelated_change(&mut harness.model);
        let frame = harness.frame();
        assert!(frame.contains("Sent; waiting"), "{frame}");
        assert!(!frame.contains("could not save"), "{frame}");
    }
}

#[test]
fn the_prompt_keeps_its_rows_when_subagent_blocks_compete_for_them() {
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    let item = uuid::Uuid::new_v4();
    // The head session's call offers a rule, so the options take several rows too.
    harness.waiting_child(proposing_batch(item, &["cargo publish *"]));
    for _ in 0..3 {
        harness.waiting_child(vec![simple_call(uuid::Uuid::new_v4(), "another call")]);
    }

    observe_agent_blocks(&mut harness.model, 80);
    let metrics = harness.model.layout_at(80, 34);
    let wanted = harness.model.prompt_rows(80).unwrap();
    assert!(metrics.agents_height > 0, "{metrics:?}");
    assert!(
        metrics.prompt_height >= wanted.min(14),
        "prompt got {} of {} rows beside {} agent rows",
        metrics.prompt_height,
        wanted,
        metrics.agents_height
    );
}

#[test]
fn a_command_that_does_not_fit_cannot_be_approved_without_scrolling_to_it() {
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(12),
        ..Default::default()
    });
    let root = harness.root(Session::default());
    let item = uuid::Uuid::new_v4();
    let command = (0..12)
        .map(|line| format!("echo step-{line}"))
        .collect::<Vec<_>>()
        .join("\n");
    harness.waiting(
        root,
        vec![awaiting_item(
            item,
            "Run shell command",
            serde_json::json!({"command": command, "timeout_ms": 1000, "workspace_root": "/w", "shell": "/bin/sh"}),
            Some(crate::tool::ShellApproval {
                command: command.clone(),
                offer: vec![permission_rule("echo *")],
            }),
        )],
    );
    // A 12-row terminal cannot show twelve command lines beside the options and footer.
    let frame = harness.frame();
    assert!(!frame.contains("step-11"), "{frame}");

    harness.key(tuirealm::event::Key::Enter);
    assert_eq!(
        harness.commands(),
        vec![],
        "approved a command it never showed"
    );

    // Reading down to the last command line arms it.
    for _ in 0..8 {
        harness.key_with_modifiers(
            tuirealm::event::Key::Down,
            tuirealm::event::KeyModifiers::CONTROL,
        );
        harness.frame();
    }
    harness.key(tuirealm::event::Key::Enter);
    assert_eq!(harness.commands().len(), 1);
}

#[test]
fn the_chip_counts_a_session_that_starts_waiting_behind_the_shown_one() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    harness.waiting(root, vec![simple_call(uuid::Uuid::new_v4(), "root call")]);
    let frame = harness.frame();
    assert!(!frame.contains("1 of"), "{frame}");

    harness.waiting_child(vec![simple_call(uuid::Uuid::new_v4(), "child call")]);
    let frame = harness.frame();
    assert!(frame.contains("1 of 2"), "{frame}");
}

#[test]
fn a_new_waiting_session_keeps_the_selection_and_note_on_the_shown_prompt() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    let (first, second) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    harness.waiting(
        root,
        vec![
            simple_call(first, "first call"),
            simple_call(second, "second call"),
        ],
    );
    harness.frame();
    harness.key(Key::Right);
    harness.frame();
    // A digit would answer at once, so the note is added after moving to the option.
    harness.key(Key::Down);
    harness.key(Key::Tab);
    harness.key(Key::Char('x'));
    harness.frame();

    harness.waiting_child(vec![simple_call(uuid::Uuid::new_v4(), "child call")]);
    harness.key(Key::Tab);
    harness.key(Key::Enter);

    let sent = harness.commands();
    let [Command::SessionCommand { command, .. }] = sent.as_slice() else {
        panic!("expected one command, got {sent:?}");
    };
    let Command::ToolApproval {
        tool_item_id,
        decision,
    } = command.as_ref()
    else {
        panic!("expected an approval, got {command:?}");
    };
    assert_eq!(*tool_item_id, second);
    assert!(
        matches!(decision, Decision::Deny { note: Some(note) } if note.as_str() == "x"),
        "{decision:?}"
    );
}

#[test]
fn a_refused_reply_for_a_question_no_longer_shown_tells_the_user_and_keeps_its_answers() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    let (first, second) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    let other = serde_json::json!({"questions":[{"id":"z","question":"Choose shell","options":[{"label":"zsh"}]}]}).to_string();
    harness.waiting(
        root,
        vec![
            asked_two_questions(first),
            Item::Tool(ToolItem::fixture_asked(other).with_id(second)),
        ],
    );
    harness.frame();
    // Tab one: the second option with a note. Tab two: none of the above.
    harness.key(Key::Char('2'));
    harness.key(Key::Tab);
    harness.key(Key::Char('n'));
    harness.key(Key::Tab);
    harness.key(Key::Enter);
    harness.frame();
    harness.key(Key::Char('2'));
    harness.key(Key::Enter);
    let original = harness.commands();
    assert_eq!(original.len(), 1);
    // The first call's reply is on its way, so the second question is on screen.
    let frame = harness.frame();
    assert!(frame.contains("Choose shell"), "{frame}");

    harness.fail_prompt(
        root,
        first,
        PromptFailure::Question(crate::agent::protocol::AgentError::Other(
            "disk full".into(),
        )),
    );

    let frame = harness.frame();
    assert!(
        frame.contains("the answer was not applied: disk full"),
        "{frame}"
    );
    assert!(frame.contains("Choose language"), "{frame}");
    assert!(frame.contains("✔"), "answers were lost: {frame}");

    // One Enter repeats the very reply that was refused.
    harness.key(Key::Enter);
    assert_eq!(harness.commands(), original);
}

#[test]
fn a_call_waiting_behind_an_open_picker_does_not_take_its_keys() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    let child = viewport_child(&Session::default(), "Reviewer");
    harness.child(root, child);
    harness.open_picker(PickerKind::Agents);

    harness.waiting_child(proposing_batch(uuid::Uuid::new_v4(), &["cargo publish *"]));
    harness.key(Key::Down);
    harness.key(Key::Enter);
    harness.key(Key::Esc);

    assert_eq!(harness.commands(), vec![], "{}", harness.frame());
}

#[test]
fn a_question_arriving_over_an_open_picker_closes_it_and_takes_the_keys() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    harness.child(root, viewport_child(&Session::default(), "Reviewer"));
    harness.open_picker(PickerKind::Agents);
    assert_eq!(harness.focus(), Some(Id::Picker));

    present_question(&mut harness.model);
    assert!(!harness.model.ui.borrow().select(modal_picker_open));
    harness.key(Key::Esc);

    // The Esc went to the question, not to a picker.
    assert_eq!(harness.focus(), Some(Id::Question));
    let frame = harness.frame();
    assert!(frame.contains("Question"), "{frame}");
}

#[test]
fn an_approval_arriving_over_an_open_picker_closes_it_and_takes_the_frame() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    harness.open_picker(PickerKind::Commands);
    assert!(harness.frame().contains("/help"));
    harness
        .model
        .forward_to_picker(&tuirealm::event::Event::Tick);
    harness.waiting(
        root,
        proposing_batch(uuid::Uuid::new_v4(), &["cargo publish *"]),
    );

    let frame = harness.frame();
    assert_eq!(harness.focus(), Some(Id::Approval));
    assert!(!frame.contains("/help"), "{frame}");
    assert!(frame.contains("cargo publish"), "{frame}");
}

#[test]
fn an_approval_arriving_over_the_command_picker_puts_the_users_draft_back() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    harness.model.composer_store.borrow_mut().edit("keep me", 0);
    harness.key(tuirealm::event::Key::Char('/'));
    harness.key(tuirealm::event::Key::Char('h'));
    assert_eq!(harness.model.composer_text(), "/h keep me");

    harness.waiting(
        root,
        proposing_batch(uuid::Uuid::new_v4(), &["cargo publish *"]),
    );
    harness.send(UiMsg::Tick);

    assert_eq!(harness.focus(), Some(Id::Approval));
    assert_eq!(harness.model.composer_text(), "keep me");
}

#[test]
fn a_prompt_over_a_draft_with_unread_rows_points_at_scrolling() {
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(16),
        ..Default::default()
    });
    let root = harness.root(Session::default());
    for ch in "draft".chars() {
        harness.key(tuirealm::event::Key::Char(ch));
    }
    let command = (0..11)
        .map(|line| format!("echo line-{line}"))
        .collect::<Vec<_>>()
        .join("\n");
    harness.waiting(root, proposing_batch_for(&command));

    let frame = harness.frame();
    assert_eq!(harness.focus(), Some(Id::Approval));
    assert!(frame.contains("read the rest"), "{frame}");
    assert!(!frame.contains("Ctrl-O"), "{frame}");
}

#[test]
fn a_small_terminal_gives_the_prompt_the_whole_frame_and_the_draft_returns_after_it() {
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(14),
        ..Default::default()
    });
    let root = harness.root(Session::default());
    for ch in "my precious draft".chars() {
        harness.key(tuirealm::event::Key::Char(ch));
    }
    harness.waiting(
        root,
        proposing_batch(uuid::Uuid::new_v4(), &["cargo publish *"]),
    );
    assert_eq!(harness.focus(), Some(Id::Approval));

    let frame = harness.frame();
    assert!(frame.contains("cargo publish"), "{frame}");
    assert!(!frame.contains("my precious draft"), "{frame}");

    harness.clear_waiting(root);
    let frame = harness.frame();
    assert!(frame.contains("my precious draft"), "{frame}");
}

#[test]
fn a_squeezed_question_fills_the_frame() {
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(8),
        ..Default::default()
    });
    harness.root(Session::default());
    present_question(&mut harness.model);

    let frame = harness.frame();
    assert_eq!(harness.focus(), Some(Id::Question));
    assert!(frame.contains("── Question "), "{frame}");
    assert!(
        !frame.contains("code mode"),
        "the prompt fills the frame: {frame}"
    );
}

#[test]
fn esc_on_a_child_prompt_denies_the_calls_still_open_after_one_was_approved() {
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    let (first, second) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    let child = harness.waiting_child(vec![
        simple_call(first, "first call"),
        simple_call(second, "second call"),
    ]);

    harness.frame();
    harness.key(tuirealm::event::Key::Enter);
    assert_eq!(harness.commands().len(), 1);
    harness.frame();
    harness.key(tuirealm::event::Key::Esc);

    assert_eq!(
        harness.commands(),
        vec![Command::SessionCommand {
            session_id: child,
            command: Box::new(Command::ToolApproval {
                tool_item_id: second,
                decision: Decision::Deny { note: None },
            }),
        }]
    );
}

#[test]
fn a_picker_opened_by_a_message_queued_behind_the_prompt_does_not_appear_under_it() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    harness.waiting(root, proposing_batch(uuid::Uuid::new_v4(), &[]));
    assert_eq!(harness.focus(), Some(Id::Approval));

    harness.open_picker(PickerKind::Commands);

    let frame = harness.frame();
    assert_eq!(harness.focus(), Some(Id::Approval));
    assert!(!frame.contains("/help"), "{frame}");
}

#[test]
fn escape_before_the_prompt_was_drawn_is_the_composers_interrupt() {
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    let child = harness.waiting_child(vec![simple_call(uuid::Uuid::new_v4(), "child call")]);
    harness.model.write_turn(TurnSummary::Streaming);
    assert_eq!(harness.focus(), Some(Id::Approval));

    // The child's prompt just took the keyboard and no frame has shown it: this Esc was meant
    // to stop the root's turn, so it must not deny calls nobody has seen.
    harness.esc();

    let sent = harness.commands();
    assert!(
        !sent.iter().any(|command| matches!(
            command,
            Command::SessionCommand { session_id, .. } if *session_id == child
        )),
        "{sent:?}"
    );
    assert_eq!(harness.model.turn_summary(), TurnSummary::Interrupted);
}

#[test]
fn the_first_frame_after_a_prompt_arrives_reserves_and_draws_no_picker_before_the_picker_ticks() {
    for kind in [PickerKind::Help, PickerKind::Commands] {
        let mut harness = UiHarness::new();
        let root = harness.root(Session::default());
        harness.open_picker(kind);
        assert!(picker_rows(&mut harness.model) > 0, "{kind:?}");

        // The prompt arrives; the Picker has not seen an event since.
        harness.waiting(
            root,
            proposing_batch(uuid::Uuid::new_v4(), &["cargo publish *"]),
        );
        let frame = harness.frame();

        assert_eq!(
            picker_rows(&mut harness.model),
            0,
            "{kind:?}: no rows reserved"
        );
        assert!(
            !harness.model.ui.borrow().select(modal_picker_open),
            "{kind:?}"
        );
        assert!(!frame.contains("? for help menu"), "{kind:?}: {frame}");
        assert!(!frame.contains("/help"), "{kind:?}: {frame}");
        assert!(frame.contains("cargo publish"), "{kind:?}: {frame}");
    }
}
