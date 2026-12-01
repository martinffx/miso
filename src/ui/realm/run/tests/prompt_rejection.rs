use super::*;

#[test]
fn a_prompt_replaces_the_composer_and_the_draft_returns_after_it() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    harness.key(tuirealm::event::Key::Char('h'));
    harness.key(tuirealm::event::Key::Char('i'));
    assert!(harness.frame().contains("> hi"));
    harness.waiting(root, vec![simple_call(uuid::Uuid::new_v4(), "late call")]);

    let frame = harness.frame();
    assert!(frame.contains("Approve"), "{frame}");
    assert!(!frame.contains("> hi"), "{frame}");
    assert!(!frame.contains("Ctrl-O"), "{frame}");
    // The prompt took the composer's rows: the status bar follows it with no gap.
    let rows: Vec<&str> = frame.lines().collect();
    let bottom = rows.iter().rposition(|row| row.starts_with('─')).unwrap();
    assert!(!rows[bottom + 1].trim().is_empty(), "{frame}");

    harness.clear_waiting(root);
    let frame = harness.frame();
    assert!(frame.contains("> hi"), "{frame}");
    assert_eq!(harness.focus(), Some(Id::Composer));
    assert_eq!(harness.model.composer_text(), "hi");
}

#[test]
fn a_prompt_over_the_inspector_is_visible_and_answerable() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    harness.child(root, viewport_child(&Session::new(), "Reviewer"));
    harness.inspect_first_agent();
    assert_eq!(harness.focus(), Some(Id::AgentInspector));
    let call = uuid::Uuid::new_v4();

    harness.waiting(root, vec![simple_call(call, "root call")]);

    assert_eq!(harness.focus(), Some(Id::Approval));
    let frame = harness.frame();
    assert!(frame.contains("root call"), "{frame}");
    assert!(frame.contains("Reviewing Authentication"), "{frame}");
    harness.advance(Duration::from_millis(400));
    harness.frame();
    harness.key(Key::Char('1'));
    harness.key(Key::Enter);
    let commands = harness.commands();
    assert!(
        matches!(
            commands.as_slice(),
            [Command::SessionCommand { command, .. }]
                if matches!(**command, Command::ToolApproval { tool_item_id, decision: Decision::Approve { .. } } if tool_item_id == call)
        ),
        "{commands:?}"
    );
}
