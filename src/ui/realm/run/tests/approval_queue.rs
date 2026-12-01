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
    harness.ctrl_c();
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
fn the_poll_takes_one_event_per_tick_whether_or_not_a_prompt_is_on_screen() {
    assert_eq!(
        Runtime::<RealmTerminal>::POLL_STRATEGY,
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
