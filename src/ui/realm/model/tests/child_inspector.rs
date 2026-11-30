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
    harness.send(UiMsg::OpenPicker(PickerKind::Agents));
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

#[test]
fn the_inspector_follows_a_child_publish_and_ignores_a_root_only_publish() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(24),
        ..Default::default()
    });
    let root = Session::new();
    let root_id = harness.root(root.clone());
    let mut child = viewport_child(&root, "Reviewer");
    child
        .turns_mut_for_test()
        .push(assistant_turn("first words", TurnStatus::Finalized));
    let child_id = harness.child(root_id, child);
    harness.send(UiMsg::OpenPicker(PickerKind::Agents));
    harness.key(Key::Enter);
    assert_eq!(harness.focus(), Some(Id::AgentInspector));
    let before = harness.frame();
    assert!(before.contains("first words") && !before.contains("later words"));

    publish_unrelated_change(&mut harness.model);
    assert_eq!(harness.frame(), before);

    harness.update_child(child_id, |child| {
        child
            .turns_mut_for_test()
            .push(assistant_turn("later words", TurnStatus::Finalized));
    });
    let after = harness.frame();
    assert!(after.contains("first words") && after.contains("later words"));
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
    harness.send(UiMsg::OpenPicker(PickerKind::Agents));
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
fn inspector_end_then_up_moves_exactly_one_line() {
    use tuirealm::event::Key;
    let mut harness = inspector_on_a_long_transcript(12);
    harness.frame();

    harness.key(Key::End);
    let at_end = inspector_body(&harness.frame());
    assert!(
        at_end.iter().any(|row| row.contains("transcript line 30")),
        "End shows the last line: {at_end:?}"
    );

    harness.key(Key::Up);
    let up_one = inspector_body(&harness.frame());
    assert_eq!(up_one[1..], at_end[..at_end.len() - 1]);
    assert_ne!(up_one[0], at_end[0]);
}

#[test]
fn inspector_end_and_up_in_one_wake_still_moves_exactly_one_line() {
    use tuirealm::event::Key;
    let mut harness = inspector_on_a_long_transcript(12);
    harness.frame();
    harness.key(Key::End);
    let at_end = inspector_body(&harness.frame());

    harness.key(Key::Home);
    harness.frame();
    harness.key(Key::End);
    harness.key(Key::Up);
    let up_one = inspector_body(&harness.frame());
    assert_eq!(up_one[1..], at_end[..at_end.len() - 1]);
}

#[test]
fn inspector_end_before_the_first_draw_lands_at_the_bottom() {
    use tuirealm::event::Key;
    let bottom = |harness: &mut UiHarness| {
        inspector_body(&harness.frame())
            .iter()
            .any(|row| row.contains("transcript line 30"))
    };

    // End in the same frame as the Enter that opened the inspector.
    let mut harness = inspector_on_a_long_transcript(12);
    harness.key(Key::End);
    assert!(
        bottom(&mut harness),
        "End before any draw reaches the bottom"
    );

    // End in the same frame as a sibling switch, which starts a fresh view.
    let mut harness = inspector_on_a_long_transcript(12);
    harness.frame();
    harness.key(Key::Right);
    harness.key(Key::End);
    assert!(
        bottom(&mut harness),
        "End after a switch reaches the bottom"
    );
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
fn reopening_the_inspector_starts_at_the_top() {
    use tuirealm::event::Key;
    let mut harness = inspector_on_a_long_transcript(12);
    harness.frame();
    harness.key(Key::End);
    let at_end = inspector_body(&harness.frame());
    assert!(at_end.iter().any(|row| row.contains("transcript line 30")));

    // Closing and reopening the inspector starts at the top, not where it was left.
    harness.key(Key::Esc);
    harness.send(UiMsg::OpenPicker(PickerKind::Agents));
    harness.key(Key::Enter);
    let reopened = inspector_body(&harness.frame());
    assert!(
        reopened.iter().any(|row| row.contains("transcript line 1")),
        "reopened at the top: {reopened:?}"
    );
}

/// The key events in `keys` handled by the focused component before any of their messages is
/// processed, as the events queued within one frame.
fn key_batch(harness: &mut UiHarness, keys: &[tuirealm::event::Key]) {
    let id = *harness.model.app.focus().unwrap();
    let msgs: Vec<_> =
        keys.iter()
            .filter_map(|code| {
                harness.model.app.get_component_mut(&id).unwrap().on(
                    &tuirealm::event::Event::Keyboard(tuirealm::event::KeyEvent {
                        code: *code,
                        modifiers: tuirealm::event::KeyModifiers::NONE,
                    }),
                )
            })
            .collect();
    harness.model.process_realm_messages(msgs);
}

#[test]
fn the_inspector_at_the_end_does_not_follow_a_growing_transcript() {
    use tuirealm::event::Key;
    let mut harness = inspector_on_a_long_transcript(12);
    harness.frame();
    harness.key(Key::End);
    let at_end = inspector_body(&harness.frame());

    let child_id = harness
        .sessions
        .iter()
        .find(|(_, session)| session.delegation().is_some())
        .map(|(id, _)| *id)
        .unwrap();
    harness.update_child(child_id, |child| {
        child
            .turns_mut_for_test()
            .push(assistant_turn("later words", TurnStatus::Finalized));
    });
    assert_eq!(inspector_body(&harness.frame()), at_end);
}

#[test]
fn shrinking_the_terminal_after_end_keeps_the_first_row() {
    use tuirealm::event::Key;
    let mut harness = inspector_on_a_long_transcript(12);
    harness.frame();
    harness.key(Key::End);
    let at_end = inspector_body(&harness.frame());

    harness.model.terminal.as_mut().unwrap().screen_height = Some(8);
    let shrunk = inspector_body(&harness.frame());
    assert_eq!(shrunk[0], at_end[0], "the scroll is a row, not the end");
}

#[test]
fn down_past_the_bottom_then_up_in_one_wake_moves_exactly_one_line() {
    use tuirealm::event::Key;
    let mut harness = inspector_on_a_long_transcript(12);
    harness.frame();
    harness.key(Key::End);
    let at_end = inspector_body(&harness.frame());

    harness.key(Key::Down);
    harness.key(Key::Down);
    harness.key(Key::Up);
    let up_one = inspector_body(&harness.frame());
    assert_eq!(up_one[1..], at_end[..at_end.len() - 1]);
}

/// An inspector open on a 30-line child with a 60-line sibling, so the two extents differ.
fn inspector_with_a_longer_sibling() -> UiHarness {
    let mut harness = inspector_on_a_long_transcript(12);
    let root_id = harness.root.unwrap();
    let root = harness.sessions[&root_id].clone();
    let transcript = (1..=60)
        .map(|line| format!("other line {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut other = viewport_child(&root, "Other");
    other
        .turns_mut_for_test()
        .push(assistant_turn(&transcript, TurnStatus::Finalized));
    harness.child(root_id, other);
    harness.frame();
    harness
}

#[test]
fn end_after_a_sibling_key_in_one_batch_still_reaches_the_bottom() {
    use tuirealm::event::Key;
    let mut harness = inspector_with_a_longer_sibling();

    key_batch(&mut harness, &[Key::Right, Key::End]);
    let body = inspector_body(&harness.frame());
    assert!(
        shows(&body, "other line 60"),
        "End after Right reaches the sibling's bottom: {body:?}"
    );
}

#[test]
fn a_sibling_key_opens_the_sibling_at_its_top_not_the_scroll_of_the_last_child() {
    use tuirealm::event::Key;
    let mut harness = inspector_with_a_longer_sibling();
    harness.key(Key::PageDown);
    harness.key(Key::PageDown);
    let scrolled = inspector_body(&harness.frame());
    assert!(
        shows(&scrolled, "transcript line 17"),
        "paged: {scrolled:?}"
    );

    harness.key(Key::Right);
    let body = inspector_body(&harness.frame());
    assert!(shows(&body, "other line 1"), "sibling at its top: {body:?}");
    assert!(!shows(&body, "other line 17"), "not scrolled: {body:?}");
}

#[test]
fn a_sibling_key_in_the_same_batch_as_paging_opens_the_sibling_at_its_top() {
    use tuirealm::event::Key;
    let mut harness = inspector_with_a_longer_sibling();

    key_batch(&mut harness, &[Key::PageDown, Key::PageDown, Key::Right]);
    let body = inspector_body(&harness.frame());
    assert!(shows(&body, "other line 1"), "sibling at its top: {body:?}");
    assert!(!shows(&body, "other line 17"), "not scrolled: {body:?}");
}

#[test]
fn inspector_scroll_stays_consistent_with_the_drawn_frame_after_a_resize() {
    use tuirealm::event::Key;
    let mut harness = inspector_on_a_long_transcript(12);
    harness.frame();
    harness.key(Key::End);
    harness.frame();

    harness.model.terminal.as_mut().unwrap().screen_height = Some(20);
    let taller = inspector_body(&harness.frame());
    assert!(
        taller.iter().any(|row| row.contains("transcript line 30")),
        "still anchored at the end after growing: {taller:?}"
    );

    harness.key(Key::Up);
    let up_one = inspector_body(&harness.frame());
    assert_eq!(up_one[1..], taller[..taller.len() - 1]);
}

#[test]
fn child_inspector_renders_owned_live_tool_progress() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(24),
        ..Default::default()
    });
    let root = Session::new();
    let root_id = harness.root(root.clone());
    let mut child = viewport_child(&root, "Reviewer");
    let item = uuid::Uuid::new_v4();
    child.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Streaming,
        vec![Item::Tool(
            ToolItem::fixture("shell", "{}", ToolItemStatus::Running, None).with_id(item),
        )],
    ));
    let child_id = harness.child(root_id, child);

    harness.send(UiMsg::OpenPicker(PickerKind::Agents));
    harness.key(Key::Enter);
    assert_eq!(harness.focus(), Some(Id::AgentInspector));

    harness.update_child(child_id, |child| {
        child.live_mut().set_tool_progress(
            item,
            crate::tool::context::ToolProgress {
                text: "child live output".into(),
                data: None,
            },
        );
    });

    // Closing the inspector shows the same live output in the compact
    // viewport block underneath the composer.
    harness.key(Key::Esc);
    let viewport = harness.frame();
    assert!(viewport.contains("child live output"));

    // Reopening the inspector on the same child shows it there too.
    harness.send(UiMsg::OpenPicker(PickerKind::Agents));
    harness.key(Key::Enter);
    let inspector = harness.frame();
    assert!(inspector.contains("child live output"));
    assert!(harness.model.terminal.as_ref().unwrap().inserted.is_empty());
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

    harness.send(UiMsg::OpenPicker(PickerKind::Agents));
    harness.key(Key::Enter);
    assert_eq!(harness.focus(), Some(Id::AgentInspector));
    harness.model.terminal.as_mut().unwrap().width = 20;
    harness.frame();
    harness.key(Key::Esc);
    harness.frame();
    assert_eq!(harness.model.terminal.as_ref().unwrap().inserted, before);
}
