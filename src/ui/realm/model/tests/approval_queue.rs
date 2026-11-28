use super::*;

#[test]
fn attributed_approvals_queue_route_and_restore_focus() {
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    let item = uuid::Uuid::new_v4();
    let other_item = uuid::Uuid::new_v4();
    let first = harness.waiting_child(vec![simple_call(item, "test")]);
    let second = harness.waiting_child(vec![simple_call(other_item, "test")]);

    let frame = harness.frame();
    assert!(frame.contains("Approve · Reviewing"), "{frame}");

    harness.decide(Decision::Approve { note: None });
    assert_eq!(
        harness.commands(),
        vec![Command::SessionCommand {
            session_id: first,
            command: Box::new(Command::ToolApproval {
                tool_item_id: item,
                decision: Decision::Approve { note: None },
            })
        }]
    );
    // The decision takes effect on its own: there is no confirm step. The first session keeps
    // its place at the head while its decision is on its way, so the next owner waits.
    let frame = harness.frame();
    assert!(frame.contains("1 of 2"), "{frame}");
    harness.clear_waiting(first);
    let frame = harness.frame();
    assert!(frame.contains("Approve · Reviewing"), "{frame}");
    assert!(!frame.contains("1 of"), "{frame}");

    // Esc/Ctrl-C on a queued child's approval denies its waiting calls rather
    // than cancelling the child outright.
    harness.send(UiMsg::Interrupt(InterruptSource::CtrlC));
    assert_eq!(
        harness.commands(),
        vec![Command::SessionCommand {
            session_id: second,
            command: Box::new(Command::ToolApproval {
                tool_item_id: other_item,
                decision: Decision::Deny { note: None },
            })
        }]
    );
    harness.clear_waiting(second);
    assert_eq!(harness.focus(), Some(Id::Composer));
}

#[test]
fn interrupt_on_child_approval_while_viewing_root_denies_all_without_cancelling() {
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    let first = uuid::Uuid::new_v4();
    let second = uuid::Uuid::new_v4();
    let child = harness.waiting_child(vec![
        simple_call(first, "first"),
        simple_call(second, "second"),
    ]);
    let displaying_child = harness.frame();
    assert!(
        displaying_child.contains("Approve · Reviewing"),
        "{displaying_child}"
    );

    // Ctrl-C and Esc both dispatch UiMsg::Interrupt (approval.rs); the source is irrelevant here.
    harness.send(UiMsg::Interrupt(InterruptSource::CtrlC));

    let commands = harness.commands();
    assert_eq!(
        commands.len(),
        2,
        "no Cancel or extra command sent: {commands:?}"
    );
    let mut denied = [false; 2];
    for command in commands {
        match command {
            Command::SessionCommand {
                session_id,
                command,
            } => {
                assert_eq!(
                    session_id, child,
                    "denial must target the child, not cancel it"
                );
                match *command {
                    Command::ToolApproval {
                        tool_item_id,
                        decision,
                    } => {
                        assert_eq!(decision, Decision::Deny { note: None });
                        if tool_item_id == first {
                            denied[0] = true;
                        } else if tool_item_id == second {
                            denied[1] = true;
                        } else {
                            panic!("unexpected tool_item_id");
                        }
                    }
                    other => panic!("expected a denial, got {other:?}"),
                }
            }
            other => panic!("expected a scoped denial, got {other:?}"),
        }
    }
    assert_eq!(denied, [true, true]);
    // Both denials are in flight: the prompt waits for the child's snapshot to reflect them
    // and is not cleared as it would be on Cancel.
    harness.clear_waiting(child);
    assert!(!harness.frame().contains("Tool approval"));
}

#[test]
fn a_child_error_offers_the_rejected_decision_again() {
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    let item = uuid::Uuid::new_v4();
    let child = harness.waiting_child(vec![simple_call(item, "child call")]);

    // The decision is sent, so the call shows as sent until a snapshot reflects it.
    harness.decide(Decision::Approve { note: None });
    assert_eq!(harness.commands().len(), 1);
    assert!(harness.frame().contains("Sent; waiting for the agent"));

    // The child rejects it (for example it could not save): the call still waits, so it returns.
    harness.update_child(child, |session| {
        let session_id = session.id();
        session.live_mut().fail_prompt(
            crate::agent::types::PromptKey {
                session_id,
                tool_item_id: item,
            },
            PromptFailure::Decision(crate::agent::protocol::DecisionRejection::NotWaiting),
        );
    });
    let offered_again = harness.frame();
    assert!(offered_again.contains("Approve"), "{offered_again}");
    assert!(offered_again.contains("child call"), "{offered_again}");
    assert!(!offered_again.contains("Sent; waiting"), "{offered_again}");
}

#[test]
fn a_root_rejection_offers_the_call_again() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    let item = uuid::Uuid::new_v4();
    harness.waiting(root, vec![simple_call(item, "root call")]);
    harness.decide(Decision::Approve { note: None });
    assert_eq!(harness.commands().len(), 1);
    assert!(harness.frame().contains("Sent; waiting"));

    harness.reject(root, item, DecisionRejection::NotWaiting);

    let frame = harness.frame();
    assert!(frame.contains("root call"), "{frame}");
    assert!(!frame.contains("Sent; waiting"), "{frame}");
}

#[test]
fn a_rejected_decision_reopens_the_prompt_exactly_once_across_many_frames() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    let item = uuid::Uuid::new_v4();
    harness.waiting(root, vec![simple_call(item, "root call")]);
    harness.decide(Decision::Approve { note: None });
    harness.commands();
    harness.reject(root, item, DecisionRejection::NotWaiting);
    assert!(!harness.frame().contains("Sent; waiting"));

    // The user decides again; the old entry is still published, but it is not applied again.
    harness.decide(Decision::Approve { note: None });
    assert_eq!(harness.commands().len(), 1);
    for _ in 0..5 {
        publish_unrelated_change(&mut harness.model);
        let frame = harness.frame();
        assert!(frame.contains("Sent; waiting"), "{frame}");
    }

    // A second rejection is a new entry and reopens the prompt once more.
    harness.reject(root, item, DecisionRejection::NotWaiting);
    assert!(!harness.frame().contains("Sent; waiting"));
}

#[test]
fn a_childs_refused_decision_reopens_its_prompt() {
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    let item = uuid::Uuid::new_v4();
    let child = harness.waiting_child(vec![simple_call(item, "child call")]);
    harness.decide(Decision::Approve { note: None });
    harness.commands();
    assert!(harness.frame().contains("Sent; waiting for the agent"));

    // The root could not deliver it: its refusal is published under the child's session id.
    harness.reject(child, item, DecisionRejection::NotWaiting);

    let frame = harness.frame();
    assert!(frame.contains("child call"), "{frame}");
    assert!(!frame.contains("Sent; waiting"), "{frame}");
}

#[test]
fn root_approval_queues_behind_a_displayed_child_without_misrouting() {
    let mut harness = UiHarness::new();
    let root_id = harness.root(Session::default());
    let child_item = uuid::Uuid::new_v4();
    let root_item = uuid::Uuid::new_v4();
    let child = harness.waiting_child(vec![simple_call(child_item, "child call")]);
    let displaying_child = harness.frame();
    assert!(
        displaying_child.contains("Approve · Reviewing"),
        "{displaying_child}"
    );

    // The root's own call starts waiting while the child's prompt is displayed.
    harness.waiting(root_id, vec![simple_call(root_item, "root call")]);

    // The child's prompt must still be the one displayed and targeted: the
    // root's arrival must not silently retarget decisions to the child, nor
    // overwrite the display while still routing to the child's session.
    let still_displaying_child = harness.frame();
    assert!(
        still_displaying_child.contains("Approve · Reviewing"),
        "{still_displaying_child}"
    );
    assert!(still_displaying_child.contains("child call"));
    assert!(!still_displaying_child.contains("root call"));

    harness.decide(Decision::Approve { note: None });
    assert_eq!(
        harness.commands(),
        vec![Command::SessionCommand {
            session_id: child,
            command: Box::new(Command::ToolApproval {
                tool_item_id: child_item,
                decision: Decision::Approve { note: None },
            })
        }]
    );

    // Once the child's call is decided, the root's queued prompt becomes current.
    harness.clear_waiting(child);
    let displaying_root = harness.frame();
    assert!(
        displaying_root.contains("Approve") && !displaying_root.contains("Approve ·"),
        "{displaying_root}"
    );
    assert!(displaying_root.contains("root call"), "{displaying_root}");
}

/// A frame is drawn so the selected call is on screen, which is when the surface accepts a
/// decision key.
#[test]
fn two_keys_handled_in_one_batch_decide_only_one_call() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    harness.waiting(
        root,
        vec![
            simple_call(uuid::Uuid::new_v4(), "first root call"),
            simple_call(uuid::Uuid::new_v4(), "second root call"),
        ],
    );
    harness.waiting_child(vec![simple_call(uuid::Uuid::new_v4(), "child call")]);
    let shown = harness.frame();
    assert!(shown.contains("Approve"), "{shown}");

    // Two keystrokes queued in the same tick are handled before the next frame: the second
    // must not reach a call that was never drawn, whoever owns it.
    harness.key(tuirealm::event::Key::Enter);
    harness.key(tuirealm::event::Key::Enter);

    let sent = harness.commands();
    assert_eq!(sent.len(), 1, "{sent:?}");
}

#[test]
fn a_second_enter_a_frame_after_the_first_decides_nothing_until_the_dwell_passes() {
    use std::time::Duration;
    let clock = FakeClock::new();
    let mut harness = UiHarness::with_clock(clock.clock());
    harness.model.set_prompt_dwell(Duration::from_millis(300));
    let root = harness.root(Session::default());
    let (first, second) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    harness.waiting(
        root,
        vec![
            simple_call(first, "first root call"),
            simple_call(second, "second root call"),
        ],
    );
    harness.frame();
    clock.advance(Duration::from_millis(300));

    harness.key(tuirealm::event::Key::Enter);
    assert_eq!(harness.commands().len(), 1);

    // The real loop draws between events, so the second call is on screen for one frame...
    harness.frame();
    clock.advance(Duration::from_millis(16));
    // ...which is not long enough to have read it.
    harness.key(tuirealm::event::Key::Enter);
    assert_eq!(harness.commands(), vec![]);

    clock.advance(Duration::from_millis(300));
    harness.key(tuirealm::event::Key::Enter);
    let sent = harness.commands();
    assert_eq!(sent.len(), 1, "{sent:?}");
}

#[test]
fn the_poll_takes_one_event_per_tick_whether_or_not_a_prompt_is_on_screen() {
    assert_eq!(
        Model::<RealmTerminal>::POLL_STRATEGY,
        PollStrategy::BlockCollectUpTo(1)
    );
}

#[test]
fn an_inspector_whose_child_is_gone_derives_to_the_root() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::new());
    let child = harness.child(root, viewport_child(&Session::new(), "Reviewer"));
    harness.inspect_first_agent();
    assert_eq!(harness.focus(), Some(Id::AgentInspector));
    assert_eq!(
        harness.model.screen().base,
        crate::ui::store::screen::Base::Inspector(child)
    );

    // The root no longer lists the child.
    harness
        .model
        .update_published(|session| session.live_mut().reset_for_new_session());

    assert_eq!(
        harness.model.screen().base,
        crate::ui::store::screen::Base::Root
    );
    assert_eq!(harness.focus(), Some(Id::Composer));
    assert!(
        !harness.frame().contains("Ctrl-C stop viewed agent"),
        "the inspector is not drawn"
    );
}

#[test]
fn a_question_declined_after_the_agent_is_gone_hides_the_queue_so_ctrl_c_reaches_exit() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    harness.waiting(root, vec![asked_item(uuid::Uuid::new_v4())]);
    harness.waiting_child(vec![simple_call(uuid::Uuid::new_v4(), "test")]);
    assert!(harness.frame().contains("── Question "));

    harness.model.disconnect_agent();
    harness.frame();
    harness.key(tuirealm::event::Key::Esc);

    // The child's approval behind the question must not take the keys.
    let frame = harness.frame();
    assert!(!frame.contains("Approve"), "{frame}");
    assert_eq!(harness.focus(), Some(Id::Composer));
    harness.send(UiMsg::Interrupt(InterruptSource::CtrlC));
    harness.send(UiMsg::Interrupt(InterruptSource::CtrlC));
    assert!(harness.model.quit());
}
