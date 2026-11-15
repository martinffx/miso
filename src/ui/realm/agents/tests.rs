use super::*;
use crate::agent::protocol::AgentError;
use crate::agent::types::Item;
use crate::agent::types::{
    AssignmentProvenance, AssistantTurn, DelegatedAssignment, DelegationMetadata, ToolItem,
    ToolItemStatus, TurnStatus,
};
use crate::ui::views::{AgentBlocksProps, AgentBlocksView, InspectorView, tool_progress_output};
use ratatui::text::Line;
use std::sync::Arc;
use tuirealm::event::{Key, KeyModifiers};

fn timestamp() -> chrono::DateTime<chrono::Utc> {
    chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap()
}

fn key_event(code: Key) -> tuirealm::event::KeyEvent {
    tuirealm::event::KeyEvent {
        code,
        modifiers: KeyModifiers::NONE,
    }
}

fn key_event_with_modifiers(code: Key, modifiers: KeyModifiers) -> tuirealm::event::KeyEvent {
    tuirealm::event::KeyEvent { code, modifiers }
}

fn child_with_outcome(root: &Session, definition: &str, outcome: Option<RunOutcome>) -> Session {
    Session::delegated(
        Default::default(),
        DelegationMetadata::new(
            root.id(),
            "spawn".into(),
            definition.into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "assignment".into(),
            },
            format!("{definition} label"),
        )
        .with_outcome(outcome),
    )
}

/// A clone of `session` with its delegation outcome replaced, keeping
/// the same session id — the shape a later published version of the
/// same child actually arrives in (never a fresh, differently-id'd
/// `Session`).
fn with_outcome(session: &Session, outcome: Option<RunOutcome>) -> Session {
    let metadata = session
        .delegation()
        .expect("session under test is always delegated")
        .clone()
        .with_outcome(outcome);
    Session::delegated_from(session.clone(), metadata)
}

fn assistant_turn_with_tool(item_id: uuid::Uuid, status: ToolItemStatus) -> Turn {
    Turn::Assistant(AssistantTurn::for_test(
        TurnStatus::Streaming,
        timestamp(),
        vec![Item::Tool(
            ToolItem::fixture("shell", "{}", status, None).with_id(item_id),
        )],
    ))
}

fn line_text(line: &Line<'_>) -> String {
    line.spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect::<Vec<_>>()
        .join("")
}

/// The rows the agent blocks draw for the children `root` lists, within `height` rows.
fn viewport_rows(
    views: &AgentViews,
    root: &Session,
    theme: &UiTheme,
    width: u16,
    height: u16,
) -> Vec<Line<'static>> {
    let mut view = AgentBlocksView::default();
    let props = AgentBlocksProps::new(
        root.live().children().clone(),
        views.hidden(),
        views.delivered(),
        0,
        width,
        theme,
    );
    view.desired_height(&props, height);
    view.lines(height)
}

fn viewport_text(views: &AgentViews, root: &Session, theme: &UiTheme) -> String {
    viewport_rows(views, root, theme, 80, 10)
        .iter()
        .map(line_text)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Plays the root: lists `child` in its live state as the Agent publishes it, then has the
/// views read the listing. Reports whether the views changed.
fn publish(views: &mut AgentViews, root: &mut Session, child: Session) -> bool {
    root.live_mut().put_child(child);
    views.sync(root.live().children())
}

// -- sync --------------------------------------------------

#[test]
fn sync_first_snapshot_updates_without_settling() {
    let mut root = Session::new();
    let child = child_with_outcome(&root, "general", None);
    let mut views = AgentViews::default();

    let change = publish(&mut views, &mut root, child);

    assert!(change);
}

#[test]
fn sync_ignores_a_session_without_delegation_and_viewport_stays_renderable() {
    let mut views = AgentViews::default();
    let mut root = Session::new();
    let not_a_child = Session::new();

    let change = publish(&mut views, &mut root, not_a_child);

    assert!(!change);
    assert!(!views.has_children());
    assert!(viewport_rows(&views, &root, &UiTheme::default(), 80, 10).is_empty());
}

#[test]
fn sync_settling_snapshot_moves_the_child_to_awaiting_delivery() {
    let mut root = Session::new();
    let running = child_with_outcome(&root, "general", None);
    let mut views = AgentViews::default();
    publish(&mut views, &mut root, running.clone());

    let settled = with_outcome(
        &running,
        Some(RunOutcome::Completed {
            response: "done".into(),
        }),
    );
    let change = publish(&mut views, &mut root, settled);

    assert!(change);
    assert!(
        viewport_text(&views, &root, &UiTheme::default()).contains("general"),
        "a settled-but-undelivered child must still show"
    );
}

#[test]
fn sync_stale_snapshot_after_settlement_is_ignored() {
    let mut root = Session::new();
    let settled = child_with_outcome(
        &root,
        "general",
        Some(RunOutcome::Completed {
            response: "done".into(),
        }),
    );
    let stale = with_outcome(&settled, None);
    let mut views = AgentViews::default();
    publish(&mut views, &mut root, settled);

    let change = publish(&mut views, &mut root, stale);

    assert!(!change);
}

#[test]
fn sync_session_listed_under_another_id_is_ignored() {
    let root = Session::new();
    let child = child_with_outcome(&root, "general", None);
    let mut views = AgentViews::default();
    let listed: imbl::Vector<_> = [(uuid::Uuid::new_v4(), child)].into_iter().collect();

    let change = views.sync(&listed);

    assert!(!change);
    assert!(!views.has_children());
}

fn progress_of(text: &str) -> crate::tool::context::ToolProgress {
    crate::tool::context::ToolProgress {
        text: text.into(),
        data: None,
    }
}

#[test]
fn sync_tool_progress_for_a_running_tool_updates_without_settling() {
    let mut root = Session::new();
    let item_id = uuid::Uuid::new_v4();
    let mut child = child_with_outcome(&root, "general", None);
    child
        .turns_mut_for_test()
        .push(assistant_turn_with_tool(item_id, ToolItemStatus::Running));
    let id = child.id();
    let mut views = AgentViews::default();
    publish(&mut views, &mut root, child.clone());

    child
        .live_mut()
        .set_tool_progress(item_id, progress_of("output"));
    let change = publish(&mut views, &mut root, child);

    assert!(change);
    let shown = tool_progress_output(&views.children[&id].session);
    assert_eq!(shown.len(), 1);
    assert!(shown.contains_key(&item_id));
}

#[test]
fn sync_tool_progress_for_a_tool_that_is_not_running_is_ignored() {
    let mut root = Session::new();
    let item_id = uuid::Uuid::new_v4();
    let mut child = child_with_outcome(&root, "general", None);
    child
        .live_mut()
        .set_tool_progress(item_id, progress_of("output"));
    let id = child.id();
    let mut views = AgentViews::default();

    publish(&mut views, &mut root, child);

    assert!(tool_progress_output(&views.children[&id].session).is_empty());
}

#[test]
fn sync_error_updates_without_settling() {
    let mut root = Session::new();
    let mut child = child_with_outcome(&root, "general", None);
    let id = child.id();
    let mut views = AgentViews::default();
    publish(&mut views, &mut root, child.clone());

    child.live_mut().set_error(AgentError::Other("boom".into()));
    let change = publish(&mut views, &mut root, child);

    assert!(change);
    assert!(views.children[&id].outcome().is_none());
}

#[test]
fn sync_with_no_children_listed_tracks_none() {
    // An error for a child the root never listed has nowhere to show: neither the picker nor
    // the inspector can reach a child with no known session.
    let mut views = AgentViews::default();

    let change = views.sync(&imbl::Vector::new());

    assert!(!change);
    assert!(!views.has_children());
    assert!(views.picker_items().is_empty());
}

#[test]
fn sync_an_unchanged_listing_reports_no_change() {
    let mut root = Session::new();
    let child = child_with_outcome(&root, "general", None);
    let mut views = AgentViews::default();
    assert!(publish(&mut views, &mut root, child.clone()));

    assert!(!publish(&mut views, &mut root, child));
}

/// The rows of the inspector drawn at 80x24, or `None` if it is not open.
fn inspector_rows(views: &AgentViews) -> Option<Vec<String>> {
    use ratatui::{Terminal, backend::TestBackend};
    let props = views.inspector_props(80, 0, &UiTheme::default())?;
    let mut inspector = InspectorView::default();
    inspector.apply_props(props);
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
    terminal
        .draw(|frame| inspector.draw(0, frame.area(), frame))
        .unwrap();
    let buffer = terminal.backend().buffer();
    Some(
        (0..24)
            .map(|y| {
                (0..80)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect(),
    )
}

fn open_inspector_error(views: &mut AgentViews, id: uuid::Uuid) -> Option<String> {
    views.open_inspector(id);
    let rows = inspector_rows(views)?;
    views.close_inspector();
    rows.into_iter().rfind(|row| !row.is_empty())
}

// -- delivery transitions -------------------------------------------

#[test]
fn delivery_advances_running_to_awaiting_delivery_to_delivered() {
    let mut root = Session::new();
    let running = child_with_outcome(&root, "general", None);
    let mut views = AgentViews::default();

    // Running: still executing, so it's visible in the live viewport.
    publish(&mut views, &mut root, running.clone());
    assert!(viewport_text(&views, &root, &UiTheme::default()).contains("general"));

    // Running -> settled but undelivered: the child's own snapshot settles,
    // but the root hasn't shown the result yet, so it stays visible.
    let settled = with_outcome(
        &running,
        Some(RunOutcome::Completed {
            response: "done".into(),
        }),
    );
    let change = publish(&mut views, &mut root, settled.clone());
    assert!(change);
    assert!(
        viewport_text(&views, &root, &UiTheme::default()).contains("general"),
        "a settled-but-undelivered child must still show"
    );

    // Settled -> delivered: the root's own snapshot now
    // carries the `DelegatedResult` turn.
    let mut delivered_root = root.clone();
    assert!(delivered_root.import_child_result(&settled));
    views.record_delivered_results(&delivered_root);
    assert!(
        !viewport_text(&views, &root, &UiTheme::default()).contains("general"),
        "a delivered child must drop out of the live viewport"
    );

    // The child is still fully known: the picker keeps it, with its
    // settled status, even once delivered.
    let items = views.picker_items();
    assert_eq!(items.len(), 1);
    assert!(items[0].description.contains("completed"));
}

#[test]
fn delivery_never_regresses_on_a_repeated_delivered_snapshot() {
    let mut root = Session::new();
    let running = child_with_outcome(&root, "general", None);
    let mut views = AgentViews::default();
    publish(&mut views, &mut root, running.clone());
    let settled = with_outcome(
        &running,
        Some(RunOutcome::Completed {
            response: "done".into(),
        }),
    );
    publish(&mut views, &mut root, settled.clone());
    let mut delivered_root = root.clone();
    assert!(delivered_root.import_child_result(&settled));
    views.record_delivered_results(&delivered_root);
    assert!(!viewport_text(&views, &root, &UiTheme::default()).contains("general"));

    // A later version of the same settled child must not move it back to
    // undelivered (and so back into the live viewport).
    let mut resent = settled;
    resent
        .live_mut()
        .set_error(AgentError::Other("later".into()));
    let change = publish(&mut views, &mut root, resent);
    assert!(change);
    assert!(
        !viewport_text(&views, &root, &UiTheme::default()).contains("general"),
        "a delivered child must not reappear on a repeated settled snapshot"
    );
}

#[test]
fn delivery_can_jump_straight_to_delivered_on_a_root_first_race() {
    // The root's published Session can, in principle, already show
    // the `DelegatedResult` turn before that child's own settling
    // version is processed. Delivery must still be recorded,
    // and stay recorded.
    let mut root = Session::new();
    let running = child_with_outcome(&root, "general", None);
    let mut views = AgentViews::default();
    publish(&mut views, &mut root, running.clone());
    assert!(viewport_text(&views, &root, &UiTheme::default()).contains("general"));

    let settled = with_outcome(
        &running,
        Some(RunOutcome::Completed {
            response: "done".into(),
        }),
    );
    let mut delivered_root = root.clone();
    assert!(delivered_root.import_child_result(&settled));
    views.record_delivered_results(&delivered_root);

    assert!(!viewport_text(&views, &root, &UiTheme::default()).contains("general"));
}

// -- inspect_key ----------------------------------------------------

#[test]
fn inspect_key_without_an_open_inspector_is_none() {
    let mut views = AgentViews::default();

    assert_eq!(views.inspect_key(key_event(Key::Esc)), InspectAction::None);
}

#[test]
fn inspect_key_esc_closes_the_inspector() {
    let mut views = AgentViews::default();
    views.open_inspector(uuid::Uuid::new_v4());

    let action = views.inspect_key(key_event(Key::Esc));

    assert_eq!(action, InspectAction::Close);
    assert!(!views.is_inspecting());
}

#[test]
fn inspect_key_ctrl_c_requests_cancel_without_closing() {
    let mut views = AgentViews::default();
    let id = uuid::Uuid::new_v4();
    views.open_inspector(id);

    let action = views.inspect_key(key_event_with_modifiers(
        Key::Char('c'),
        KeyModifiers::CONTROL,
    ));

    assert_eq!(action, InspectAction::Cancel(id));
    assert!(views.is_inspecting());
}

#[test]
fn inspect_key_scroll_keys_leave_the_inspector_open_and_need_no_action() {
    let mut views = AgentViews::default();
    views.open_inspector(uuid::Uuid::new_v4());

    for key in [
        Key::Up,
        Key::Down,
        Key::PageUp,
        Key::PageDown,
        Key::Home,
        Key::End,
    ] {
        assert_eq!(views.inspect_key(key_event(key)), InspectAction::None);
        assert!(views.is_inspecting());
    }
}

#[test]
fn inspect_key_right_cycles_to_the_next_sibling_by_launch_order() {
    let mut root = Session::new();
    let first = child_with_outcome(&root, "first-agent", None);
    let second = child_with_outcome(&root, "second-agent", None);
    let mut views = AgentViews::default();
    publish(&mut views, &mut root, first.clone());
    publish(&mut views, &mut root, second.clone());
    views.open_inspector(first.id());

    let action = views.inspect_key(key_event(Key::Right));

    assert_eq!(action, InspectAction::None);
    let rows = inspector_rows(&views).expect("inspector is open");
    assert!(rows[0].contains("second-agent"));
}

// -- inspector rows --------------------------------------------------

#[test]
fn inspector_rows_is_none_when_nothing_is_open() {
    let views = AgentViews::default();

    assert!(inspector_rows(&views).is_none());
}

#[test]
fn inspector_rows_surfaces_a_stored_error_for_a_known_child() {
    let mut root = Session::new();
    let mut child = child_with_outcome(&root, "general", None);
    let id = child.id();
    let mut views = AgentViews::default();
    publish(&mut views, &mut root, child.clone());
    child.live_mut().set_error(AgentError::Other("boom".into()));
    publish(&mut views, &mut root, child);

    let error_line = open_inspector_error(&mut views, id);

    assert!(
        error_line.is_some_and(|line| line.contains("boom")),
        "a known child's error should surface in its inspector frame"
    );
}

// -- picker_items -----------------------------------------------------

#[test]
fn picker_items_orders_by_launch_and_reports_hidden_visible_status() {
    let mut root = Session::new();
    let first = child_with_outcome(&root, "first-agent", None);
    let second = child_with_outcome(&root, "second-agent", None);
    let mut views = AgentViews::default();
    // Apply out of launch order to prove `picker_items` sorts by
    // assignment order rather than by insertion/iteration order.
    publish(&mut views, &mut root, second.clone());
    publish(&mut views, &mut root, first.clone());

    let items = views.picker_items();

    assert_eq!(
        items
            .iter()
            .map(|item| item.value.clone())
            .collect::<Vec<_>>(),
        vec![second.id().to_string(), first.id().to_string()],
    );
    assert!(items[0].description.contains("visible"));

    assert!(views.toggle_hidden(second.id()));
    let items = views.picker_items();
    assert!(items[0].description.contains("hidden"));
}

#[test]
fn picker_items_report_outcome_status_once_settled() {
    let mut root = Session::new();
    let child = child_with_outcome(&root, "general", None);
    let mut views = AgentViews::default();
    publish(&mut views, &mut root, child.clone());
    let settled = with_outcome(
        &child,
        Some(RunOutcome::Failed {
            error: "boom".into(),
            incomplete_response: "partial".into(),
        }),
    );
    publish(&mut views, &mut root, settled);

    let items = views.picker_items();

    assert_eq!(items.len(), 1);
    assert!(items[0].description.contains("failed"));
    assert!(!items[0].description.contains("Space toggle"));
}

// -- launch order -------------------------------------------------------

#[test]
fn launch_seq_reflects_insertion_order_and_stays_stable_across_updates() {
    let mut root = Session::new();
    let first = child_with_outcome(&root, "first-agent", None);
    let second = child_with_outcome(&root, "second-agent", None);
    let mut views = AgentViews::default();
    publish(&mut views, &mut root, first.clone());
    publish(&mut views, &mut root, second.clone());

    // Re-applying a snapshot for `first` (already tracked) must not
    // reassign its launch order to a later sequence number.
    publish(&mut views, &mut root, first.clone());

    let items = views.picker_items();
    assert_eq!(
        items
            .iter()
            .map(|item| item.value.clone())
            .collect::<Vec<_>>(),
        vec![first.id().to_string(), second.id().to_string()],
    );
}

// -- render cache -------------------------------------------------------

#[test]
fn render_cache_is_invalidated_by_a_new_session_version_and_by_tool_progress() {
    let mut root = Session::new();
    let item_id = uuid::Uuid::new_v4();
    let mut child = child_with_outcome(&root, "general", None);
    child
        .turns_mut_for_test()
        .push(assistant_turn_with_tool(item_id, ToolItemStatus::Running));
    let id = child.id();
    let theme = UiTheme::default();
    let mut views = AgentViews::default();
    let mut blocks = AgentBlocksView::default();
    let mut draw = |views: &AgentViews, root: &Session, tick: usize| {
        let props = AgentBlocksProps::new(
            root.live().children().clone(),
            views.hidden(),
            views.delivered(),
            tick,
            80,
            &theme,
        );
        blocks.desired_height(&props, 10);
        blocks.rendered_for_test(id).expect("child rendered")
    };
    publish(&mut views, &mut root, child.clone());
    let first = draw(&views, &root, 0);

    // The same Session and an idle tick reuse the render.
    publish(&mut views, &mut root, child.clone());
    assert!(Arc::ptr_eq(&first, &draw(&views, &root, 3)));

    // New tool progress in the child's Session invalidates it.
    child
        .live_mut()
        .set_tool_progress(item_id, progress_of("output"));
    publish(&mut views, &mut root, child.clone());
    let second = draw(&views, &root, 0);
    assert!(
        !Arc::ptr_eq(&first, &second),
        "a new ToolProgress must invalidate the cached render"
    );

    child
        .live_mut()
        .set_error(AgentError::Other("changed".into()));
    publish(&mut views, &mut root, child);
    assert!(
        !Arc::ptr_eq(&second, &draw(&views, &root, 0)),
        "a new Session version must invalidate the cached render"
    );
}

// -- viewport rows -----------------------------------------------------

#[test]
fn viewport_rows_is_empty_for_zero_width_or_height() {
    let views = AgentViews::default();
    let root = Session::new();
    let theme = UiTheme::default();

    assert!(viewport_rows(&views, &root, &theme, 0, 10).is_empty());
    assert!(viewport_rows(&views, &root, &theme, 80, 0).is_empty());
}

#[test]
fn viewport_rows_orders_running_children_by_launch_and_skips_hidden() {
    let mut root = Session::new();
    let theme = UiTheme::default();
    let first = child_with_outcome(&root, "first-agent", None);
    let second = child_with_outcome(&root, "second-agent", None);
    let hidden = child_with_outcome(&root, "hidden-agent", None);
    let mut views = AgentViews::default();
    // `second` is applied first, so it launches first and must render first.
    publish(&mut views, &mut root, second.clone());
    publish(&mut views, &mut root, first.clone());
    publish(&mut views, &mut root, hidden.clone());
    assert!(views.toggle_hidden(hidden.id()));

    let text = viewport_text(&views, &root, &theme);

    assert!(
        !text.contains("hidden-agent"),
        "hidden child must not render:\n{text}"
    );
    let second_pos = text.find("second-agent").expect("second agent present");
    let first_pos = text.find("first-agent").expect("first agent present");
    assert!(
        second_pos < first_pos,
        "children must render in launch order:\n{text}"
    );
}

#[test]
fn record_delivered_results_lets_a_settled_childs_result_drop_from_the_viewport() {
    let mut root = Session::new();
    let theme = UiTheme::default();
    let child = child_with_outcome(&root, "general", None);
    let mut views = AgentViews::default();
    publish(&mut views, &mut root, child.clone());
    let settled = with_outcome(
        &child,
        Some(RunOutcome::Completed {
            response: "done".into(),
        }),
    );
    let change = publish(&mut views, &mut root, settled.clone());
    assert!(change);

    let before = viewport_text(&views, &root, &theme);
    assert!(
        before.contains("general"),
        "freshly settled child should still show until delivered:\n{before}"
    );

    let mut delivered_root = root.clone();
    assert!(delivered_root.import_child_result(&settled));
    views.record_delivered_results(&delivered_root);

    let after = viewport_text(&views, &root, &theme);
    assert!(
        !after.contains("general"),
        "delivered child must drop out once reconciled:\n{after}"
    );
}

#[test]
fn a_child_first_seen_already_settled_is_never_shown_as_undelivered() {
    let mut root = Session::new();
    let settled = child_with_outcome(
        &root,
        "general",
        Some(RunOutcome::Completed {
            response: "done".into(),
        }),
    );
    let mut views = AgentViews::default();

    assert!(publish(&mut views, &mut root, settled.clone()));

    let text = viewport_text(&views, &root, &UiTheme::default());
    assert!(
        !text.contains("general"),
        "a first-seen-settled child has no running or awaiting-delivery block:\n{text}"
    );
    let items = views.picker_items();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].value, settled.id().to_string());
}

#[test]
fn inspector_props_ignore_the_tick_for_a_settled_child_and_keep_it_for_a_running_one() {
    let mut root = Session::new();
    let theme = UiTheme::default();
    let running = child_with_outcome(&root, "general", None);
    let settled = child_with_outcome(
        &root,
        "done-agent",
        Some(RunOutcome::Completed {
            response: "done".into(),
        }),
    );
    let mut views = AgentViews::default();
    publish(&mut views, &mut root, running.clone());
    publish(&mut views, &mut root, settled.clone());

    views.open_inspector(settled.id());
    let at_0 = views.inspector_props(80, 0, &theme).unwrap();
    let at_2 = views.inspector_props(80, 2, &theme).unwrap();
    assert!(at_0.same(&at_2), "idle ticks must not change settled props");

    views.open_inspector(running.id());
    let at_0 = views.inspector_props(80, 0, &theme).unwrap();
    let at_2 = views.inspector_props(80, 2, &theme).unwrap();
    assert!(!at_0.same(&at_2), "a running child's title pulses");
}

// -- other state ------------------------------------------------------

#[test]
fn clear_resets_child_state_and_reports_whether_the_inspector_was_open() {
    let mut root = Session::new();
    let child = child_with_outcome(&root, "general", None);
    let mut views = AgentViews::default();
    publish(&mut views, &mut root, child.clone());
    views.open_inspector(child.id());

    assert!(views.clear());

    assert!(!views.is_inspecting());
    assert!(!views.has_children());
    assert!(views.picker_items().is_empty());
}

#[test]
fn clear_reports_false_when_no_inspector_was_open() {
    let mut views = AgentViews::default();

    assert!(!views.clear());
}

#[test]
fn clear_resets_launch_order_for_the_next_session() {
    let mut root = Session::new();
    let first = child_with_outcome(&root, "first-agent", None);
    let mut views = AgentViews::default();
    publish(&mut views, &mut root, first);
    views.clear();

    // A fresh root lists no children of the old one.
    let mut root = Session::new();
    let after_clear = child_with_outcome(&root, "after-clear", None);
    publish(&mut views, &mut root, after_clear.clone());

    assert_eq!(
        views.children.get(&after_clear.id()).unwrap().launch_seq,
        0,
        "the first child of a fresh session should start launch order at zero again"
    );
}

#[test]
fn toggle_hidden_only_affects_a_still_running_child() {
    let mut root = Session::new();
    let running = child_with_outcome(&root, "general", None);
    let settled = child_with_outcome(
        &root,
        "done",
        Some(RunOutcome::Completed {
            response: "done".into(),
        }),
    );
    let mut views = AgentViews::default();
    publish(&mut views, &mut root, running.clone());
    publish(&mut views, &mut root, settled.clone());

    assert!(views.toggle_hidden(running.id()));
    assert!(!views.toggle_hidden(settled.id()));
    assert!(!views.toggle_hidden(uuid::Uuid::new_v4()));
}

#[test]
fn session_label_reads_the_current_delegation_label() {
    let mut root = Session::new();
    let child = child_with_outcome(&root, "general", None);
    let mut views = AgentViews::default();

    assert_eq!(views.session_label(child.id()), None);

    publish(&mut views, &mut root, child.clone());

    assert_eq!(views.session_label(child.id()), Some("general label"));
}
