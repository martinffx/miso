use super::*;
use crate::agent::types::apply_decider;
use crate::agent::types::{apply_response_text, apply_start_assistant_turn};

#[test]
fn a_draw_after_an_applied_publish_shows_the_new_checklist_with_a_matching_layout() {
    let mut model = todo_model();
    model.publish(Session::default());
    model.draw();
    model.publish(todo_session(3));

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
    // The streaming turn ends before the approval turn starts: a Session has one active turn.
    session.turns_mut_for_test().pop();
    session
        .turns_mut_for_test()
        .push(assistant_turn("streaming", TurnStatus::Finalized));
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
