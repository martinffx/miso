use super::*;
use miso_core::provider::types::TokenCounts;
use miso_core::types::event::SessionEvent;
use miso_core::types::{
    CallCost, CallUsage, ContextBreakdown, ContextFill, ContextItem, ContextKind,
};
use tuirealm::event::{Event, Key, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

fn open(h: &mut UiHarness, command: &str) -> String {
    h.model.submit(command.into(), SubmissionSource::Picker);
    assert!(h.commands().is_empty());
    h.frame()
}

fn mouse(h: &mut UiHarness, kind: MouseEventKind, column: u16, row: u16) {
    let id = h.focus().unwrap();
    let msg = h
        .model
        .app
        .get_component_mut(&id)
        .unwrap()
        .on(&Event::Mouse(MouseEvent {
            kind,
            modifiers: KeyModifiers::NONE,
            column,
            row,
        }));
    h.model.handle_event(msg.into_iter().collect());
}

fn click(h: &mut UiHarness, label: &str) {
    let frame = h.frame();
    let (row, column) = frame
        .lines()
        .enumerate()
        .find_map(|(i, row)| row.find(label).map(|p| (i, row[..p].chars().count())))
        .unwrap_or_else(|| panic!("missing {label} in {frame}"));
    mouse(
        h,
        MouseEventKind::Down(MouseButton::Left),
        column as u16,
        row as u16,
    );
}

fn report(session: &mut Session, model: &str, count: u64) {
    let fill = ContextFill {
        used: count,
        window: Some(600),
    };
    let model: miso_core::config::ModelId = model.parse().unwrap();
    *session = session
        .fold(&SessionEvent::UsageRecorded {
            model: Some(model.clone()),
            usage: CallUsage {
                tokens: TokenCounts {
                    input: count,
                    ..Default::default()
                },
                cost: CallCost::Unknown,
                context: fill,
            },
        })
        .unwrap();
    session
        .live_mut()
        .set_context_breakdown(std::sync::Arc::new(ContextBreakdown {
            model,
            fill,
            items: (0..count)
                .map(|i| ContextItem {
                    kind: ContextKind::Builtin(format!("tool-{i:03}")),
                    tokens: 1,
                })
                .collect(),
        }));
}

#[test]
fn usage_context_commands_stay_local_and_open_fresh_on_the_requested_tab() {
    let mut h = UiHarness::new();
    h.root(Session::default());
    for (command, marker) in [
        ("/usage", "Waiting for model usage."),
        ("/context", "▸ main"),
    ] {
        h.model.submit_composer(command.into());
        let body = h.frame();
        assert!(body.contains(marker), "{body}");
        assert!(h.commands().is_empty());
        assert_eq!(h.model.composer_text(), "");
        h.key(Key::Tab);
        assert_ne!(h.frame(), body);
        h.key(Key::Esc);
        assert_eq!(h.focus(), Some(Id::Composer));
    }
}

#[test]
fn usage_context_picker_and_custom_binding_leave_the_draft_in_place() {
    let mut h = UiHarness::new();
    h.root(Session::default());
    let table: toml::Table = [(
        "command.usage".to_string(),
        toml::Value::String("ctrl+g".into()),
    )]
    .into_iter()
    .collect();
    let map = miso_core::keymap::Keymap::parse(Some(&table)).unwrap();
    h.model
        .ui
        .borrow_mut()
        .dispatch(miso_ui_store::ui::UiAction::Keymap(Arc::new(map)));
    paste_text(&mut h.model, "work in progress");
    h.key_with_modifiers(Key::Char('g'), KeyModifiers::CONTROL);
    assert!(h.frame().contains("Waiting for model usage."));
    h.key(Key::Esc);
    h.open_picker(PickerKind::Commands);
    for ch in "context".chars() {
        h.key(Key::Char(ch));
    }
    assert!(h.frame().contains("/context"));
    h.key(Key::Enter);
    assert!(h.frame().contains("▸ main"));
    h.key(Key::Esc);
    assert_eq!(h.model.composer_text(), "work in progress");
    assert!(h.commands().is_empty());
}

#[test]
fn usage_context_keeps_the_draft_and_child_as_a_question_interrupts() {
    let mut h = UiHarness::new();
    let root = Session::default();
    let id = h.root(root.clone());
    let child = h.child(id, viewport_child(&root, "Reviewer"));
    h.inspect_first_agent();
    type_text(&mut h.model, "my draft");
    h.key_with_modifiers(Key::Char('x'), KeyModifiers::CONTROL);
    h.key(Key::Char('w'));
    assert!(h.frame().contains("▸ main"));
    h.waiting(id, vec![simple_call(uuid::Uuid::new_v4(), "root approval")]);
    assert_eq!(h.focus(), Some(Id::Approval));
    h.clear_waiting(id);
    assert!(h.frame().contains("▸ main"));
    h.key(Key::Esc);
    assert_eq!(h.model.screen().viewed(), Some(child));
    assert_eq!(h.model.composer_text(), "my draft");
    assert!(h.commands().is_empty());
}

#[test]
fn usage_context_restores_a_scrolled_transcript_after_panel_input() {
    let mut h = UiHarness::new();
    let mut root = Session::default();
    let text = (1..=90)
        .map(|i| format!("turn {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    root.turns_mut_for_test()
        .push(assistant_turn(&text, TurnStatus::Finalized));
    h.root(root);
    h.frame();
    super::child_inspector::key_in_view(&mut h, Key::PageUp);
    let held = h.frame();
    assert!(held.contains("Back to bottom"), "{held}");
    h.key_with_modifiers(Key::Char('x'), KeyModifiers::CONTROL);
    h.key(Key::Char('b'));
    assert!(h.frame().contains("Waiting for model usage."));
    mouse(&mut h, MouseEventKind::ScrollDown, 4, 4);
    h.key(Key::PageDown);
    h.key(Key::Esc);
    assert_eq!(h.frame(), held);
}

fn publish_details(h: &mut UiHarness, breakdown: Option<Arc<ContextBreakdown>>) {
    // The test publisher sends a log projection. Send the call's live update as the daemon does.
    h.model
        .publisher
        .as_mut()
        .unwrap()
        .live_change(miso_core::types::LiveChange::ContextBreakdown(breakdown));
    h.model.observe_sent();
}

fn open_tools(h: &mut UiHarness) {
    let mut root = Session::default();
    report(&mut root, "openai/main-model", 300);
    let breakdown = root.live().context_breakdown().cloned();
    h.root(root);
    publish_details(h, breakdown);
    open(h, "/context");
    click(h, "▸ Built-in tools");
    h.frame();
    h.key(Key::End);
    assert!(h.frame().contains("tool-299"));
}

#[test]
fn usage_context_keeps_focus_and_scroll_across_tabs_and_publishes() {
    let mut h = UiHarness::new();
    let mut root = Session::default();
    report(&mut root, "openai/main-model", 300);
    let breakdown = root.live().context_breakdown().cloned();
    h.root(root);
    publish_details(&mut h, breakdown);
    let first = open(&mut h, "/context");
    assert!(first.contains("300 tools"), "{first}");
    assert!(!first.contains("tool-000"));
    h.key(Key::Down);
    h.key(Key::Enter);
    assert!(h.frame().contains("tool-000"));
    h.key(Key::End);
    let last = h.frame();
    assert!(last.contains("tool-299"), "{last}");
    h.model.terminal.as_mut().unwrap().screen_height = Some(8);
    let resized = h.frame();
    assert!(resized.contains("tool-299"), "{resized}");
    h.model.terminal.as_mut().unwrap().screen_height = Some(24);
    click(&mut h, "Usage");
    assert!(h.frame().contains("Usage by model"));
    click(&mut h, "Context");
    assert!(h.frame().contains("tool-299"));
    mouse(&mut h, MouseEventKind::ScrollUp, 4, 4);
    let up = h.frame();
    assert!(!up.contains("tool-299"));
    h.key(Key::Tab);
    h.frame();
    h.key(Key::Tab);
    assert_eq!(h.frame(), up);
    h.model
        .update_published(|session| session.live_mut().set_mode("plan"));
    assert_eq!(h.frame(), up);
    h.model.terminal.as_mut().unwrap().width = 28;
    let narrow = h.frame();
    assert!(narrow.contains("Tab") && narrow.contains("Esc"), "{narrow}");
    h.key(Key::Home);
    h.model.terminal.as_mut().unwrap().width = 80;
    click(&mut h, "▾ Built-in tools");
    assert!(!h.frame().contains("tool-000"));
    click(&mut h, "▸ Built-in tools");
    assert!(h.frame().contains("tool-000"));
    h.key(Key::Esc);
    assert_eq!(open(&mut h, "/context"), first);
}

#[test]
fn usage_context_keeps_the_focused_tool_between_usage_and_live_details() {
    let mut h = UiHarness::new();
    open_tools(&mut h);
    let mut next = h.sessions[&h.root.unwrap()].clone();
    report(&mut next, "openai/second", 350);
    let details = next.live().context_breakdown().cloned();
    next.live_mut().set_context_breakdown(None);
    let before = h.frame();
    assert!(before.contains("tool-299"), "{before}");
    h.model.update_published(|session| *session = next);
    let waiting = h.frame();
    assert!(
        waiting.contains("350 / 600") && !waiting.contains("tool-"),
        "{waiting}"
    );
    assert_eq!(h.frame(), waiting);
    publish_details(&mut h, details);
    let restored = h.frame();
    assert_eq!(restored, before);
    h.key(Key::Down);
    assert!(h.frame().contains("tool-300"));
}

#[test]
fn usage_context_reveals_the_selected_child_when_reopening_a_long_list() {
    let mut h = UiHarness::new();
    h.model.terminal.as_mut().unwrap().screen_height = Some(7);
    let root = Session::default();
    let id = h.root(root.clone());
    for i in 0..10 {
        h.child(
            id,
            viewport_child_labeled(&root, "reviewer", None, format!("Agent-{i}")),
        );
    }
    open(&mut h, "/context");
    h.key(Key::Enter);
    h.frame();
    for _ in 0..10 {
        h.key(Key::Down);
        h.frame();
    }
    h.key(Key::Enter);
    let selected = h.frame();
    assert!(selected.contains("▸ Agent-9"), "{selected}");
    h.key(Key::Enter);
    let reopened = h.frame();
    assert!(reopened.contains("✓ Agent-9"), "{reopened}");
    h.key(Key::Up);
    h.frame();
    h.key(Key::Enter);
    assert!(h.frame().contains("▸ Agent-8"));
}

#[test]
fn usage_context_follows_a_visible_tool_as_new_entries_move_it() {
    let mut h = UiHarness::new();
    open_tools(&mut h);
    let session = &h.sessions[&h.root.unwrap()];
    let mut details = (**session.live().context_breakdown().unwrap()).clone();
    details.items.insert(
        0,
        ContextItem {
            kind: ContextKind::Builtin("additional".into()),
            tokens: 1,
        },
    );
    publish_details(&mut h, Some(Arc::new(details)));
    let shifted = h.frame();
    assert!(shifted.contains("tool-299"), "{shifted}");
    assert_eq!(h.frame(), shifted);
}

#[test]
fn usage_context_selects_a_child_with_three_keys_in_one_frame() {
    let mut h = UiHarness::new();
    let root = Session::default();
    let id = h.root(root.clone());
    let mut child = viewport_child_labeled(&root, "review", None, "Reviewer".into());
    report(&mut child, "openai/reviewer", 100);
    h.child(id, child);
    open(&mut h, "/context");
    h.key(Key::Enter);
    h.key(Key::Down);
    h.key(Key::Enter);
    let frame = h.frame();
    assert!(
        frame.contains("▸ Reviewer") && frame.contains("openai/reviewer"),
        "{frame}"
    );
    assert!(!frame.contains("✓ main"), "{frame}");
}

#[test]
fn usage_context_can_inspect_a_child_without_moving_usage_away_from_main() {
    let mut h = UiHarness::new();
    let root = Session::default();
    let id = h.root(root.clone());
    let mut child = viewport_child(&root, "Reviewer");
    report(&mut child, "openai/reviewer", 100);
    let child_id = h.child(id, child);
    open(&mut h, "/context");
    h.key(Key::Enter);
    h.frame();
    h.key(Key::Down);
    h.key(Key::Enter);
    let frame = h.frame();
    assert!(frame.contains("openai/reviewer"), "{frame}");
    h.update_child(child_id, |child| report(child, "openai/next", 120));
    assert!(h.frame().contains("openai/next"));
    h.key(Key::Tab);
    let running = h.frame();
    assert!(
        running.contains("Usage by model") && running.contains("openai/reviewer"),
        "{running}"
    );
    h.key(Key::Tab);
    let mut settled = h.sessions[&child_id].clone();
    let child = &mut settled;
    miso_core::types::apply_decider(child, |child| {
        child.settle_delegation(miso_core::types::RunOutcome::Completed {
            response: "done".into(),
        })
    })
    .unwrap();
    h.child(id, settled.clone());
    h.model.update_published(|root| {
        assert!(miso_core::types::apply_certain_decider(root, |s| s.import_child_result(&settled)));
    });
    h.key(Key::Tab);
    assert_eq!(h.frame(), running);
    h.key(Key::Tab);
    assert!(h.frame().contains("openai/next"));
    h.root(Session::default());
    assert!(h.frame().contains("▸ main"));
}
