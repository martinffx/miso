use super::*;
use crate::agent::types::apply_decider;
use crate::agent::types::{apply_response_text, apply_start_assistant_turn};

#[test]
fn a_draw_after_an_applied_publish_shows_the_new_checklist_with_a_matching_layout() {
    let mut model = todo_model();
    model.publish(Session::default());
    model.draw();
    model.update_published(|session| *session = todo_session(3));

    let rows = rendered_todos(&mut model);

    assert!(
        rows.iter().any(|row| row.contains("Task 00")),
        "the layout leaves room for the new checklist, and it is drawn: {rows:?}"
    );
}

#[test]
fn a_publish_is_applied_by_the_frame_that_draws_so_layout_and_rows_show_the_new_checklist() {
    let mut model = todo_model();
    model.publish(todo_session(3));
    let before = rendered_todos(&mut model);
    assert!(before.iter().any(|row| row.contains("Task 00")));

    // The Agent publishes again; the UI has not observed it until the next frame.
    model.update_published_unsynced(|session| {
        apply_decider(session, |s| {
            s.replace_todos(vec![crate::agent::todo::TodoItem {
                content: "Unapplied".into(),
                status: crate::agent::todo::TodoStatus::Todo,
            }])
        })
        .unwrap();
    });
    assert_eq!(
        model.agent.borrow().select(|session| session.todos().len()),
        Some(3),
        "the pinned root is the one the last frame observed"
    );

    let after = rendered_todos(&mut model);
    assert_ne!(after, before);
    assert!(after.iter().any(|row| row.contains("Unapplied")));
}

#[test]
fn todo_identical_replacement_resets_scroll_once() {
    let mut model = todo_model();
    let mut session = todo_session(20);
    model.publish(session.clone());
    toggle_todos(&mut model);
    let top_of_full = rendered_todos(&mut model);
    page_todos(&mut model, true);
    let scrolled = rendered_todos(&mut model);
    assert_ne!(
        scrolled, top_of_full,
        "PageDown must move away from the top"
    );

    let (id, snapshot) = start_identical_todo_replacement(&mut session);
    model.publish(session.clone());
    assert_eq!(
        rendered_todos(&mut model),
        scrolled,
        "a snapshot while the todo tool is still running must not reset scroll"
    );

    settle_todo_replacement(&mut session, id, snapshot);
    model.publish(session.clone());
    assert_eq!(
        rendered_todos(&mut model),
        top_of_full,
        "settling the (even identical) todo replacement must reset scroll once, while staying expanded"
    );

    page_todos(&mut model, true);
    let scrolled_again = rendered_todos(&mut model);
    apply_response_text(&mut session, "continuation").unwrap();
    model.publish(session);
    assert_eq!(
        rendered_todos(&mut model),
        scrolled_again,
        "an ordinary continuation update must not reset scroll"
    );
}

/// Starts a todo-tool call whose snapshot equals the current todos: an identical replacement.
fn start_identical_todo_replacement(
    session: &mut Session,
) -> (crate::agent::types::ItemId, serde_json::Value) {
    apply_start_assistant_turn(session).unwrap();
    let snapshot = serde_json::json!({"todos": session.todos()});
    let id = apply_decider(session, |s| {
        s.append_provider_tool_call("p", "c", "todo", snapshot.to_string())
    })
    .unwrap();
    apply_decider(session, |s| {
        s.prepare_provider_tool(
            id,
            crate::tool::GateRequest::new(serde_json::json!({"todos": []})),
        )
    })
    .unwrap();
    apply_decider(session, |s| s.start_provider_tool_item(id)).unwrap();
    (id, snapshot)
}

fn settle_todo_replacement(
    session: &mut Session,
    id: crate::agent::types::ItemId,
    snapshot: serde_json::Value,
) {
    apply_decider(session, |s| {
        s.settle_provider_tool(
            id,
            crate::tool::ToolResult::from_execution(
                Ok(crate::tool::ToolOutput {
                    text: "Checklist updated.".into(),
                    data: Some(Box::new(snapshot)),
                    ..Default::default()
                }),
                true,
            ),
        )
    })
    .unwrap();
}

/// Settles a todo-tool call whose snapshot equals the current todos: an identical replacement.
fn settle_identical_todo_replacement(session: &mut Session) {
    let (id, snapshot) = start_identical_todo_replacement(session);
    settle_todo_replacement(session, id, snapshot);
}

/// A model with an expanded checklist paged to the end, then a terminal grown tall enough to
/// show every todo, not yet drawn. Returns the model, the rows at the top and the rows paged
/// to the end.
fn model_with_a_paged_checklist_in_a_taller_terminal()
-> (Runtime<FakeTerminal>, Vec<String>, Vec<String>) {
    let mut model = todo_model();
    model.publish(todo_session(6));
    toggle_todos(&mut model);
    let top = rendered_todos(&mut model);
    for _ in 0..20 {
        page_todos(&mut model, true);
        model.draw();
    }
    let bottom = rendered_todos(&mut model);
    assert_ne!(bottom, top);
    model.terminal.as_mut().unwrap().screen_height = Some(100);
    (model, top, bottom)
}

#[test]
fn a_draw_clamps_the_checklist_scroll_itself_so_a_resize_back_does_not_drift() {
    let (mut model, top, bottom) = model_with_a_paged_checklist_in_a_taller_terminal();

    // One draw in the taller terminal shows every todo from the top, and drawing again changes
    // nothing.
    model.read_terminal_size();
    model.prepare_frame();
    model.view().unwrap();
    let first = row_strings_of_todos(&mut model);
    model.view().unwrap();
    assert_eq!(
        row_strings_of_todos(&mut model),
        first,
        "drawing twice shows the same rows"
    );
    assert_eq!(first, top, "the taller draw shows every todo from the top");

    // The shorter terminal comes back: the taller draw clamped the scroll, so it stays at the top.
    model.terminal.as_mut().unwrap().screen_height = Some(16);
    model.read_terminal_size();
    model.prepare_frame();
    model.view().unwrap();
    assert_eq!(row_strings_of_todos(&mut model), top);
    assert_ne!(row_strings_of_todos(&mut model), bottom);
}

fn row_strings_of_todos(model: &mut Runtime<FakeTerminal>) -> Vec<String> {
    let (width, height) = model.terminal.as_ref().unwrap().size().unwrap();
    let metrics = model.layout_at(width, height);
    let areas = metrics.areas(ratatui::layout::Rect::new(
        0,
        0,
        width,
        metrics.viewport_height,
    ));
    let buffer = model.terminal.as_ref().unwrap().buffer.as_ref().unwrap();
    (areas.todos.y..areas.todos.y + areas.todos.height)
        .take(2)
        .map(|row| buffer_row_string(buffer, row))
        .collect()
}

#[test]
fn one_draw_shows_a_resized_checklist_clamped_and_the_next_draw_changes_nothing() {
    let (mut model, top, _) = model_with_a_paged_checklist_in_a_taller_terminal();

    let before = model.terminal.as_ref().unwrap().draws;
    model.draw();
    assert_eq!(
        model.terminal.as_ref().unwrap().draws - before,
        1,
        "the draw clamps the scroll itself, so it needs no second draw"
    );
    assert_eq!(row_strings_of_todos(&mut model), top);

    let settled = model.terminal.as_ref().unwrap().draws;
    model.draw();
    assert_eq!(model.terminal.as_ref().unwrap().draws - settled, 1);
    model.view().unwrap();
    let drawn = row_strings_of_todos(&mut model);
    model.view().unwrap();
    assert_eq!(row_strings_of_todos(&mut model), drawn);

    // Shrinking back after the grow does not drift to the old scroll: PgUp stays at the top.
    model.terminal.as_mut().unwrap().screen_height = Some(16);
    page_todos(&mut model, false);
    assert_eq!(rendered_todos(&mut model), top);
}

#[test]
fn replaced_todos_reset_the_scroll_once_at_the_publish_not_at_the_draw() {
    let mut model = todo_model();
    let mut session = todo_session(20);
    model.publish(session.clone());
    toggle_todos(&mut model);
    let top = rendered_todos(&mut model);
    page_todos(&mut model, true);
    let scrolled = rendered_todos(&mut model);
    assert_ne!(scrolled, top);

    settle_identical_todo_replacement(&mut session);
    model.publish(session);
    model.view().unwrap();
    assert_eq!(
        row_strings_of_todos(&mut model),
        top,
        "reset by the publish"
    );
    model.view().unwrap();
    assert_eq!(row_strings_of_todos(&mut model), top);
}

/// The rows the checklist is given at the model's current size.
fn todo_rows_given(model: &mut Runtime<FakeTerminal>) -> usize {
    let (width, height) = model.terminal.as_ref().unwrap().size().unwrap();
    usize::from(model.layout_at(width, height).todo_height)
}

#[test]
fn page_todos_moves_exactly_one_page_at_the_height_drawn_including_after_a_resize() {
    use crate::agent::todo::{TodoItem, TodoStatus};
    const TODOS: usize = 20;
    let mut model = todo_model();
    model.publish(Session::with_todos_for_test(
        (0..TODOS)
            .map(|index| TodoItem {
                content: format!("Task {index:02}"),
                status: TodoStatus::Todo,
            })
            .collect(),
    ));
    toggle_todos(&mut model);
    // The scroll after a page, which moves the rows drawn less the header from the clamped row.
    let mut scroll = 0;
    for screen_height in [16, 12, 30, 11] {
        model.terminal.as_mut().unwrap().screen_height = Some(screen_height);
        rendered_todos(&mut model);
        let rows = todo_rows_given(&mut model);
        assert!(
            rows > 2,
            "the checklist needs room to page at {screen_height}"
        );
        let page = rows - 1;
        let max = TODOS.saturating_sub(page);
        scroll = (scroll.min(max) + page).min(max);
        page_todos(&mut model, true);
        let shown = rendered_todos(&mut model);
        assert!(
            shown[1].contains(&format!("Task {scroll:02}")),
            "at {screen_height} rows ({rows} for the checklist) expected Task {scroll:02}: {shown:?}"
        );
    }
}

#[test]
fn paging_does_nothing_while_the_expanded_checklist_has_no_rows() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        width: 40,
        screen_height: Some(16),
        ..Default::default()
    });
    harness.root(todo_session(20));
    toggle_todos(&mut harness.model);
    let top = rendered_todos(&mut harness.model);

    // A terminal this short squeezes the checklist to zero rows.
    harness.model.terminal.as_mut().unwrap().screen_height = Some(7);
    harness.frame();
    harness.key(Key::PageDown);
    harness.key(Key::PageDown);
    harness.key(Key::PageUp);
    harness.key(Key::PageDown);
    harness.frame();

    harness.model.terminal.as_mut().unwrap().screen_height = Some(16);
    assert_eq!(
        rendered_todos(&mut harness.model),
        top,
        "paging an invisible checklist must not move it"
    );
}

#[test]
fn a_child_only_publish_leaves_the_todo_rows_unchanged() {
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        width: 40,
        screen_height: Some(16),
        ..Default::default()
    });
    let session = todo_session(20);
    let root = harness.root(session.clone());
    toggle_todos(&mut harness.model);
    let top = rendered_todos(&mut harness.model);
    page_todos(&mut harness.model, true);
    let before = rendered_todos(&mut harness.model);
    assert!(before[0].contains("Full"), "{before:?}");
    assert_ne!(before, top, "PgDn must move the rows");

    let child = harness.child(root, viewport_child(&session, "Reviewer"));
    harness.update_child(child, |session| {
        apply_response_text(session, "working").unwrap()
    });
    assert_eq!(rendered_todos(&mut harness.model), before);
}

#[test]
fn todo_keys_keep_composer_focus_draft_and_cursor() {
    use tuirealm::event::{Key, KeyModifiers};
    let mut model = todo_model();
    model.publish(todo_session(20));
    type_text(&mut model, "abc");
    send_key(&mut model, Key::Left);
    send_key_with_modifiers(&mut model, Key::Char('t'), KeyModifiers::CONTROL);
    let top_of_full_view = frame_text(&mut model);
    assert!(
        !top_of_full_view.contains("hidden"),
        "Ctrl-T must expand the todo view past its compact \"N hidden\" summary:\n{top_of_full_view}"
    );
    send_key(&mut model, Key::PageDown);
    let scrolled = frame_text(&mut model);
    assert_ne!(
        scrolled, top_of_full_view,
        "PageDown must scroll the todo view"
    );
    assert_eq!(model.composer_text(), "abc");
    assert_eq!(model.app.focus(), Some(&Id::Composer));
    send_key(&mut model, Key::PageUp);
    assert_eq!(
        frame_text(&mut model),
        top_of_full_view,
        "PageUp must return to the top of the todo view"
    );
    type_text(&mut model, "X");
    paste_text(&mut model, "Y");
    assert_eq!(model.composer_text(), "abXYc");
    send_key(&mut model, Key::Esc);
    assert!(
        !frame_text(&mut model).contains("hidden"),
        "Esc retains Composer behavior and leaves the todo view expanded"
    );
    send_key_with_modifiers(&mut model, Key::Char('t'), KeyModifiers::CONTROL);
    assert!(frame_text(&mut model).contains("hidden"));
    assert_eq!(model.composer_text(), "");
}

#[test]
fn todo_view_resets_only_for_session_clear_approval_or_replacement() {
    let mut model = todo_model();
    let mut session = todo_session(20);
    model.publish(session.clone());
    toggle_todos(&mut model);
    let top_of_full = rendered_todos(&mut model);
    page_todos(&mut model, true);
    let scrolled = rendered_todos(&mut model);
    assert_ne!(
        scrolled, top_of_full,
        "PageDown must move away from the top"
    );

    apply_start_assistant_turn(&mut session).unwrap();
    apply_response_text(&mut session, "streaming").unwrap();
    model.publish(session.clone());
    assert_eq!(
        rendered_todos(&mut model),
        scrolled,
        "a streaming update with unchanged todos must not reset scroll"
    );

    session.todos_mut_for_test()[1].content = "replacement".into();
    model.publish(session.clone());
    assert_eq!(
        rendered_todos(&mut model),
        top_of_full,
        "a todos replacement must reset scroll while staying expanded"
    );

    // An incoming approval interrupts and force-collapses the todo view. It
    // takes over the whole frame while active (see `rendered_todos`'s doc
    // comment), but nothing resets the view when the approval ends, so the
    // collapsed state is observable right after clearing it.
    let base = session.clone();
    let waiting = || {
        session_awaiting(
            base.clone(),
            vec![awaiting_item(
                uuid::Uuid::new_v4(),
                "Run command",
                serde_json::json!({"command":"pwd"}),
                None,
            )],
        )
    };
    let cleared = || base.clone();
    model.publish(waiting());
    assert_eq!(model.app.focus(), Some(&Id::Approval));
    model.publish(cleared());
    assert_eq!(model.app.focus(), Some(&Id::Composer));
    assert!(
        !rendered_todos(&mut model)[0].contains("Full"),
        "an incoming approval must force-collapse the todo view"
    );

    // Compact now: a toggle sent during an approval must be ignored.
    model.publish(waiting());
    toggle_todos_to_focus(&mut model);
    model.publish(cleared());
    assert!(
        !rendered_todos(&mut model)[0].contains("Full"),
        "Ctrl-T must be ignored while approval is active"
    );

    toggle_todos(&mut model);
    session.todos_mut_for_test().clear();
    model.publish(session);
    assert!(
        rendered_todos(&mut model).is_empty(),
        "clearing the todos must collapse and hide the view"
    );

    model.publish(todo_session(1));
    let fresh_session = rendered_todos(&mut model);
    assert!(
        !fresh_session.is_empty() && !fresh_session[0].contains("Full"),
        "a new session must start with the todo view compact:\n{fresh_session:?}"
    );
    toggle_todos(&mut model);
    model.publish(todo_session(2));
    let another_new_session = rendered_todos(&mut model);
    assert!(
        !another_new_session.is_empty() && !another_new_session[0].contains("Full"),
        "another new session must reset the todo view to compact:\n{another_new_session:?}"
    );
}

#[test]
fn toggling_the_checklist_pages_from_the_top_even_with_no_draw_between_toggles() {
    let mut model = todo_model();
    model.publish(todo_session(20));
    toggle_todos(&mut model);
    let top = rendered_todos(&mut model);
    page_todos(&mut model, true);
    let paged = rendered_todos(&mut model);
    assert_ne!(paged, top);

    // Collapse and expand again with no draw between: the scroll starts over.
    toggle_todos(&mut model);
    toggle_todos(&mut model);
    assert_eq!(rendered_todos(&mut model), top);

    // PgDn straight after Ctrl-T pages from the top by one page.
    page_todos(&mut model, true);
    toggle_todos(&mut model);
    toggle_todos(&mut model);
    page_todos(&mut model, true);
    assert_eq!(rendered_todos(&mut model), paged);
}

#[test]
fn todo_picker_precedence_and_resize_preserve_usable_layout() {
    use tuirealm::event::{Key, KeyModifiers};
    let mut model = todo_model();
    model.publish(todo_session(20));
    let compact = rendered_todos(&mut model);
    assert!(!compact[0].contains("Full"), "{compact:?}");

    open_picker(&mut model, PickerKind::Help);
    send_key_with_modifiers(&mut model, Key::Char('t'), KeyModifiers::CONTROL);
    assert_eq!(
        rendered_todos(&mut model),
        compact,
        "Ctrl-T must be ignored while a picker is open"
    );

    send_key(&mut model, Key::Esc);
    send_key_with_modifiers(&mut model, Key::Char('t'), KeyModifiers::CONTROL);
    let top_of_full = rendered_todos(&mut model);
    assert!(top_of_full[0].contains("Full"), "{top_of_full:?}");
    for _ in 0..100 {
        send_key(&mut model, Key::PageDown);
    }
    assert_ne!(
        rendered_todos(&mut model),
        top_of_full,
        "100 PageDowns must scroll away from the top"
    );

    model.terminal.as_mut().unwrap().width = 120;
    model.terminal.as_mut().unwrap().screen_height = Some(100);
    let after_resize = rendered_todos(&mut model);
    // A deterministic "scroll 0, full" baseline at the *current* (post-resize)
    // width: comparing directly against `top_of_full` (rendered at the old,
    // narrower width) would fail on wrapping differences alone, regardless of
    // whether resize actually clamped scroll back to the top.
    toggle_todos(&mut model);
    toggle_todos(&mut model);
    assert_eq!(
        after_resize,
        rendered_todos(&mut model),
        "a much taller viewport must clamp scroll back to the top on its own"
    );
    paste_text(&mut model, "first\nsecond\nthird");
    for height in 1..18 {
        model.terminal.as_mut().unwrap().screen_height = Some(height);
        model.draw();
        assert!(model.terminal.as_ref().unwrap().last_height <= height);
        assert_eq!(model.composer_text(), "first\nsecond\nthird");
        model.ui.borrow_mut().show_stream_section_for_test(
            std::sync::Arc::new(crate::ui::views::projection::RenderedSession::from_lines(
                vec![Line::from("line"); 100],
            )),
            0,
        );
        let metrics = model.layout_at(120, height);
        let areas = metrics.areas(ratatui::layout::Rect::new(0, 0, 120, height));
        assert!(areas.todos.bottom() <= areas.composer.y);
        assert!(areas.composer.bottom() <= areas.status.y);
        if height >= 8 {
            assert!(areas.stream.height >= MIN_STREAM_HEIGHT);
            assert!(areas.composer.height >= MIN_COMPOSER_HEIGHT);
            assert!(areas.status.height >= STATUS_HEIGHT);
        }
    }
}

#[test]
fn todo_full_paging_reaches_last_description_and_focus_view_is_compact() {
    use tuirealm::event::{Key, KeyModifiers};
    let mut model = todo_model();
    let session = todo_session(20);
    model.publish(session);
    let compact = frame_text(&mut model);
    assert!(compact.contains("15 hidden"));
    assert!(!compact.contains("Task 05"));
    send_key_with_modifiers(&mut model, Key::Char('t'), KeyModifiers::CONTROL);
    let mut seen_last = false;
    let mut frame = frame_text(&mut model);
    // Page down until the rendered frame stops changing (the view has
    // bottomed out), rather than reading the private scroll field: an
    // unchanged frame after PageDown is exactly what "can't scroll further"
    // looks like from outside the component.
    for _ in 0..100 {
        seen_last |= frame.contains("Task 19");
        send_key(&mut model, Key::PageDown);
        let next = frame_text(&mut model);
        if next == frame {
            break;
        }
        frame = next;
    }
    assert!(seen_last);
}
