use super::*;

#[test]
fn running_agent_is_visible_and_pulses_while_root_idle() {
    let clock = FakeClock::new();
    let mut model = Runtime::new_test(
        RuntimeOpts::test(UiTheme::default())
            .with_clock(clock.clock())
            .with_terminal(FakeTerminal {
                screen_height: Some(24),
                ..Default::default()
            }),
    )
    .unwrap();
    let root = Session::new();
    model.publish(root.clone());
    let mut child = Session::delegated(
        Default::default(),
        crate::agent::types::DelegationMetadata::new(
            root.id(),
            "spawn".into(),
            "Reviewer".into(),
            None,
            crate::agent::types::DelegatedAssignment {
                provenance: crate::agent::types::AssignmentProvenance::DelegatingAssistant,
                text: "Assignment banner must not appear".into(),
            },
            "Reviewing Authentication".into(),
        ),
    );
    child.turns_mut_for_test().push(assistant_turn(
        "Old line\nRead auth.rs\nRead session.rs\nChecking expiry",
        TurnStatus::Streaming,
    ));
    model.publish_child(child.clone());
    model.draw();
    let screen = model.terminal.as_ref().unwrap().buffer.as_ref().unwrap();
    let text: String = screen.content().iter().map(|cell| cell.symbol()).collect();
    assert!(text.contains("Reviewer"));
    assert!(text.contains("Checking expiry"));
    assert!(!text.contains("Old line"));
    assert!(!text.contains("Assignment banner"));
    let before = model.phase();
    clock.advance(Duration::from_millis(250));
    model.draw();
    clock.advance(Duration::from_millis(250));
    model.draw();
    assert_eq!(model.phase(), before + 2);
    assert!(model.terminal.as_ref().unwrap().inserted.is_empty());
    let automatic = agent_viewport_lines(&mut model, 80, 10)[0].spans[1]
        .style
        .bg;
    model.apply_theme("catppuccin");
    let themed = agent_viewport_lines(&mut model, 80, 10)[0].spans[1]
        .style
        .bg;
    assert_ne!(automatic, themed);
    // A fresh model renders the same definition with the same theme color.
    let mut restarted = Runtime::new_test(
        RuntimeOpts::test(crate::ui::theme::resolve("catppuccin"))
            .with_terminal(FakeTerminal::default()),
    )
    .unwrap();
    restarted.publish(root.clone());
    restarted.publish_child(child);
    assert_eq!(
        agent_viewport_lines(&mut restarted, 80, 10)[0].spans[1]
            .style
            .bg,
        themed
    );
}

#[test]
fn child_inspector_navigation_preserves_root_and_commits_once() {
    use tuirealm::event::{Key, KeyModifiers};
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(24),
        ..Default::default()
    });
    let mut root = Session::new();
    let root_id = harness.root(root.clone());
    let mut child = Session::delegated(
        Default::default(),
        crate::agent::types::DelegationMetadata::new(
            root.id(),
            "spawn".into(),
            "general".into(),
            None,
            crate::agent::types::DelegatedAssignment {
                provenance: crate::agent::types::AssignmentProvenance::DelegatingAssistant,
                text: "Child assignment".into(),
            },
            "Inspect".into(),
        ),
    );
    child
        .turns_mut_for_test()
        .push(assistant_turn("Child only", TurnStatus::Finalized));
    let child_id = harness.child(root_id, child);

    harness.key(Key::Down);
    let picker_frame = harness.frame();
    assert!(
        picker_frame.contains("Inspect") && picker_frame.contains("Space toggle · Enter inspect"),
        "Down must open the agent picker listing the child:\n{picker_frame}"
    );
    harness.key(Key::Enter);
    let inspecting = harness.frame();
    assert!(inspecting.contains("Child only"));
    assert_eq!(
        harness.model.agent.borrow().select(Session::id),
        Some(root_id)
    );
    assert!(harness.commands().is_empty());

    root.turns_mut_for_test()
        .push(assistant_turn("Root accumulated", TurnStatus::Finalized));
    harness.root(root);
    harness.frame();
    assert!(harness.model.terminal.as_ref().unwrap().inserted.is_empty());

    harness.key_with_modifiers(Key::Char('c'), KeyModifiers::CONTROL);
    assert_eq!(
        harness.commands(),
        vec![Command::SessionCommand {
            session_id: child_id,
            command: Box::new(Command::Cancel)
        }]
    );

    harness.key(Key::Esc);
    harness.frame();
    let after_close = harness.frame();
    let history = harness
        .model
        .terminal
        .as_ref()
        .unwrap()
        .inserted
        .iter()
        .flatten()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(history.matches("Root accumulated").count(), 1);
    assert!(!history.contains("Child"));
    assert!(!after_close.contains("Ctrl-C stop viewed agent"));
    assert_eq!(
        harness
            .model
            .terminal
            .as_ref()
            .unwrap()
            .inspection_transitions,
        [true, false]
    );
}
