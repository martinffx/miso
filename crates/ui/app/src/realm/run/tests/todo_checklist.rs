use super::*;
use miso_core::types::apply_decider;
use miso_core::types::{apply_response_text, apply_start_assistant_turn};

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
            s.replace_todos(vec![miso_core::todo::TodoItem {
                content: "Unapplied".into(),
                status: miso_core::todo::TodoStatus::Todo,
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
fn todo_keys_keep_composer_focus_draft_and_cursor() {
    use tuirealm::event::{Key, KeyModifiers};
    let mut model = todo_model();
    model.publish(todo_session(20));
    type_text(&mut model, "abc");
    send_key(&mut model, Key::Left);
    send_key_with_modifiers(&mut model, Key::Char('t'), KeyModifiers::CONTROL);
    let full_view = frame_text(&mut model);
    assert!(
        !full_view.contains("hidden"),
        "Ctrl-T must expand the todo view past its compact \"N hidden\" summary:\n{full_view}"
    );
    assert_eq!(model.composer_text(), "abc");
    assert_eq!(model.app.focus(), Some(&Id::Composer));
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
    let full = rendered_todos(&mut model);
    assert!(full[0].contains("Full"), "{full:?}");

    apply_start_assistant_turn(&mut session).unwrap();
    apply_response_text(&mut session, "streaming").unwrap();
    model.publish(session.clone());
    assert_eq!(
        rendered_todos(&mut model),
        full,
        "a streaming update with unchanged todos must keep Full View"
    );

    session.todos_mut_for_test()[1].content = "replacement".into();
    model.publish(session.clone());
    assert!(
        rendered_todos(&mut model)[0].contains("Full"),
        "a todos replacement must stay expanded"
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
    let full = rendered_todos(&mut model);
    assert!(full[0].contains("Full"), "{full:?}");

    model.terminal.as_mut().unwrap().width = 120;
    model.terminal.as_mut().unwrap().screen_height = Some(100);
    let after_resize = rendered_todos(&mut model);
    assert!(after_resize[0].contains("Full"), "{after_resize:?}");
    paste_text(&mut model, "first\nsecond\nthird");
    for height in 1..18 {
        model.terminal.as_mut().unwrap().screen_height = Some(height);
        model.draw();
        assert!(model.terminal.as_ref().unwrap().last_height <= height);
        assert_eq!(model.composer_text(), "first\nsecond\nthird");
        let metrics = model.layout_at(120, height);
        let areas = metrics.areas(ratatui::layout::Rect::new(0, 0, 120, height));
        assert!(areas.todos.bottom() <= areas.composer.y);
        assert!(areas.composer.bottom() <= areas.status.y);
        if height >= 8 {
            assert!(areas.transcript.height >= MIN_TRANSCRIPT_HEIGHT);
            assert!(areas.composer.height >= MIN_COMPOSER_HEIGHT);
            assert!(areas.status.height >= STATUS_HEIGHT);
        }
    }
}

#[test]
fn the_checklist_sits_under_the_transcript_and_one_blank_row_above_the_working_verb() {
    let mut model = todo_model();
    let mut session = todo_session(2);
    apply_start_assistant_turn(&mut session).unwrap();
    apply_response_text(&mut session, "streaming").unwrap();
    model.publish(session);

    let frame = super::rendering::frame_text(&mut model);
    let rows: Vec<&str> = frame.lines().map(str::trim_end).collect();
    let stream = rows.iter().position(|row| row.contains("streaming"));
    let checklist = rows.iter().position(|row| row.starts_with("Todos "));
    let working = rows.iter().position(|row| row.contains("working"));
    let (Some(stream), Some(checklist), Some(working)) = (stream, checklist, working) else {
        panic!("transcript, checklist and working verb all draw:\n{frame}");
    };
    assert!(stream < checklist && checklist < working, "{frame}");
    // The Transcript fills the frame above the Checklist, so the Checklist starts right under
    // its band; the Activity Row's blank top row stands the working verb off the Checklist.
    let metrics = model.layout_at(40, 16);
    let areas = metrics.areas(ratatui::layout::Rect::new(0, 0, 40, 16));
    assert_eq!(areas.todos.y, areas.transcript.bottom());
    assert_eq!(u16::try_from(checklist).unwrap(), areas.todos.y);
    assert!(rows[working - 1].trim().is_empty(), "{frame}");
    assert!(!rows[working - 2].trim().is_empty(), "{frame}");
}
