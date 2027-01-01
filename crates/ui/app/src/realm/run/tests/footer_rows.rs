use super::*;
use miso_core::types::{apply_certain_decider, apply_decider};
use miso_core::types::{apply_response_text, apply_start_assistant_turn};

/// The content the Status Bar, Mode Line and Activity Row hold for the stores as they are now.
/// Content built again is a new `Arc`.
type FooterContent = (Arc<Line<'static>>, Arc<Line<'static>>, Arc<str>);

fn footer_content(model: &mut Runtime<FakeTerminal>) -> FooterContent {
    (
        model
            .component_mut::<StatusBar>(Id::StatusBar)
            .unwrap()
            .current_line(80),
        model
            .component_mut::<ModeLine>(Id::ModeLine)
            .unwrap()
            .current_line(),
        model
            .component_mut::<ActivityRow>(Id::ActivityRow)
            .unwrap()
            .current_text(),
    )
}

/// Which of the Status Bar, Mode Line and Activity Row kept the content they held at `before`.
fn footer_kept(before: &FooterContent, now: &FooterContent) -> (bool, bool, bool) {
    (
        Arc::ptr_eq(&before.0, &now.0),
        Arc::ptr_eq(&before.1, &now.1),
        Arc::ptr_eq(&before.2, &now.2),
    )
}

#[test]
fn a_tool_progress_publish_leaves_the_status_and_mode_rows_unchanged() {
    let tool_id = uuid::Uuid::new_v4();
    let mut model = test_model();
    show_verbose(&mut model);
    let mut session = Session::default();
    miso_core::types::apply_model(&mut session, "openai/gpt-6.1-sol".parse().unwrap());
    model.publish(session_with_tool(&session, "shell", tool_id, true));
    let before = frame_text(&mut model);
    let content = footer_content(&mut model);

    model.update_published(|session| {
        session.live_mut().set_tool_progress(
            tool_id,
            miso_core::tool::context::ToolProgress {
                started_at: None,
                text: "progress".into(),
                data: None,
            },
        )
    });
    let after = frame_text(&mut model);
    assert!(
        after.contains("progress"),
        "the progress reached the store: {after}"
    );

    assert_eq!(
        footer_kept(&content, &footer_content(&mut model)),
        (true, true, true)
    );
    assert_eq!(status_text(&model), "  gpt-6.1-sol");
    assert_eq!(
        mode_line_text(&model),
        "  </> code mode (shift+tab to cycle)"
    );
    let last_rows = |frame: &str| {
        frame
            .lines()
            .rev()
            .take(2)
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    assert_eq!(last_rows(&before), last_rows(&after));
}

#[test]
fn a_child_only_publish_does_not_rebuild_the_footer_rows() {
    let mut model = test_model();
    let root = Session::new();
    model.publish(root.clone());
    let child = viewport_child(&root, "general");
    model.publish_child(child.clone());
    frame_text(&mut model);
    let content = footer_content(&mut model);
    let (status, mode_line) = (status_text(&model), mode_line_text(&model));

    let mut updated = child;
    apply_start_assistant_turn(&mut updated).unwrap();
    apply_response_text(&mut updated, "distinctive marker text").unwrap();
    model.publish_child(updated);
    let after = frame_text(&mut model);

    // The Agent Row between them shows the child's latest activity; they do not change.
    assert!(after.contains("distinctive marker text"), "{after}");
    assert_eq!(
        footer_kept(&content, &footer_content(&mut model)),
        (true, true, true)
    );
    assert_eq!(
        (status_text(&model), mode_line_text(&model)),
        (status, mode_line)
    );
}

#[test]
fn each_footer_row_rebuilds_only_for_its_own_change() {
    let clock = FakeClock::new();
    let mut model = Runtime::new_test(
        RuntimeOpts::test(miso_core::config::ThemeName::Default)
            .with_clock(clock.clock())
            .with_terminal(FakeTerminal {
                screen_height: Some(24),
                ..Default::default()
            }),
    )
    .unwrap();
    model.publish(Session::new());
    frame_text(&mut model);
    let base = footer_content(&mut model);

    // A Git Snapshot reaches only the Status Bar.
    model.request_git_probe();
    answer_git(&mut model, Some(git_snapshot(Some("main"), Some((3, 1)))));
    let drawn = frame_text(&mut model);
    assert!(drawn.contains("⎇ main  (+3,-1)"), "{drawn}");
    let after_git = footer_content(&mut model);
    assert_eq!(footer_kept(&base, &after_git), (false, true, true));

    // A new mode reaches only the Mode Line.
    model.update_published(|session| session.live_mut().set_mode("plan"));
    let drawn = frame_text(&mut model);
    assert!(drawn.contains("plan mode"), "{drawn}");
    let after_mode = footer_content(&mut model);
    assert_eq!(footer_kept(&after_git, &after_mode), (true, false, true));

    // A spinner tick reaches only the Activity Row, and only while a spinner shows.
    model.write_turn(TurnSummary::Streaming);
    frame_text(&mut model);
    let streaming = footer_content(&mut model);
    assert_eq!(footer_kept(&after_mode, &streaming), (true, true, false));
    clock.advance(Duration::from_millis(250));
    frame_text(&mut model);
    assert_eq!(
        footer_kept(&streaming, &footer_content(&mut model)),
        (true, true, false)
    );
}

fn agents_picker_shows(model: &mut Runtime<FakeTerminal>, text: &str) -> bool {
    shows(&rendered_picker(model), text)
}

#[test]
fn an_open_agents_picker_refreshes_when_the_root_delivers_a_childs_result() {
    use miso_core::types::RunOutcome;
    let mut model = test_model();
    let root = Session::new();
    model.publish(root.clone());
    let mut child = viewport_child(&root, "Reviewer");
    model.publish_child(child.clone());
    open_picker(&mut model, PickerKind::Agents);
    assert!(agents_picker_shows(&mut model, "running · "));

    // The root ends the child before the child's own settled Session arrives.
    apply_decider(&mut child, |s| {
        s.settle_delegation(RunOutcome::Completed {
            response: "done".into(),
        })
    })
    .unwrap();
    model.update_published(|root| {
        assert!(apply_certain_decider(root, |s| s.import_child_result(&child)));
    });
    model.child_ended(&child);
    tick_picker(&mut model);

    assert!(agents_picker_shows(&mut model, "completed · "));
}

#[test]
fn an_open_agents_picker_empties_when_a_new_session_clears_the_children() {
    let mut model = test_model();
    let root = Session::new();
    model.publish(root.clone());
    model.publish_child(viewport_child(&root, "Reviewer"));
    open_picker(&mut model, PickerKind::Agents);
    assert!(agents_picker_shows(&mut model, "Reviewer"));

    model.publish(Session::new());
    tick_picker(&mut model);

    assert!(!agents_picker_shows(&mut model, "Reviewer"));
}
