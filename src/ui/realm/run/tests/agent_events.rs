use super::*;
use crate::agent::types::{apply_certain_decider, apply_decider};

#[test]
fn terminal_child_waits_for_durable_result_and_recovered_children_stay_out_of_viewport() {
    use crate::agent::types::RunOutcome;
    for (outcome, label, color) in [
        (
            RunOutcome::Completed {
                response: "done".into(),
            },
            "completed",
            UiTheme::default().badge_ok.fg,
        ),
        (
            RunOutcome::Failed {
                error: "failed provider".into(),
                incomplete_response: "partial".into(),
            },
            "failed",
            UiTheme::default().badge_bad.fg,
        ),
        (
            RunOutcome::Cancelled {
                incomplete_response: "partial".into(),
            },
            "canceled",
            UiTheme::default().muted.fg,
        ),
        (
            RunOutcome::Interrupted {
                incomplete_response: "partial".into(),
            },
            "interrupted",
            UiTheme::default().muted.fg,
        ),
    ] {
        let mut model = Runtime::new_test(
            RuntimeOpts::test(UiTheme::default()).with_terminal(FakeTerminal::default()),
        )
        .unwrap();
        let mut root = Session::new();
        model.publish(root.clone());
        let mut child = viewport_child(&root, "Reviewer");
        let unsettled = child.clone();
        model.publish_child(child.clone());
        apply_decider(&mut child, |s| s.settle_delegation(outcome)).unwrap();
        model.publish_child(child.clone());
        let pending = agent_viewport_lines(&mut model, 80, 10);
        assert!(pending[0].to_string().contains(label));
        assert_eq!(pending[0].spans[0].style.fg, color);
        assert!(model.terminal.as_ref().unwrap().inserted.is_empty());
        apply_certain_decider(&mut root, |s| s.import_child_result(&child));
        apply_certain_decider(&mut root, |s| s.select_child_results(true));
        apply_certain_decider(&mut root, Session::accept_child_results);
        model.publish(root.clone());
        assert!(agent_viewport_lines(&mut model, 80, 10).is_empty());
        let stale = unsettled;
        model.publish_child(stale);
        model.publish_child(child.clone());
        let mut compacted = root.clone();
        compacted.turns_mut_for_test().clear();
        model.publish(compacted);
        // With the durable `DelegatedResult` turn now gone, the viewport
        // would show this child again (`pending && !delivered`, see
        // `agent_viewport_lines`) unless the durable-arrival step above
        // actually cleared its "waiting for attribution" bookkeeping rather
        // than leaving it stuck pending forever. This assertion is the
        // observable proof of that, not just of `delivered`.
        assert!(agent_viewport_lines(&mut model, 80, 10).is_empty());
        // A fresh UI receives persisted terminal snapshots, without showing them as live.
        let mut recovered = Runtime::new_test(
            RuntimeOpts::test(UiTheme::default()).with_terminal(FakeTerminal::default()),
        )
        .unwrap();
        recovered.publish(root.clone());
        recovered.publish_child(child);
        assert!(agent_viewport_lines(&mut recovered, 80, 10).is_empty());
    }
}

#[test]
fn viewport_shrinks_tails_before_headers_and_protects_controls_on_small_screens() {
    let mut model = Runtime::new_test(
        RuntimeOpts::test(UiTheme::default()).with_terminal(FakeTerminal::default()),
    )
    .unwrap();
    let root = Session::new();
    model.publish(root.clone());
    for name in ["First", "Second", "Third"] {
        let mut child = viewport_child(&root, name);
        child
            .turns_mut_for_test()
            .push(assistant_turn("one\ntwo\nthree", TurnStatus::Streaming));
        model.publish_child(child);
    }
    let full = agent_viewport_lines(&mut model, 80, 12);
    assert_eq!(full.len(), 12);
    let short = agent_viewport_lines(&mut model, 80, 6);
    assert_eq!(short.len(), 6);
    assert_eq!(
        short
            .iter()
            .filter(|line| line.to_string().contains("⏺"))
            .count(),
        3
    );
    assert_eq!(
        short
            .iter()
            .filter(|line| line.to_string().trim() == "three")
            .count(),
        3
    );
    let tiny = agent_viewport_lines(&mut model, 80, 2);
    assert_eq!(tiny.len(), 2);
    assert_eq!(tiny[0], full[0]);
    assert!(tiny[1].to_string().contains("+2 more agents"));
    for height in 1..=24 {
        model.terminal.as_mut().unwrap().screen_height = Some(height);
        let metrics = model.layout_at(80, height);
        assert!(
            metrics.agents_height
                <= height.saturating_sub(metrics.composer_height + metrics.status_height) / 2
        );
        model.draw();
        assert!(model.terminal.as_ref().unwrap().last_height <= height);
    }
}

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

#[test]
fn attributed_child_snapshot_never_replaces_root() {
    let mut harness = UiHarness::new();
    let root = Session::default();
    let root_id = harness.root(root.clone());
    let child = viewport_child(&root, "general");
    harness.child(root_id, child);

    assert_eq!(
        harness.model.agent.borrow().select(Session::id),
        Some(root_id)
    );
    // The child's own session must be retained and rendered, not merged into
    // (or dropped in favor of) the root.
    let frame = harness.frame();
    assert!(frame.contains("Reviewing Authentication"), "{frame}");
}

#[test]
fn attributed_progress_and_errors_are_isolated_and_stale_events_ignored() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::new();
    let root = Session::default();
    let root_id = harness.root(root.clone());
    let item = uuid::Uuid::new_v4();
    let mut child = viewport_child(&root, "general");
    child.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Streaming,
        vec![Item::Tool(
            ToolItem::fixture("shell", "{}", ToolItemStatus::Running, None).with_id(item),
        )],
    ));
    let child_id = harness.child(root_id, child.clone());

    harness.open_picker(PickerKind::Agents);
    harness.key(Key::Enter);
    assert_eq!(harness.focus(), Some(Id::AgentInspector));

    harness.update_child(child_id, |child| {
        child
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other(
                "child failed".into(),
            ));
    });
    let with_error = harness.frame();
    assert!(with_error.contains("child failed"), "{with_error}");
    assert_eq!(harness.model.turn_summary(), TurnSummary::Idle);

    harness.update_child(child_id, |child| {
        child.live_mut().set_tool_progress(
            item,
            crate::tool::context::ToolProgress {
                text: "child only".into(),
                data: None,
            },
        );
    });
    let with_progress = harness.frame();
    assert!(with_progress.contains("child only"), "{with_progress}");

    // A brand-new root session starts with no children.
    harness.root(Session::default());
    let before_reopen = harness.frame();
    harness.open_picker(PickerKind::Agents);
    assert_eq!(
        harness.frame(),
        before_reopen,
        "no children must remain after the root changed, so opening the agent picker is a no-op"
    );
}

#[test]
fn child_errors_clear_on_next_advancing_snapshot_for_that_child() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::new();
    let root = Session::default();
    let root_id = harness.root(root.clone());
    let child = viewport_child(&root, "general");
    let child_id = harness.child(root_id, child.clone());

    harness.open_picker(PickerKind::Agents);
    harness.key(Key::Enter);
    harness.update_child(child_id, |child| {
        child
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other(
                "child failed".into(),
            ));
    });
    let with_error = harness.frame();
    assert!(with_error.contains("child failed"), "{with_error}");

    // The next version of the SAME child that no longer reports the error clears it rather
    // than leaving it around indefinitely.
    harness.model.publish_child(child);
    let after_snapshot = harness.frame();
    assert!(!after_snapshot.contains("child failed"), "{after_snapshot}");
}

#[test]
fn agents_sort_by_launch_order_not_uuid() {
    let mut harness = UiHarness::new();
    let root = Session::default();
    let root_id = harness.root(root.clone());
    // Fixed, deliberately-unsorted ids rather than `Uuid::new_v4()`: random
    // ids only caught a uuid-order regression when they happened not to
    // already be sorted, which is a ~23/24 chance with 4 draws — the other
    // ~1/24 of runs the "must not already be UUID-sorted" sanity check below
    // itself failed regardless of the code under test (miso-c3o). These four
    // are fixed and, by construction, never in launch order when sorted by
    // value.
    let ids = [
        uuid::Uuid::from_u128(0x40),
        uuid::Uuid::from_u128(0x10),
        uuid::Uuid::from_u128(0x30),
        uuid::Uuid::from_u128(0x20),
    ];
    let names = ["Agent-D", "Agent-A", "Agent-C", "Agent-B"];
    let mut children = Vec::new();
    for (id, name) in ids.into_iter().zip(names) {
        let mut child = viewport_child(&root, name);
        child.set_id_for_test(id);
        harness.child(root_id, child.clone());
        children.push(child);
    }
    // Sanity: launch order isn't UUID order, so a badge sorted by uuid
    // (instead of launch order) wouldn't coincidentally match either.
    let mut by_uuid = children.clone();
    by_uuid.sort_by_key(Session::id);
    assert_ne!(
        by_uuid.iter().map(Session::id).collect::<Vec<_>>(),
        children.iter().map(Session::id).collect::<Vec<_>>(),
        "test fixture must not already be UUID-sorted"
    );

    harness.open_picker(PickerKind::Agents);
    let rows = harness.picker();
    let positions: Vec<_> = names
        .iter()
        .map(|name| {
            rows.iter()
                .position(|row| row.contains(name))
                .unwrap_or_else(|| panic!("{name} row visible in picker:\n{rows:?}"))
        })
        .collect();
    assert!(
        positions.windows(2).all(|pair| pair[0] < pair[1]),
        "the picker must list agents in launch order, not uuid order:\n{rows:?}"
    );
}

#[test]
fn empty_agents_picker_does_not_open() {
    let mut model = Runtime::new_test(
        RuntimeOpts::test(crate::ui::theme::default_theme()).with_terminal(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        }),
    )
    .unwrap();
    model.publish(Session::default());
    let before = frame_text(&mut model);

    open_picker(&mut model, PickerKind::Agents);

    assert_eq!(
        frame_text(&mut model),
        before,
        "opening the agent picker with no children must be a no-op"
    );
}
