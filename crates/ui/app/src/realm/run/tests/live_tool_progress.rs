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
    show_verbose(&mut model);
    model.publish(session_with_tool(&base, "shell", tool_id, true));

    model.update_published(|session| {
        session.live_mut().set_tool_progress(
            tool_id,
            miso_core::tool::context::ToolProgress {
                started_at: None,
                text: "live-output-marker".into(),
                data: None,
            },
        )
    });
    assert!(frame_text(&mut model).contains("live-output-marker"));

    model.update_published(|session| {
        session.live_mut().set_tool_progress(
            tool_id,
            miso_core::tool::context::ToolProgress {
                started_at: None,
                text: "second-marker".into(),
                data: None,
            },
        )
    });
    let frame = frame_text(&mut model);
    assert!(frame.contains("second-marker"), "{frame}");
    assert!(!frame.contains("live-output-marker"), "{frame}");

    settle_published(
        &mut model,
        session_with_tool(&base, "shell", tool_id, false),
        tool_id,
    );
    let frame = frame_text(&mut model);
    assert!(!frame.contains("second-marker"), "{frame}");
}
