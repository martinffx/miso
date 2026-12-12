use super::*;
use crate::agent::protocol::AgentError;
use crate::agent::types::{RunOutcome, Session};
use crate::identity::Same;
use crate::ui::realm::components::agent_rows::agent_rows_props;
use crate::ui::store::test_support::{
    LiveFixture, child_with_outcome, deliver, publish_child, with_outcome,
};
use crate::ui::store::ui::{inspected, verbosity};
use crate::ui::views::{AgentRowsView, InspectorView};
use ratatui::text::Line;
use std::sync::Arc;

/// The Agent Store behind a fake Agent, and a UI Store: what the drawing reads.
struct World {
    fixture: LiveFixture,
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
}

impl World {
    fn new() -> Self {
        let fixture = LiveFixture::new();
        let mut store = fixture.store();
        store.pin_root();
        Self {
            fixture,
            agent: Shared::new(store),
            ui: Shared::default(),
        }
    }

    fn root(&self) -> Session {
        self.fixture.live.session().clone()
    }

    /// A running child of the root.
    fn child(&self, definition: &str) -> Session {
        child_with_outcome(&self.root(), definition, None)
    }

    /// The Agent lists `child`; the store reads it. Reports whether the children changed.
    fn publish(&mut self, child: Session) -> bool {
        publish_child(&mut self.fixture, &mut self.agent.borrow_mut(), child)
    }

    /// The Agent's root delivers `settled`'s result.
    fn deliver(&mut self, settled: &Session) {
        deliver(&mut self.fixture, &mut self.agent.borrow_mut(), settled);
    }

    fn toggle_hidden(&self, id: uuid::Uuid) -> bool {
        toggle_hidden(&self.agent, &self.ui, id)
    }

    fn picker_items(&self) -> Vec<PickerItem> {
        let agent = self.agent.borrow();
        self.ui
            .borrow()
            .select(|ui| picker_items(agent.state(), ui))
    }

    fn inspect(&self, id: uuid::Uuid) {
        self.ui.borrow_mut().dispatch(UiAction::Inspect(Some(id)));
    }

    fn inspector_props(&self, tick: usize) -> Option<InspectorProps> {
        let viewed = self.ui.borrow().select(inspected);
        inspector_props(
            self.agent.borrow().state(),
            viewed,
            80,
            tick,
            &UiTheme::default(),
            self.ui.borrow().select(verbosity),
        )
    }
}

fn line_text(line: &Line<'_>) -> String {
    line.spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect::<Vec<_>>()
        .join("")
}

/// The rows the agent blocks draw for the children the root lists, within `height` rows.
fn viewport_rows(world: &World, theme: &UiTheme, width: u16, height: u16) -> Vec<Line<'static>> {
    let mut view = AgentRowsView::default();
    let props = agent_rows_props(&world.agent, &world.ui, 0, width, theme);
    view.desired_height(&props, height);
    view.lines(height)
}

fn viewport_text(world: &World) -> String {
    viewport_rows(world, &UiTheme::default(), 80, 10)
        .iter()
        .map(line_text)
        .collect::<Vec<_>>()
        .join("\n")
}

fn completed() -> Option<RunOutcome> {
    Some(RunOutcome::Completed {
        response: "done".into(),
    })
}

fn values(items: &[PickerItem]) -> Vec<String> {
    items.iter().map(|item| item.value.clone()).collect()
}

// -- viewport -----------------------------------------------------------

#[test]
fn a_session_without_delegation_leaves_the_viewport_empty_and_renderable() {
    let mut world = World::new();

    assert!(!world.publish(Session::new()));

    assert!(viewport_rows(&world, &UiTheme::default(), 80, 10).is_empty());
}

#[test]
fn a_settled_child_leaves_the_viewport_unless_it_is_viewed() {
    let mut world = World::new();
    let running = world.child("general");
    world.publish(running.clone());
    assert!(viewport_text(&world).contains("general"));

    let settled = with_outcome(&running, completed());
    assert!(world.publish(settled.clone()));
    assert!(
        !viewport_text(&world).contains("general"),
        "a settled child that is not viewed has no row"
    );
    world.inspect(settled.id());
    assert!(
        viewport_text(&world).contains("general"),
        "the Viewed Agent keeps its row after settling"
    );
    world.ui.borrow_mut().dispatch(UiAction::Inspect(None));

    world.deliver(&settled);
    assert!(
        !viewport_text(&world).contains("general"),
        "a delivered child must drop out of the live viewport"
    );

    // The child is still fully known: the picker keeps it, with its settled status.
    let items = world.picker_items();
    assert_eq!(items.len(), 1);
    assert!(items[0].description.contains("completed"));
}

#[test]
fn a_delivered_child_does_not_reappear_on_a_repeated_settled_snapshot() {
    let mut world = World::new();
    let running = world.child("general");
    world.publish(running.clone());
    let settled = with_outcome(&running, completed());
    world.publish(settled.clone());
    world.deliver(&settled);
    assert!(!viewport_text(&world).contains("general"));

    let mut resent = settled;
    resent
        .live_mut()
        .set_error(AgentError::Other("later".into()));
    assert!(world.publish(resent));

    assert!(!viewport_text(&world).contains("general"));
}

#[test]
fn delivery_seen_before_the_childs_settling_version_still_drops_it_from_the_viewport() {
    let mut world = World::new();
    let running = world.child("general");
    world.publish(running.clone());
    assert!(viewport_text(&world).contains("general"));

    world.deliver(&with_outcome(&running, completed()));

    assert!(!viewport_text(&world).contains("general"));
}

#[test]
fn a_child_first_seen_already_settled_is_never_shown_as_undelivered() {
    let mut world = World::new();
    let settled = child_with_outcome(&world.root(), "general", completed());

    assert!(world.publish(settled.clone()));

    let text = viewport_text(&world);
    assert!(
        !text.contains("general"),
        "a first-seen-settled child has no running or awaiting-delivery block:\n{text}"
    );
    assert_eq!(
        values(&world.picker_items()),
        vec![settled.id().to_string()]
    );
}

#[test]
fn viewport_rows_is_empty_for_zero_width_or_height() {
    let world = World::new();
    let theme = UiTheme::default();

    assert!(viewport_rows(&world, &theme, 0, 10).is_empty());
    assert!(viewport_rows(&world, &theme, 80, 0).is_empty());
}

#[test]
fn viewport_rows_orders_running_children_by_launch() {
    let mut world = World::new();
    let (first, second) = (world.child("first-agent"), world.child("second-agent"));
    // `second` is listed first, so it launches first and must render first.
    world.publish(second);
    world.publish(first);

    let text = viewport_text(&world);

    let second_pos = text.find("second-agent").expect("second agent present");
    let first_pos = text.find("first-agent").expect("first agent present");
    assert!(
        second_pos < first_pos,
        "children must render in launch order:\n{text}"
    );
}

// -- agent_rows ---------------------------------------------------------

fn row_ids(world: &World) -> Vec<uuid::Uuid> {
    let viewed = world.ui.borrow().select(inspected);
    agent_rows(world.agent.borrow().state(), viewed)
}

#[test]
fn agent_rows_lists_children_in_launch_order() {
    let mut world = World::new();
    let (first, second) = (world.child("first"), world.child("second"));
    world.publish(second.clone());
    world.publish(first.clone());

    assert_eq!(row_ids(&world), vec![second.id(), first.id()]);
}

#[test]
fn a_settled_child_that_is_not_viewed_has_no_row() {
    let mut world = World::new();
    let (running, done) = (world.child("running"), world.child("done"));
    world.publish(done.clone());
    world.publish(running.clone());
    world.publish(with_outcome(&done, completed()));

    assert_eq!(row_ids(&world), vec![running.id()]);
}

#[test]
fn a_viewed_child_that_finishes_keeps_its_index() {
    let mut world = World::new();
    let (first, second, third) = (world.child("a"), world.child("b"), world.child("c"));
    for child in [&first, &second, &third] {
        world.publish(child.clone());
    }
    world.inspect(second.id());
    assert_eq!(row_ids(&world), vec![first.id(), second.id(), third.id()]);

    world.publish(with_outcome(&second, completed()));

    assert_eq!(row_ids(&world), vec![first.id(), second.id(), third.id()]);
}

#[test]
fn a_finished_child_opened_from_the_picker_sits_at_its_launch_position() {
    let mut world = World::new();
    let (first, second, third) = (world.child("a"), world.child("b"), world.child("c"));
    for child in [&first, &second, &third] {
        world.publish(child.clone());
    }
    world.publish(with_outcome(&second, completed()));
    assert_eq!(row_ids(&world), vec![first.id(), third.id()]);

    world.inspect(second.id());

    assert_eq!(row_ids(&world), vec![first.id(), second.id(), third.id()]);
}

#[test]
fn render_cache_is_invalidated_by_a_new_session_version_and_by_tool_progress() {
    let mut world = World::new();
    let item_id = uuid::Uuid::new_v4();
    let mut child = world.child("general");
    child
        .turns_mut_for_test()
        .push(crate::ui::store::test_support::running_tool_turn(item_id));
    let id = child.id();
    let theme = UiTheme::default();
    let mut blocks = AgentRowsView::default();
    let mut draw = |world: &World, tick: usize| {
        let props = agent_rows_props(&world.agent, &world.ui, tick, 80, &theme);
        blocks.desired_height(&props, 10);
        blocks.rendered_for_test(id).expect("child rendered")
    };
    world.publish(child.clone());
    let first = draw(&world, 0);

    // The same Session and an idle tick reuse the render.
    world.publish(child.clone());
    assert!(Arc::ptr_eq(&first, &draw(&world, 3)));

    // New tool progress in the child's Session invalidates it.
    child.live_mut().set_tool_progress(
        item_id,
        crate::tool::context::ToolProgress {
            text: "output".into(),
            data: None,
        },
    );
    world.publish(child.clone());
    let second = draw(&world, 0);
    assert!(
        !Arc::ptr_eq(&first, &second),
        "a new ToolProgress must invalidate the cached render"
    );

    child
        .live_mut()
        .set_error(AgentError::Other("changed".into()));
    world.publish(child);
    assert!(
        !Arc::ptr_eq(&second, &draw(&world, 0)),
        "a new Session version must invalidate the cached render"
    );
}

// -- inspector ----------------------------------------------------------

/// The rows of the inspector drawn at 80x24, or `None` if it is not open.
fn inspector_rows(world: &World) -> Option<Vec<String>> {
    use ratatui::{Terminal, backend::TestBackend};
    let props = world.inspector_props(0)?;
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

#[test]
fn inspector_rows_is_none_when_nothing_is_open() {
    assert!(inspector_rows(&World::new()).is_none());
}

#[test]
fn inspector_rows_surfaces_a_stored_error_for_a_known_child() {
    let mut world = World::new();
    let mut child = world.child("general");
    let id = child.id();
    world.publish(child.clone());
    child.live_mut().set_error(AgentError::Other("boom".into()));
    world.publish(child);

    world.inspect(id);
    let rows = inspector_rows(&world).expect("inspector is open");

    let error_line = rows.into_iter().rfind(|row| !row.is_empty());
    assert!(
        error_line.is_some_and(|line| line.contains("boom")),
        "a known child's error should surface in its inspector frame"
    );
}

#[test]
fn inspector_props_ignore_the_tick_for_a_settled_child_and_keep_it_for_a_running_one() {
    let mut world = World::new();
    let running = world.child("general");
    let settled = child_with_outcome(&world.root(), "done-agent", completed());
    world.publish(running.clone());
    world.publish(settled.clone());

    world.inspect(settled.id());
    let at_0 = world.inspector_props(0).unwrap();
    let at_2 = world.inspector_props(2).unwrap();
    assert!(at_0.same(&at_2), "idle ticks must not change settled props");

    world.inspect(running.id());
    let at_0 = world.inspector_props(0).unwrap();
    let at_2 = world.inspector_props(2).unwrap();
    assert!(!at_0.same(&at_2), "a running child's title pulses");
}

#[test]
fn a_sibling_wraps_around_launch_order_in_both_directions() {
    let mut world = World::new();
    let (first, second) = (world.child("first-agent"), world.child("second-agent"));
    world.publish(first.clone());
    world.publish(second.clone());
    let agent = world.agent.borrow();

    assert_eq!(sibling(agent.state(), first.id(), true), Some(second.id()));
    assert_eq!(sibling(agent.state(), second.id(), true), Some(first.id()));
    assert_eq!(sibling(agent.state(), first.id(), false), Some(second.id()));
    assert_eq!(sibling(agent.state(), uuid::Uuid::new_v4(), true), None);
}

// -- picker items ---------------------------------------------------------

#[test]
fn picker_items_is_empty_without_children() {
    assert!(World::new().picker_items().is_empty());
}

#[test]
fn picker_items_orders_by_launch_and_reports_hidden_visible_status() {
    let mut world = World::new();
    let (first, second) = (world.child("first-agent"), world.child("second-agent"));
    // Listed out of id order to prove the rows follow launch order.
    world.publish(second.clone());
    world.publish(first.clone());

    let items = world.picker_items();

    assert_eq!(
        values(&items),
        vec![second.id().to_string(), first.id().to_string()]
    );
    assert!(items[0].description.contains("visible"));

    assert!(world.toggle_hidden(second.id()));
    assert!(world.picker_items()[0].description.contains("hidden"));
}

#[test]
fn picker_items_report_outcome_status_once_settled() {
    let mut world = World::new();
    let child = world.child("general");
    world.publish(child.clone());
    world.publish(with_outcome(
        &child,
        Some(RunOutcome::Failed {
            error: "boom".into(),
            incomplete_response: "partial".into(),
        }),
    ));

    let items = world.picker_items();

    assert_eq!(items.len(), 1);
    assert!(items[0].description.contains("failed"));
    assert!(!items[0].description.contains("Space toggle"));
}

#[test]
fn toggle_hidden_only_affects_a_still_running_child() {
    let mut world = World::new();
    let running = world.child("general");
    let settled = child_with_outcome(&world.root(), "done", completed());
    world.publish(running.clone());
    world.publish(settled.clone());

    assert!(world.toggle_hidden(running.id()));
    assert!(!world.toggle_hidden(settled.id()));
    assert!(!world.toggle_hidden(uuid::Uuid::new_v4()));
}
