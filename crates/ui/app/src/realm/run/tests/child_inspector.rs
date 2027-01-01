use super::*;
use miso_ui_components::transcript::position::Position;
use miso_ui_store::ui::{inspected, transcript_position};
use miso_ui_views::Transcript;
use tuirealm::component::AppComponent;
use tuirealm::event::{Event, Key, KeyEvent};

/// The frame down to the Composer's top border: the transcript, without the Composer and the
/// footer below.
pub(super) fn above_composer(frame: &str) -> String {
    let border = frame
        .lines()
        .position(|row| row.starts_with("─ "))
        .unwrap_or_else(|| frame.lines().count());
    frame.lines().take(border).collect::<Vec<_>>().join("\n")
}

/// A key in a Subagent's view as the Application routes it: to the Composer, which has the keys,
/// and, for PgUp, PgDn and Enter, to the Transcript, which is subscribed to every event and acts
/// on these. The Composer sees it first, as it does in the Application.
pub(super) fn key_in_view(harness: &mut UiHarness, code: Key) {
    // The window height is known from the frame before it.
    harness.frame();
    harness.key(code);
    if matches!(code, Key::PageUp | Key::PageDown | Key::Enter) {
        let event = Event::Keyboard(KeyEvent::from(code));
        harness
            .model
            .component_mut::<Transcript>(Id::Transcript)
            .unwrap()
            .on(&event);
    }
}

#[test]
fn child_inspector_terminal_rows_scroll_and_approval_restore_view() {
    use miso_core::types::{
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
    // The first child still runs, so it has a row; the second is settled and has one only
    // while it is viewed.
    for (label, outcome) in [
        ("Completed child", None),
        (
            "Recovered child",
            Some(RunOutcome::Interrupted {
                incomplete_response: "partial".into(),
            }),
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
            .with_outcome(outcome),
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
    assert!(
        harness.commands_rx.try_recv().is_err(),
        "the Agents picker opens in the Client without a request"
    );
    super::tick_picker(&mut harness.model);
    assert_eq!(harness.model.composer_text(), "draft stays");

    // Down moves the picker selection off its initial ("Completed child")
    // entry, onto "Recovered child"; Enter opens the inspector on whichever
    // is selected.
    harness.key(Key::Down);
    harness.key(Key::Enter);

    // A finished Subagent's Session is asked for when it is viewed.
    assert!(harness.frame().contains("Loading…"));
    // The view opens at the latest output; PgUp holds it, here at the top.
    let opened = harness.frame();
    assert!(
        above_composer(&opened).contains("transcript line 30"),
        "{opened}"
    );
    // The window is a few rows tall here, so it takes many pages.
    for _ in 0..60 {
        key_in_view(&mut harness, Key::PageUp);
    }
    let inspecting_second = harness.frame();
    assert!(
        inspecting_second.contains("Recovered child"),
        "{inspecting_second}"
    );
    assert!(
        inspecting_second.contains("Assignment from agent"),
        "{inspecting_second}"
    );
    assert!(
        inspecting_second.contains("Message @general"),
        "{inspecting_second}"
    );
    assert!(!inspecting_second.contains("draft stays"));
    assert!(
        !above_composer(&inspecting_second).contains("transcript line 30"),
        "{inspecting_second}"
    );
    // The Composer, the Status Bar, the Mode Line and the viewed child's Agent Row stay under the
    // transcript; the Composer is the child's own, not main's draft (checked above).
    let rows: Vec<_> = inspecting_second.lines().collect();
    let status = rows
        .iter()
        .position(|row| row.contains("deepseek-v4.1-flash"));
    let agent_row = rows.iter().rposition(|row| row.starts_with("● general"));
    let mode_line = rows.iter().position(|row| row.contains("code mode"));
    assert!(
        status.is_some() && status < mode_line && mode_line < agent_row,
        "Status Bar, Mode Line, Agent Row in order:\n{inspecting_second}"
    );
    assert_eq!(
        rows.iter()
            .filter(|row| row.contains("deepseek-v4.1-flash"))
            .count(),
        1
    );

    key_in_view(&mut harness, Key::PageDown);
    let scrolled = harness.frame();
    assert!(
        !scrolled.contains("Assignment from agent"),
        "PageDown must scroll past the assignment banner:\n{scrolled}"
    );

    for _ in 0..20 {
        key_in_view(&mut harness, Key::PageDown);
    }
    let bottom = harness.frame();
    assert!(
        bottom.contains("transcript line 30"),
        "PageDown must scroll to the bottom of the transcript:\n{bottom}"
    );

    harness.key(Key::Left);
    assert!(
        harness.frame().contains("Recovered child"),
        "Left does nothing"
    );
    // Down from the child's empty Composer gives the keys to the list; Up there highlights
    // the previous row and Enter views it.
    harness.key(Key::Down);
    harness.key(Key::Up);
    harness.key(Key::Enter);
    let inspecting_first = harness.frame();
    assert!(inspecting_first.contains("Completed child"));
    assert!(!inspecting_first.contains("Recovered child"));

    // The settled child left its row when the Viewed Agent moved off it, so Down on the last
    // row stays.
    harness.key(Key::Down);
    harness.key(Key::Down);
    harness.key(Key::Enter);
    let still_first = harness.frame();
    assert!(still_first.contains("Completed child"));
    assert!(!still_first.contains("Recovered child"));

    harness.waiting(
        root_id,
        vec![simple_call(uuid::Uuid::new_v4(), "Approval test")],
    );
    // The prompt takes the keyboard from the inspector.
    assert_eq!(harness.focus(), Some(Id::Approval));
    harness.model.terminal.as_mut().unwrap().width = 40;
    // With room, the viewed child's Agent Row stays under the prompt.
    harness.model.terminal.as_mut().unwrap().screen_height = Some(24);
    let roomy = harness.frame();
    assert!(
        roomy.lines().last().unwrap().starts_with("● general"),
        "{roomy}"
    );
    harness.model.terminal.as_mut().unwrap().screen_height = Some(8);
    // At the smaller size the prompt takes a band above the footer, not the footer itself.
    let prompting = harness.frame();
    let rows: Vec<_> = prompting.lines().collect();
    let status = rows
        .iter()
        .position(|row| row.contains("deepseek-v4.1-flash"));
    let prompt = rows.iter().position(|row| row.contains("Approve"));
    assert!(
        prompt.is_some() && prompt < status,
        "the approval shows above the Status Bar:\n{prompting}"
    );
    // The Agent Rows give way to the prompt, which is sized before them.
    assert!(rows.last().unwrap().contains("code mode"), "{prompting}");

    harness.clear_waiting(root_id);
    assert_eq!(harness.focus(), Some(Id::Composer));
    // The inspector must still be showing the row selected before the
    // approval interlude, at the new terminal size. (A single word, since at
    // width 40 the label may wrap between words.)
    let after_approval = harness.frame();
    assert!(after_approval.contains("Completed"));
    assert!(
        after_approval
            .lines()
            .last()
            .unwrap()
            .starts_with("● general"),
        "the row returns:\n{after_approval}"
    );

    // Typing goes to the viewed child's own draft; Esc leaves it there and restores main's.
    harness.key(Key::Char('x'));
    assert_eq!(harness.model.composer_text(), "x");
    harness.key(Key::Esc);
    harness.frame();
    assert_eq!(harness.model.composer_text(), "draft stays");
    assert_eq!(harness.focus(), Some(Id::Composer));
    assert_eq!(
        harness
            .model
            .agent
            .borrow()
            .select(miso_core::types::Excerpt::id),
        Some(root_id)
    );
    // Only the `/agents` submission itself reached the Agent.
    assert!(harness.commands().is_empty());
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
    assert_eq!(harness.focus(), Some(Id::Composer));
    let inspecting = harness.frame();
    assert!(inspecting.contains("Message @Reviewer"));

    // A brand-new root session (a different id, i.e. `/clear`) must force the
    // inspector closed and hand focus back to the composer.
    harness.root(Session::new());
    let after_new_session = harness.frame();
    assert_eq!(harness.focus(), Some(Id::Composer));
    assert!(!after_new_session.contains("Message @Reviewer"));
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
    assert_eq!(harness.focus(), Some(Id::Composer));
    harness
}

/// The inspector's body rows: everything above the Composer.
fn inspector_body(frame: &str) -> Vec<String> {
    above_composer(frame).lines().map(str::to_string).collect()
}

#[test]
fn a_wake_with_an_inspector_scroll_and_a_resize_draws_exactly_once() {
    use tuirealm::event::Key;
    let mut harness = inspector_on_a_long_transcript(12);
    harness.frame();
    for _ in 0..5 {
        key_in_view(&mut harness, Key::PageDown);
    }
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
fn the_frames_tick_follows_a_held_view_that_was_drawn_to_its_end() {
    use tuirealm::event::Key;
    let mut harness = inspector_on_a_long_transcript(12);
    harness.frame();
    key_in_view(&mut harness, Key::PageUp);
    harness.frame();
    // A taller terminal has the held view reach the end.
    harness.model.terminal.as_mut().unwrap().screen_height = Some(60);
    harness.frame();
    harness.tick();

    let child = harness.model.ui.borrow().select(inspected).unwrap();
    let later = (1..=60)
        .map(|line| format!("later line {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    harness.update_child(child, |child| {
        child
            .turns_mut_for_test()
            .push(assistant_turn(&later, TurnStatus::Finalized));
    });

    // The Agent Row quotes the latest line too, so only the transcript counts.
    let frame = harness.frame();
    assert!(above_composer(&frame).contains("later line 60"), "{frame}");
}

#[test]
fn a_new_session_reads_from_its_latest_output() {
    use tuirealm::event::Key;
    let mut harness = inspector_on_a_long_transcript(12);
    harness.frame();
    key_in_view(&mut harness, Key::PageUp);
    let position = |harness: &UiHarness| harness.model.ui.borrow().select(transcript_position);
    assert_ne!(position(&harness), Position::Latest);

    harness.root(Session::new());
    harness.frame();

    assert_eq!(position(&harness), Position::Latest);
}

#[test]
fn child_inspector_resize_leaves_the_root_transcript_as_main_last_drew_it() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(24),
        ..Default::default()
    });
    let mut root = Session::new();
    root.turns_mut_for_test().push(assistant_turn(
        "Already drawn long root response with many words wrapping after a resize",
        TurnStatus::Finalized,
    ));
    let root_id = harness.root(root.clone());
    let child = viewport_child(&root, "Reviewer");
    harness.child(root_id, child);
    let main = harness.frame();

    harness.open_picker(PickerKind::Agents);
    harness.key(Key::Enter);
    assert_eq!(harness.focus(), Some(Id::Composer));
    harness.model.terminal.as_mut().unwrap().width = 20;
    harness.frame();
    harness.key(Key::Esc);
    harness.frame();

    // Main is drawn again from the Session at the new width, so the text wraps to it.
    let back = harness.frame();
    assert_ne!(back, main);
    assert!(back.contains("Already drawn"), "{back}");
    assert!(back.contains("long root"), "{back}");
}

#[test]
fn a_viewed_child_that_finishes_keeps_its_row_until_leaving_and_esc_restores_the_draft() {
    use miso_core::types::{RunOutcome, apply_decider};
    use tuirealm::event::Key;
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(24),
        ..Default::default()
    });
    let root = Session::new();
    let root_id = harness.root(root.clone());
    let child_id = harness.child(root_id, viewport_child(&root, "Reviewer"));
    for ch in "my draft".chars() {
        harness.key(Key::Char(ch));
    }
    harness.inspect_first_agent();
    assert_eq!(harness.focus(), Some(Id::Composer));

    harness.update_child(child_id, |child| {
        apply_decider(child, |s| {
            s.settle_delegation(RunOutcome::Completed {
                response: "done".into(),
            })
        })
        .unwrap();
    });
    let finished = harness.frame();
    assert!(
        finished
            .lines()
            .any(|row| row.starts_with("● Reviewer") && row.contains("completed")),
        "the Viewed Agent keeps its row after finishing:\n{finished}"
    );

    harness.key(Key::Esc);
    let left = harness.frame();
    assert_eq!(harness.focus(), Some(Id::Composer));
    assert_eq!(harness.model.composer_text(), "my draft");
    assert!(
        !left.contains("Reviewing Authentication"),
        "the finished child's row is gone once left:\n{left}"
    );
}
