use super::*;

/// Publishes `settled` the way the Agent does: same Session, progress pruned.
fn settle_published(model: &mut Runtime<FakeTerminal>, settled: Session, tool_id: uuid::Uuid) {
    model.update_published(|session| {
        let live = session.live().clone();
        *session = settled;
        *session.live_mut() = live;
        session.live_mut().prune_tool_progress(tool_id);
    });
}

#[test]
fn live_shell_output_renders_while_the_tool_is_running_and_disappears_when_it_settles() {
    let tool_id = uuid::Uuid::new_v4();
    let base = Session::default();
    let mut model = test_model();
    model.publish(session_with_tool(&base, "shell", tool_id, true));

    model.update_published(|session| {
        session.live_mut().set_tool_progress(
            tool_id,
            crate::tool::context::ToolProgress {
                text: "live-output-marker".into(),
                data: None,
            },
        )
    });
    assert!(live_text(&mut model).contains("live-output-marker"));

    model.update_published(|session| {
        session.live_mut().set_tool_progress(
            tool_id,
            crate::tool::context::ToolProgress {
                text: "second-marker".into(),
                data: None,
            },
        )
    });
    let frame = live_text(&mut model);
    assert!(frame.contains("second-marker"), "{frame}");
    assert!(!frame.contains("live-output-marker"), "{frame}");

    settle_published(
        &mut model,
        session_with_tool(&base, "shell", tool_id, false),
        tool_id,
    );
    let frame = live_text(&mut model);
    assert!(!frame.contains("second-marker"), "{frame}");
}

#[test]
fn progress_left_in_the_live_state_is_not_shown_for_a_settled_tool() {
    let tool_id = uuid::Uuid::new_v4();
    let base = Session::default();
    let mut model = test_model();
    model.publish(session_with_tool(&base, "shell", tool_id, true));
    model.update_published(|session| {
        session.live_mut().set_tool_progress(
            tool_id,
            crate::tool::context::ToolProgress {
                text: "stale-marker".into(),
                data: None,
            },
        )
    });
    let settled = session_with_tool(&base, "shell", tool_id, false);
    model.update_published(|session| {
        let live = session.live().clone();
        *session = settled;
        *session.live_mut() = live;
    });

    assert!(!live_text(&mut model).contains("stale-marker"));
}

#[test]
fn generic_progress_renders_its_text_while_running() {
    let tool_id = uuid::Uuid::new_v4();
    let base = Session::default();
    let mut model = test_model();
    model.publish(session_with_tool(&base, "remote_action", tool_id, true));
    model.update_published(|session| {
        session.live_mut().set_tool_progress(
            tool_id,
            crate::tool::context::ToolProgress {
                text: "generic-marker".into(),
                data: Some(Box::new(serde_json::json!({"chunks": []}))),
            },
        )
    });

    assert!(live_text(&mut model).contains("generic-marker"));
}
