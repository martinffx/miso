use super::*;
use crate::agent::types::{apply_certain_decider, apply_decider};
use crate::agent::types::{apply_response_text, apply_start_assistant_turn};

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
fn agent_render_cache_reused_across_calls_and_invalidated_on_new_snapshot() {
    let mut model =
        Runtime::<RealmTerminal>::new_test(RuntimeOpts::test(crate::ui::theme::default_theme()))
            .unwrap();
    let root = Session::default();
    model.publish(root.clone());
    let child = viewport_child(&root, "general");
    model.publish_child(child.clone());

    observe_agent_blocks(&mut model, 80);
    let first = agent_blocks_view(&mut model).rendered_for_test(child.id());
    let first = first.expect("a running child is rendered");
    observe_agent_blocks(&mut model, 80);
    let second = agent_blocks_view(&mut model).rendered_for_test(child.id());
    assert!(
        Arc::ptr_eq(&first, &second.unwrap()),
        "unchanged content must reuse the render"
    );

    // A new snapshot for the same child must never leave a stale render visible.
    let mut updated = child.clone();
    apply_start_assistant_turn(&mut updated).unwrap();
    apply_response_text(&mut updated, "distinctive marker text").unwrap();
    model.publish_child(updated);

    observe_agent_blocks(&mut model, 80);
    let third = agent_blocks_view(&mut model).rendered_for_test(child.id());
    assert!(!Arc::ptr_eq(&first, &third.unwrap()));
    let lines = agent_viewport_lines(&mut model, 80, 10);
    assert!(
        lines
            .iter()
            .any(|line| line.to_string().contains("distinctive marker text")),
        "the render after invalidation must reflect the updated session"
    );
}

#[test]
fn opening_and_closing_the_inspector_keeps_the_agent_blocks_projection() {
    let mut harness = UiHarness::new();
    let root = Session::default();
    harness.root(root.clone());
    let mut child = viewport_child(&root, "general");
    child
        .turns_mut_for_test()
        .push(assistant_turn("first turn", TurnStatus::Finalized));
    harness.model.publish_child(child.clone());
    let model = &mut harness.model;
    observe_agent_blocks(model, 80);
    let before = agent_blocks_view(model)
        .rendered_for_test(child.id())
        .unwrap();

    // The inspector projects the child at full width, with the banner.
    harness.inspect_first_agent();
    harness.frame();
    harness.key(tuirealm::event::Key::Esc);
    harness.frame();
    let model = &mut harness.model;

    let mut updated = child.clone();
    updated
        .turns_mut_for_test()
        .push(assistant_turn("second turn", TurnStatus::Streaming));
    model.publish_child(updated);
    observe_agent_blocks(model, 80);
    let after = agent_blocks_view(model)
        .rendered_for_test(child.id())
        .unwrap();
    assert!(!Arc::ptr_eq(&before, &after));
    assert!(
        Arc::ptr_eq(&before.segments()[0], &after.segments()[0]),
        "the unchanged turn's viewport segment must survive the inspector"
    );
}

#[test]
fn agent_visibility_badges_and_completion_follow_events_without_runtime_commands() {
    use crate::agent::types::RunOutcome;
    use ratatui::style::{Color, Modifier};
    use tuirealm::event::Key;
    let (tx, mut rx) = crate::ui::store::test_support::command_channel();
    let clock = FakeClock::new();
    let mut model = Runtime::new_test(
        RuntimeOpts::test(UiTheme::default())
            .with_clock(clock.clock())
            .with_terminal(FakeTerminal {
                screen_height: Some(24),
                ..Default::default()
            })
            .with_command_sink(tx),
    )
    .unwrap();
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
    let dot = screen
        .content()
        .iter()
        .find(|cell| cell.symbol() == "⏺" && cell.fg == Color::Magenta)
        .unwrap();
    assert_eq!(dot.fg, Color::Magenta);
    assert!(dot.modifier.contains(Modifier::BOLD));
    let badge = screen
        .content()
        .iter()
        .find(|cell| cell.bg == Color::Magenta)
        .unwrap()
        .style();
    clock.advance(Duration::from_millis(500));
    model.draw();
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
            .find(|cell| cell.symbol() == "⏺" && cell.fg == Color::Magenta)
            .unwrap()
            .modifier
            .contains(Modifier::DIM)
    );
    open_picker(&mut model, PickerKind::Agents);
    model.draw();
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
            >= 2 * " Reviewer ".len()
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
    send_focused_key(&mut model, Key::Char(' '));
    let toggled = rendered_picker(&mut model);
    assert!(
        toggled
            .iter()
            .any(|row| row.contains("Reviewer") && row.contains("hidden")),
        "Space must toggle the selected Reviewer row to hidden:\n{toggled:?}"
    );
    assert!(agent_viewport_lines(&mut model, 80, 10).is_empty());
    send_focused_key(&mut model, Key::Enter);
    model.draw();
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
            .any(|cell| cell.bg == badge.bg.unwrap())
    );
    send_focused_key(&mut model, Key::Esc);
    assert!(rx.try_recv().is_err());
    // Hidden children still produce durable compact results.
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
    // Un-hide the child (through the same picker toggle used to hide it
    // above) so the emptiness check below is provably about delivered
    // attribution, not merely about the child still being hidden.
    open_picker(&mut model, PickerKind::Agents);
    for ch in "Reviewer".chars() {
        send_focused_key(&mut model, Key::Char(ch));
    }
    send_focused_key(&mut model, Key::Char(' '));
    model.close_picker();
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
    assert!(text.contains("First finding"));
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
        let mut model = Runtime::new_test(RuntimeOpts::test(UiTheme::default()).with_terminal(
            FakeTerminal {
                width,
                screen_height: Some(24),
                ..Default::default()
            },
        ))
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
        let full_badge_background = agent_viewport_lines(&mut model, 120, 10)[0].spans[1]
            .style
            .bg
            .unwrap();
        model.draw();
        let screen = model.terminal.as_ref().unwrap().buffer.as_ref().unwrap();
        assert!(
            (0..screen.area.height).any(|row| buffer_row_string(screen, row).contains("completed")),
            "viewport width {width}"
        );
        if width >= 17 {
            assert!(
                screen
                    .content()
                    .iter()
                    .any(|cell| cell.bg == full_badge_background)
            );
        }
        open_picker(&mut model, PickerKind::Agents);
        send_focused_key(&mut model, Key::Enter);
        model.draw();
        assert!(
            buffer_row_string(model.terminal.as_ref().unwrap().buffer.as_ref().unwrap(), 0)
                .contains("completed"),
            "inspector width {width}"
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
