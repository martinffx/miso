use super::*;

#[test]
fn a_second_esc_on_a_child_prompt_sends_no_command_and_does_not_cancel_the_root_turn() {
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    let item = uuid::Uuid::new_v4();
    let child = harness.waiting_child(vec![simple_call(item, "child call")]);
    // The root's turn is in flight; listing the child does not change that.
    harness.model.write_turn(TurnSummary::Streaming);
    harness.frame();

    harness.send(UiMsg::Interrupt(InterruptSource::Esc));
    assert_eq!(
        harness.commands(),
        vec![Command::SessionCommand {
            session_id: child,
            command: Box::new(Command::ToolApproval {
                tool_item_id: item,
                decision: Decision::Deny { note: None },
            })
        }]
    );

    // The denial is still on its way: nothing is sent again, and the root's turn is left alone.
    harness.send(UiMsg::Interrupt(InterruptSource::Esc));
    assert_eq!(harness.commands(), vec![]);
    assert_eq!(harness.model.turn_summary(), TurnSummary::Streaming);
}

#[test]
fn a_rejection_reopens_only_its_own_session_and_call() {
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    let (first_item, second_item) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    let first = harness.waiting_child(vec![simple_call(first_item, "first child call")]);
    let second = harness.waiting_child(vec![simple_call(second_item, "second child call")]);

    harness.send(UiMsg::Decide(first_item, Decision::Approve { note: None }));
    harness.commands();
    assert!(harness.frame().contains("Sent; waiting"));

    // A rejection for the other session's call changes nothing for the first.
    harness.reject(second, second_item, DecisionRejection::NotWaiting);
    let frame = harness.frame();
    assert!(frame.contains("Sent; waiting"), "{frame}");
    assert!(!frame.contains("second child call"), "{frame}");

    // Its own rejection brings back the first call, and only that one.
    harness.reject(first, first_item, DecisionRejection::NotWaiting);
    let frame = harness.frame();
    assert!(frame.contains("first child call"), "{frame}");
    assert!(!frame.contains("Sent; waiting"), "{frame}");
    assert!(!frame.contains("second child call"), "{frame}");
}

#[test]
fn a_plain_error_leaves_a_sent_decision_sent() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    let item = uuid::Uuid::new_v4();
    harness.waiting(root, vec![simple_call(item, "root call")]);
    harness.send(UiMsg::Decide(item, Decision::Approve { note: None }));
    harness.commands();

    harness.model.update_published(|session| {
        session
            .live_mut()
            .set_error(crate::agent::protocol::AgentError::Other("boom".into()))
    });
    assert!(harness.frame().contains("Sent; waiting for the agent"));
}

#[test]
fn a_snapshot_that_does_not_change_the_head_keeps_the_scroll() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    let command = (0..200)
        .map(|line| format!("echo marker-{line}"))
        .collect::<Vec<_>>()
        .join("\n");
    let item = uuid::Uuid::new_v4();
    let call = awaiting_item(
        item,
        "long call",
        serde_json::json!({"command": command}),
        None,
    );
    harness.waiting(root, vec![call.clone()]);
    let top = harness.frame();
    for _ in 0..2 {
        harness.key_with_modifiers(
            tuirealm::event::Key::Down,
            tuirealm::event::KeyModifiers::CONTROL,
        );
    }
    let scrolled = harness.frame();
    assert_ne!(scrolled, top, "Ctrl-Down did not scroll:\n{scrolled}");

    // The same prompt arrives again in a fresh snapshot.
    harness.waiting(root, vec![call]);
    assert_eq!(harness.frame(), scrolled);
}

#[test]
fn a_rejected_decision_on_a_decided_call_tells_the_user() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    let item = uuid::Uuid::new_v4();
    harness.waiting(root, vec![simple_call(item, "root call")]);

    harness.reject(root, item, DecisionRejection::AlreadyDecided);

    let frame = harness.frame();
    assert!(frame.contains("already decided"), "{frame}");
}

#[test]
fn a_new_session_forgets_sent_decisions_and_the_queue_order() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    let item = uuid::Uuid::new_v4();
    harness.waiting(root, vec![simple_call(item, "old call")]);
    harness.send(UiMsg::Decide(item, Decision::Approve { note: None }));
    harness.commands();

    // /clear: a different root session. The same call id waiting there is not hidden by the
    // decision sent for the old one.
    let fresh = harness.root(Session::default());
    assert_ne!(fresh, root);
    harness.waiting(fresh, vec![simple_call(item, "new call")]);
    let frame = harness.frame();
    assert!(frame.contains("new call"), "{frame}");
}

#[test]
fn a_prompt_over_an_empty_composer_takes_focus_and_enter_commits_once() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    let item = uuid::Uuid::new_v4();
    harness.waiting(root, vec![simple_call(item, "root call")]);
    assert_eq!(harness.focus(), Some(Id::Approval));
    harness.frame();

    harness.key(tuirealm::event::Key::Enter);
    harness.key(tuirealm::event::Key::Enter);

    // Option 1 is the highlighted one, and a repeated Enter before the next frame decides
    // nothing more.
    assert_eq!(
        harness.commands(),
        vec![Command::SessionCommand {
            session_id: root,
            command: Box::new(Command::ToolApproval {
                tool_item_id: item,
                decision: Decision::Approve { note: None },
            })
        }]
    );
}

#[test]
fn approving_through_the_panel_starts_the_call() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    let item = uuid::Uuid::new_v4();
    harness.waiting(root, vec![simple_call(item, "root call")]);
    harness.frame();

    harness.key(tuirealm::event::Key::Enter);
    assert_eq!(harness.commands().len(), 1);
    assert!(harness.frame().contains("Sent; waiting"));

    // The agent starts the call, so the next snapshot shows it running and nothing waits.
    let running =
        Item::Tool(ToolItem::fixture("shell", "{}", ToolItemStatus::Running, None).with_id(item));
    let snapshot = session_awaiting(harness.bases[&root].clone(), vec![running]);
    harness.model.publish(snapshot);
    let frame = harness.frame();
    assert!(!frame.contains("Approve"), "{frame}");
    assert_eq!(harness.focus(), Some(Id::Composer));
}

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
fn keys_answer_a_prompt_over_a_draft_and_the_draft_is_still_there_after() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    harness.key(Key::Char('h'));
    harness.key(Key::Char('i'));
    let call = uuid::Uuid::new_v4();
    harness.waiting(root, vec![simple_call(call, "late call")]);
    harness.frame();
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
    harness.clear_waiting(root);
    let frame = harness.frame();
    assert!(frame.contains("> hi"), "{frame}");
    assert_eq!(harness.model.composer_text(), "hi");
}

#[test]
fn esc_on_a_child_prompt_over_a_draft_denies_its_call_and_keeps_the_draft() {
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    harness.key(tuirealm::event::Key::Char('x'));
    let child = harness.waiting_child(vec![simple_call(uuid::Uuid::new_v4(), "child call")]);
    assert_eq!(harness.focus(), Some(Id::Approval));
    assert!(harness.frame().contains("child call"));

    harness.key(tuirealm::event::Key::Esc);

    let commands = harness.commands();
    assert!(
        matches!(
            commands.as_slice(),
            [Command::SessionCommand { session_id, command }]
                if *session_id == child
                    && matches!(**command, Command::ToolApproval { decision: Decision::Deny { .. }, .. })
        ),
        "{commands:?}"
    );
    assert_eq!(harness.model.composer_text(), "x");
}

#[test]
fn esc_on_a_root_prompt_over_a_draft_cancels_the_turn_and_keeps_the_draft() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    harness.model.write_turn(TurnSummary::AwaitingToolResponse);
    harness.key(tuirealm::event::Key::Char('x'));
    harness.waiting(root, vec![simple_call(uuid::Uuid::new_v4(), "root call")]);
    assert_eq!(harness.focus(), Some(Id::Approval));
    harness.frame();

    harness.key(tuirealm::event::Key::Esc);

    assert_eq!(
        harness.commands(),
        vec![Command::SessionCommand {
            session_id: root,
            command: Box::new(Command::Cancel),
        }]
    );
    assert_eq!(harness.model.composer_text(), "x");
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
