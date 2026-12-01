use super::*;

#[test]
fn child_inspector_terminal_siblings_scroll_and_approval_restore_view() {
    use crate::agent::types::{
        AssignmentProvenance, DelegatedAssignment, DelegationMetadata, RunOutcome,
    };
    use tuirealm::event::Key;
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(12),
        ..Default::default()
    });
    let root = Session::new();
    let root_id = harness.root(root.clone());
    // Numbered rather than repeated lines, so scrolling can be observed in
    // the rendered frame instead of by reading the inspector's private
    // `scroll` field: which transcript lines are visible pins down the
    // window, the same way a viewer would judge it.
    let transcript = (1..=30)
        .map(|line| format!("transcript line {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    for (label, outcome) in [
        (
            "Completed child",
            RunOutcome::Completed {
                response: "done".into(),
            },
        ),
        (
            "Recovered child",
            RunOutcome::Interrupted {
                incomplete_response: "partial".into(),
            },
        ),
    ] {
        let mut child = Session::delegated(
            Default::default(),
            DelegationMetadata::new(
                root.id(),
                "spawn".into(),
                "general".into(),
                None,
                DelegatedAssignment {
                    provenance: AssignmentProvenance::DelegatingAssistant,
                    text: "Inspect files".into(),
                },
                label.into(),
            )
            .settled(outcome),
        );
        child
            .turns_mut_for_test()
            .push(assistant_turn(&transcript, TurnStatus::Finalized));
        harness.child(root_id, child);
    }
    for ch in "draft stays".chars() {
        harness.key(Key::Char(ch));
    }
    // The built-in a picker runs: the draft stays.
    harness
        .model
        .submit("/agents".into(), SubmissionSource::Picker);
    let Command::SubmitComposer {
        submission_id: id, ..
    } = harness.commands_rx.try_recv().unwrap()
    else {
        panic!("expected SubmitComposer")
    };
    harness.model.accept_published(
        id,
        crate::agent::protocol::AcceptedSubmission::Builtin(
            crate::agent::protocol::Builtin::OpenPicker(crate::agent::protocol::UiPicker::Agents),
        ),
    );
    assert_eq!(harness.model.composer_text(), "draft stays");

    // Down moves the picker selection off its initial ("Completed child")
    // entry, onto "Recovered child"; Enter opens the inspector on whichever
    // is selected.
    harness.key(Key::Down);
    harness.key(Key::Enter);

    let inspecting_second = harness.frame();
    assert!(inspecting_second.contains("Recovered child"));
    assert!(inspecting_second.contains("Assignment from agent"));
    assert!(inspecting_second.contains("Ctrl-C stop viewed agent"));
    assert!(!inspecting_second.contains("draft stays"));
    assert!(inspecting_second.contains("transcript line 1"));
    assert!(!inspecting_second.contains("transcript line 30"));

    harness.key(Key::PageDown);
    let scrolled = harness.frame();
    assert!(
        !scrolled.contains("Assignment from agent"),
        "PageDown must scroll past the assignment banner:\n{scrolled}"
    );

    harness.key(Key::End);
    let bottom = harness.frame();
    assert!(
        bottom.contains("transcript line 30"),
        "End must scroll to the bottom of the transcript:\n{bottom}"
    );

    harness.key(Key::Home);
    harness.key(Key::Left);
    let inspecting_first = harness.frame();
    assert!(inspecting_first.contains("Completed child"));
    assert!(!inspecting_first.contains("Recovered child"));

    harness.key(Key::Right);
    let back_to_second = harness.frame();
    assert!(back_to_second.contains("Recovered child"));

    harness.waiting(
        root_id,
        vec![simple_call(uuid::Uuid::new_v4(), "Approval test")],
    );
    // The prompt takes the keyboard from the inspector.
    assert_eq!(harness.focus(), Some(Id::Approval));
    harness.model.terminal.as_mut().unwrap().width = 40;
    harness.model.terminal.as_mut().unwrap().screen_height = Some(8);
    // The prompt covers the foot of the inspector at the smaller size; render it once to
    // prove that doesn't panic.
    harness.frame();

    harness.clear_waiting(root_id);
    assert_eq!(harness.focus(), Some(Id::AgentInspector));
    // The inspector must still be showing the sibling selected before the
    // approval interlude, at the new terminal size. (A single word, since at
    // width 40 the label may wrap between words.)
    let after_approval = harness.frame();
    assert!(after_approval.contains("Recovered"));

    harness.key(Key::Char('x'));
    assert_eq!(harness.model.composer_text(), "draft stays");
    harness.key(Key::Esc);
    harness.frame();
    assert_eq!(harness.focus(), Some(Id::Composer));
    assert_eq!(
        harness.model.agent.borrow().select(Session::id),
        Some(root_id)
    );
    // Only the `/agents` submission itself reached the Agent.
    assert!(harness.commands().is_empty());
    assert!(harness.model.terminal.as_ref().unwrap().inserted.is_empty());
}

#[test]
fn child_inspector_root_transition_restores_composer_without_history_leak() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(24),
        ..Default::default()
    });
    let root = Session::new();
    let root_id = harness.root(root.clone());
    let child = viewport_child(&root, "Reviewer");
    harness.child(root_id, child);
    harness.open_picker(PickerKind::Agents);
    harness.key(Key::Enter);
    assert_eq!(harness.focus(), Some(Id::AgentInspector));
    let inspecting = harness.frame();
    assert!(inspecting.contains("Ctrl-C stop viewed agent"));

    // A brand-new root session (a different id, i.e. `/clear`) must force the
    // inspector closed and hand focus back to the composer.
    harness.root(Session::new());
    let after_new_session = harness.frame();
    assert_eq!(harness.focus(), Some(Id::Composer));
    assert!(!after_new_session.contains("Ctrl-C stop viewed agent"));
    assert!(harness.model.terminal.as_ref().unwrap().inserted.is_empty());
}

/// An inspector open on a settled child with a 30-line transcript, in a `height`-row terminal.
fn inspector_on_a_long_transcript(height: u16) -> UiHarness {
    use tuirealm::event::Key;
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(height),
        ..Default::default()
    });
    let root = Session::new();
    let root_id = harness.root(root.clone());
    let transcript = (1..=30)
        .map(|line| format!("transcript line {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut child = viewport_child(&root, "Reviewer");
    child
        .turns_mut_for_test()
        .push(assistant_turn(&transcript, TurnStatus::Finalized));
    harness.child(root_id, child);
    harness.open_picker(PickerKind::Agents);
    harness.key(Key::Enter);
    assert_eq!(harness.focus(), Some(Id::AgentInspector));
    harness
}

/// The inspector's body rows: everything between the title and the footer.
fn inspector_body(frame: &str) -> Vec<String> {
    let rows: Vec<_> = frame.lines().map(str::to_string).collect();
    rows[1..rows.len() - 1].to_vec()
}

#[test]
fn a_wake_with_an_inspector_scroll_and_a_resize_draws_exactly_once() {
    use tuirealm::event::Key;
    let mut harness = inspector_on_a_long_transcript(12);
    harness.frame();
    harness.key(Key::End);
    harness.model.terminal.as_mut().unwrap().screen_height = Some(20);

    let before = harness.model.terminal.as_ref().unwrap().draws;
    let body = inspector_body(&harness.frame());
    assert_eq!(harness.model.terminal.as_ref().unwrap().draws - before, 1);
    assert!(
        body.iter().any(|row| row.contains("transcript line 30")),
        "the one draw is already anchored at the end: {body:?}"
    );
}

#[test]
fn child_inspector_resize_does_not_recommit_existing_root_history() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(24),
        ..Default::default()
    });
    let mut root = Session::new();
    root.turns_mut_for_test().push(assistant_turn(
        "Already committed long root response with many words wrapping after a resize",
        TurnStatus::Finalized,
    ));
    let root_id = harness.root(root.clone());
    let child = viewport_child(&root, "Reviewer");
    harness.child(root_id, child);
    let before = harness.model.terminal.as_ref().unwrap().inserted.clone();

    harness.open_picker(PickerKind::Agents);
    harness.key(Key::Enter);
    assert_eq!(harness.focus(), Some(Id::AgentInspector));
    harness.model.terminal.as_mut().unwrap().width = 20;
    harness.frame();
    harness.key(Key::Esc);
    harness.frame();
    assert_eq!(harness.model.terminal.as_ref().unwrap().inserted, before);
}
