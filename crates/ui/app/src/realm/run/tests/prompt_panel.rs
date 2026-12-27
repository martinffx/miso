use super::*;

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
            Some(miso_core::tool::ShellApproval {
                command: command.clone(),
                offer: vec![permission_rule("echo *")],
                justification: None,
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
    assert_eq!(
        frame.matches("── Question ").count(),
        1,
        "the prompt is drawn once, over the whole frame: {frame}"
    );
}
