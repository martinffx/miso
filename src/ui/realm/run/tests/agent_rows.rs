use super::*;
use crate::agent::types::{apply_certain_decider, apply_decider};

fn send_focused_key<T: MisoTerminal>(model: &mut Runtime<T>, code: tuirealm::event::Key) {
    let id = *model.app.focus().unwrap();
    let msg = model
        .app
        .get_component_mut(&id)
        .unwrap()
        .on(&tuirealm::event::Event::Keyboard(
            tuirealm::event::KeyEvent {
                code,
                modifiers: tuirealm::event::KeyModifiers::NONE,
            },
        ));
    model.handle_event(msg.into_iter().collect());
}

#[test]
fn opening_and_closing_the_inspector_keeps_the_agent_rows_projection() {
    let mut harness = UiHarness::new();
    let root = Session::default();
    harness.root(root.clone());
    let mut child = viewport_child(&root, "general");
    child
        .turns_mut_for_test()
        .push(assistant_turn("first turn", TurnStatus::Finalized));
    harness.model.publish_child(child.clone());
    let model = &mut harness.model;
    observe_agent_rows(model, 80);
    let before = agent_rows_view(model)
        .rendered_for_test(child.id())
        .unwrap();

    // The inspector projects the child at full width, with the banner.
    harness.inspect_first_agent();
    harness.frame();
    harness.key(tuirealm::event::Key::Esc);
    harness.frame();
    let model = &mut harness.model;

    model.child_says(child.id(), "second turn");
    observe_agent_rows(model, 80);
    let after = agent_rows_view(model)
        .rendered_for_test(child.id())
        .unwrap();
    assert!(!Arc::ptr_eq(&before, &after));
    assert!(
        Arc::ptr_eq(&before.segments()[0], &after.segments()[0]),
        "the unchanged turn's viewport segment must survive the inspector"
    );
}

#[test]
fn agent_row_badges_and_completion_follow_events_without_runtime_commands() {
    use crate::agent::types::RunOutcome;
    use ratatui::style::Color;
    use tuirealm::event::Key;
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
    show_verbose(&mut model);
    let mut rx = model.receiver();
    let mut root = Session::new();
    // A streaming root prevents the compact result from entering scrollback yet.
    root.turns_mut_for_test()
        .push(assistant_turn("Root still working", TurnStatus::Streaming));
    model.publish(root.clone());
    let mut child = viewport_child(&root, "Reviewer");
    child.turns_mut_for_test().push(assistant_turn(
        "Old line\nFirst finding\nSecond finding\nFinal finding",
        TurnStatus::Streaming,
    ));
    model.publish_child(child.clone());
    model.draw();
    let screen = model.terminal.as_ref().unwrap().buffer.as_ref().unwrap();
    // The list's hollow dot takes the identity colour; the name has no filled badge.
    assert!(
        screen
            .content()
            .iter()
            .any(|cell| cell.symbol() == "○" && cell.fg == Color::Magenta)
    );
    assert!(
        screen
            .content()
            .iter()
            .all(|cell| cell.bg != Color::Magenta)
    );
    clock.advance(Duration::from_millis(500));
    open_picker(&mut model, PickerKind::Agents);
    model.draw();
    // The picker keeps the filled badge.
    let badge = model
        .terminal
        .as_ref()
        .unwrap()
        .buffer
        .as_ref()
        .unwrap()
        .content()
        .iter()
        .find(|cell| cell.bg == Color::Magenta)
        .unwrap()
        .style();
    assert!(
        model
            .terminal
            .as_ref()
            .unwrap()
            .buffer
            .as_ref()
            .unwrap()
            .content()
            .iter()
            .filter(|cell| cell.bg == Color::Magenta)
            .count()
            >= " Reviewer ".len()
    );
    for ch in "Reviewer".chars() {
        send_focused_key(&mut model, Key::Char(ch));
    }
    let narrowed = rendered_picker(&mut model);
    assert_eq!(
        narrowed
            .iter()
            .skip(1) // the Modal's title row echoes the query
            .filter(|row| row.contains("Reviewer"))
            .count(),
        1,
        "querying \"Reviewer\" must narrow the picker to exactly one row:\n{narrowed:?}"
    );
    // Space is typed into the query like any character: there is no visibility toggle.
    send_focused_key(&mut model, Key::Char(' '));
    let spaced = rendered_picker(&mut model);
    assert!(
        spaced.iter().skip(1).any(|row| row.contains("Reviewer")),
        "a trailing space still matches the Reviewer row:\n{spaced:?}"
    );
    assert!(
        spaced.iter().all(|row| !row.contains("hidden")),
        "{spaced:?}"
    );
    // `main` and the Reviewer.
    assert_eq!(agent_viewport_lines(&mut model, 80, 10).len(), 2);
    send_focused_key(&mut model, Key::Enter);
    model.draw();
    // The view has no title, so no badge: the Composer's border carries the label in the
    // identity colour, and the picker's filled badge is gone.
    let viewing = model.terminal.as_ref().unwrap().buffer.as_ref().unwrap();
    assert!(
        viewing
            .content()
            .iter()
            .all(|cell| cell.bg != badge.bg.unwrap())
    );
    let border = (0..viewing.area.height)
        .find(|row| buffer_row_string(viewing, *row).starts_with("─ Reviewing Authentication"))
        .expect("the label in the Composer's border");
    assert_eq!(
        viewing[(2, border)].fg,
        Color::Magenta,
        "in its identity colour"
    );
    send_focused_key(&mut model, Key::Esc);
    assert!(rx.try_recv().is_err());
    // A finished child still produces a durable compact result.
    apply_decider(&mut child, |s| {
        s.settle_delegation(RunOutcome::Completed {
            response: "Old line\nFirst finding\nSecond finding\nFinal finding".into(),
        })
    })
    .unwrap();
    apply_certain_decider(&mut root, |s| s.import_child_result(&child));
    apply_certain_decider(&mut root, |s| s.select_child_results(true));
    apply_certain_decider(&mut root, Session::accept_child_results);
    // Root attribution wins even before a terminal child snapshot arrives.
    model.publish(root.clone());
    assert!(agent_viewport_lines(&mut model, 80, 10).is_empty());
    model.draw();
    assert!(model.terminal.as_ref().unwrap().inserted.is_empty());
    if let Turn::Assistant(turn) = &mut root.turns_mut_for_test()[0] {
        turn.set_status_for_test(AssistantTurnStatus::Finalized {
            ended_at: chrono::Utc::now(),
        });
    }
    model.publish(root.clone());
    let history = model.terminal.as_ref().unwrap().inserted.clone();
    let lines: Vec<_> = history.iter().flatten().collect();
    let text = lines
        .iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(text.matches("Reviewer").count(), 1);
    assert!(text.contains("completed"));
    assert!(!text.contains("Old line"));
    assert!(!text.contains("First finding"));
    let header = lines
        .iter()
        .find(|line| line.to_string().contains("Reviewer"))
        .unwrap();
    assert_eq!(header.spans[0].style.fg, Some(Color::Green));
    assert_eq!(header.spans[1].style.bg, badge.bg);
    assert_eq!(header.spans[1].style.fg, badge.fg);
    // Repeated delivery, theme changes and resize cannot recommit a compact block.
    model.publish(root);
    model.terminal.as_mut().unwrap().width = 20;
    model.apply_theme("catppuccin");
    model.draw();
    assert_eq!(model.terminal.as_ref().unwrap().inserted, history);
}

#[test]
fn terminal_agent_outcome_remains_readable_with_long_labels_in_view_and_history() {
    use crate::agent::types::RunOutcome;
    use ratatui::{
        buffer::Buffer,
        layout::Rect,
        widgets::{Paragraph, Widget},
    };
    use tuirealm::event::Key;
    for width in [80, 24, 17, 9] {
        let mut model = Runtime::new_test(
            RuntimeOpts::test(miso_core::config::ThemeName::Default).with_terminal(FakeTerminal {
                width,
                screen_height: Some(24),
                ..Default::default()
            }),
        )
        .unwrap();
        let mut root = Session::new();
        model.publish(root.clone());
        let mut child = viewport_child_labeled(
            &root,
            "検証ReviewerWithALongName",
            None,
            "検証 Authentication and session expiry handling ".repeat(5),
        );
        model.publish_child(child.clone());
        apply_decider(&mut child, |s| {
            s.settle_delegation(RunOutcome::Completed {
                response: "done".into(),
            })
        })
        .unwrap();
        model.publish_child(child.clone());
        assert!(
            agent_viewport_lines(&mut model, width, 10).is_empty(),
            "a settled child that is not viewed has no row at width {width}"
        );
        open_picker(&mut model, PickerKind::Agents);
        send_focused_key(&mut model, Key::Enter);
        model.draw();
        let frame = model.terminal.as_ref().unwrap().buffer.as_ref().unwrap();
        assert!(
            buffer_row_string(frame, frame.area.height - 1).contains("completed"),
            "the Viewed Agent's row in the inspector, width {width}"
        );
        // The Viewed Agent keeps one readable row, however narrow the terminal.
        let rows = agent_viewport_lines(&mut model, width, 10);
        assert_eq!(rows.len(), 2, "viewport width {width}");
        assert!(
            rows[1].to_string().contains("completed"),
            "viewport width {width}"
        );
        assert!(
            rows.iter().all(|row| row.width() <= usize::from(width)),
            "viewport width {width}"
        );
        send_focused_key(&mut model, Key::Esc);
        apply_certain_decider(&mut root, |s| s.import_child_result(&child));
        apply_certain_decider(&mut root, |s| s.select_child_results(true));
        apply_certain_decider(&mut root, Session::accept_child_results);
        model.publish(root);
        let lines: Vec<_> = model
            .terminal
            .as_ref()
            .unwrap()
            .inserted
            .iter()
            .flatten()
            .cloned()
            .collect();
        assert!(lines[0].width() <= usize::from(width));
        let mut buffer = Buffer::empty(Rect::new(0, 0, width, lines.len() as u16));
        Paragraph::new(lines).render(buffer.area, &mut buffer);
        assert!(
            buffer_row_string(&buffer, 0).contains("completed"),
            "history width {width}"
        );
    }
}

#[test]
fn two_running_children_give_two_rows_below_the_mode_line_and_nothing_above_the_composer() {
    let mut model = Runtime::new_test(
        RuntimeOpts::test(miso_core::config::ThemeName::Default).with_terminal(FakeTerminal {
            width: 80,
            screen_height: Some(24),
            ..Default::default()
        }),
    )
    .unwrap();
    let root = Session::new();
    model.publish(root.clone());
    model.publish_child(viewport_child(&root, "Reviewer"));
    model.publish_child(viewport_child(&root, "Planner"));
    model.draw();

    let metrics = model.layout_at(80, 24);
    let areas = metrics.areas(ratatui::layout::Rect::new(
        0,
        0,
        80,
        metrics.viewport_height,
    ));
    let buffer = model.terminal.as_ref().unwrap().buffer.as_ref().unwrap();
    let rows_of = |from: u16, to: u16| -> Vec<String> {
        (from..to)
            .map(|row| buffer_row_string(buffer, row))
            .collect()
    };

    // `main` leads the two children.
    assert_eq!(areas.agents.height, 3);
    assert_eq!(areas.agents.y, areas.mode_line.bottom() + 1);
    let below = rows_of(areas.agents.y, areas.agents.bottom());
    assert!(below[0].contains("main"), "{below:?}");
    assert!(below[1].contains("Reviewer"), "{below:?}");
    assert!(below[2].contains("Planner"), "{below:?}");
    let above = rows_of(0, areas.composer.y);
    assert!(
        above
            .iter()
            .all(|row| !row.contains("Reviewer") && !row.contains("Planner")),
        "{above:?}"
    );
}
