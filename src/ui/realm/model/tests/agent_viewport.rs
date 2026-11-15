use super::*;

#[test]
fn root_approval_interrupt_sends_session_scoped_cancel() {
    let mut harness = UiHarness::new();
    let root = harness.root(Session::default());
    harness.waiting(root, vec![simple_call(uuid::Uuid::new_v4(), "root call")]);
    harness.frame();

    harness.send(UiMsg::Interrupt(InterruptSource::CtrlC));

    // An interrupt on the root's own approval cancels the root session,
    // routed through `SessionCommand` like every other approval command,
    // rather than a bare `Command::Cancel`.
    assert_eq!(
        harness.commands(),
        vec![Command::SessionCommand {
            session_id: root,
            command: Box::new(Command::Cancel),
        }]
    );
}

#[test]
fn tool_progress_refreshes_the_childs_viewport_block() {
    let mut harness = UiHarness::new();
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

    let before = harness.frame();
    assert!(!before.contains("progress marker"));

    harness.update_child(child_id, |child| {
        child.live_mut().set_tool_progress(
            item,
            crate::tool::context::ToolProgress {
                text: "progress marker".into(),
                data: None,
            },
        );
    });

    let after = harness.frame();
    assert!(
        after.contains("progress marker"),
        "ToolProgress must refresh the child's rendered viewport block:\n{after}"
    );
}

#[test]
fn viewport_orders_children_by_launch_not_picker_state() {
    let mut harness = UiHarness::new();
    let root = Session::new();
    let root_id = harness.root(root.clone());
    let mut launched = Vec::new();
    for definition in ["Zed", "Mike", "Alpha"] {
        let child = viewport_child(&root, definition);
        harness.child(root_id, child);
        launched.push(definition);
    }
    // Sanity: launch order isn't already alphabetical, so a badge sorted by
    // name (or by UUID) wouldn't coincidentally match launch order either.
    let mut alphabetical = launched.clone();
    alphabetical.sort_unstable();
    assert_ne!(
        alphabetical, launched,
        "test fixture must not already be alphabetically ordered"
    );

    let frame = harness.frame();
    let positions: Vec<_> = launched
        .iter()
        .map(|definition| {
            frame
                .find(definition)
                .unwrap_or_else(|| panic!("{definition} badge visible in viewport"))
        })
        .collect();
    assert!(
        positions.windows(2).all(|pair| pair[0] < pair[1]),
        "viewport must list children in launch order:\n{frame}"
    );
}

#[test]
fn a_later_owner_waits_behind_the_first_and_advances_when_it_clears() {
    let mut harness = UiHarness::new();
    harness.root(Session::default());
    let first = harness.waiting_child(vec![simple_call(uuid::Uuid::new_v4(), "first")]);
    harness.waiting_child(vec![simple_call(uuid::Uuid::new_v4(), "second")]);

    // The first owner to have something waiting stays in front.
    let frame = harness.frame();
    assert!(frame.contains("first"), "{frame}");
    assert!(!frame.contains("second"), "{frame}");

    // Once its calls are decided, the next owner's prompt is shown.
    harness.clear_waiting(first);
    let frame = harness.frame();
    assert!(frame.contains("second"), "{frame}");
}

#[test]
fn an_approval_prompt_surfaces_from_the_first_root_snapshot() {
    let mut harness = UiHarness::new();
    let root = Session::default();
    harness.root(root.clone());
    harness.waiting(
        root.id(),
        vec![simple_call(uuid::Uuid::new_v4(), "early call")],
    );

    assert_eq!(harness.focus(), Some(Id::Approval));
    let frame = harness.frame();
    assert!(
        frame.contains("early call") && frame.contains("1. Run once"),
        "a waiting call must surface:\n{frame}"
    );
}
