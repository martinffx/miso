use super::*;

#[test]
fn running_agent_is_visible_while_root_idle() {
    let clock = FakeClock::new();
    let mut model = Runtime::new_test(
        RuntimeOpts::test(miso_core::config::ThemeName::Default)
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
        miso_core::types::DelegationMetadata::new(
            root.id(),
            "spawn".into(),
            "Reviewer".into(),
            None,
            miso_core::types::DelegatedAssignment {
                provenance: miso_core::types::AssignmentProvenance::DelegatingAssistant,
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
    // `main` leads the list; the child's name carries its identity colour.
    let automatic = agent_viewport_lines(&mut model, 80, 10)[1].spans[1]
        .style
        .fg;
    model.apply_theme("catppuccin");
    let themed = agent_viewport_lines(&mut model, 80, 10)[1].spans[1]
        .style
        .fg;
    assert_ne!(automatic, themed);
    // A fresh model renders the same definition with the same theme color.
    let mut restarted = Runtime::new_test(
        RuntimeOpts::test(miso_core::config::ThemeName::Catppuccin)
            .with_terminal(FakeTerminal::default()),
    )
    .unwrap();
    restarted.publish(root.clone());
    restarted.publish_child(child);
    assert_eq!(
        agent_viewport_lines(&mut restarted, 80, 10)[1].spans[1]
            .style
            .fg,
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
        miso_core::types::DelegationMetadata::new(
            root.id(),
            "spawn".into(),
            "general".into(),
            None,
            miso_core::types::DelegatedAssignment {
                provenance: miso_core::types::AssignmentProvenance::DelegatingAssistant,
                text: "Child assignment".into(),
            },
            "Inspect".into(),
        ),
    );
    child
        .turns_mut_for_test()
        .push(assistant_turn("Child only", TurnStatus::Finalized));
    let child_cancel = miso_ui_store::test_support::cancel_of(&child);
    let child_id = harness.child(root_id, child);

    // The first Down gives the list the keys at main; the second highlights the child and
    // Enter views it.
    harness.key(Key::Down);
    harness.key(Key::Down);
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
    assert_eq!(harness.requests(), vec![(child_id, child_cancel)]);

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
    assert!(!after_close.contains("Message @"));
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
