use super::*;
use crate::agent::protocol::Action;
use tuirealm::event::{KeyEvent, KeyModifiers};

fn inspector() -> AgentInspector {
    AgentInspector::new(
        Shared::new(crate::ui::store::test_support::detached()),
        Shared::default(),
    )
}

fn key(code: Key) -> Event<NoUserEvent> {
    Event::Keyboard(KeyEvent::new(code, KeyModifiers::NONE))
}

/// What the Agents picker does on Enter: asks the UI Store to show `child`.
fn open(inspector: &mut AgentInspector, child: uuid::Uuid) {
    inspector
        .ui
        .borrow_mut()
        .dispatch(UiAction::Inspect(Some(child)));
}

#[test]
fn scroll_keys_scroll_without_a_message() {
    let mut viewer = on_a_long_transcript();
    let following = viewer.body(12);
    assert_eq!(viewer.inspector.on(&key(Key::PageUp)), None);
    assert_ne!(viewer.body(12), following, "a page up scrolls");
}

#[test]
fn esc_closes_the_inspector_through_the_ui_store() {
    let mut inspector = inspector();
    let viewed = uuid::Uuid::new_v4();
    open(&mut inspector, viewed);
    assert_eq!(inspector.ui.borrow().select(inspected), Some(viewed));
    assert_eq!(inspector.on(&key(Key::Esc)), None);
    assert_eq!(inspector.ui.borrow().select(inspected), None);
}

#[test]
fn a_row_key_and_opening_start_following_afresh() {
    let mut viewer = viewer();
    let first = viewer.list("transcript", 30).id();
    viewer.open(first);
    viewer.list("other", 60);
    let body = viewer.body(12);
    assert!(
        shows(&body, "transcript line 30"),
        "opens at the latest: {body:?}"
    );

    // Held, then a row key before the next draw: the next row follows its own end.
    viewer.key(Key::PageUp);
    viewer.key(Key::PageUp);
    viewer.key(Key::Down);
    let body = viewer.body(12);
    assert!(shows(&body, "other line 60"), "{body:?}");

    // Held in one child, then another is opened: it too follows.
    viewer.key(Key::PageUp);
    viewer.open(first);
    let body = viewer.body(12);
    assert!(shows(&body, "transcript line 30"), "{body:?}");
}

#[test]
fn closing_and_opening_the_same_child_again_follows_afresh() {
    let mut viewer = viewer();
    let id = viewer.list("transcript", 60).id();
    viewer.open(id);
    let following = viewer.body(12);
    viewer.key(Key::PageUp);
    let held = viewer.body(12);
    assert_ne!(held, following, "a page up moves the transcript");

    viewer.key(Key::Esc);
    viewer.open(id);

    assert_eq!(viewer.body(12), following);
    viewer.key(Key::PageUp);
    assert_eq!(viewer.body(12), held);
}

/// An inspector over a fake Agent whose root lists two children, `first` launched before
/// `second`; the commands the Agent receives come back on the receiver.
fn with_siblings() -> (
    AgentInspector,
    Shared<UiStore>,
    crate::ui::store::test_support::ActionReceiver,
    [uuid::Uuid; 2],
    crate::ui::store::test_support::LiveFixture,
) {
    use crate::ui::store::test_support::{LiveFixture, child_with_outcome, publish_child};
    let mut fixture = LiveFixture::new();
    let rx = fixture.receiver();
    let mut agent = fixture.store();
    let first = child_with_outcome(fixture.live.session(), "first-agent", None);
    let second = child_with_outcome(fixture.live.session(), "second-agent", None);
    publish_child(&mut fixture, &mut agent, first.clone());
    publish_child(&mut fixture, &mut agent, second.clone());
    let ui = Shared::<UiStore>::default();
    let inspector = AgentInspector::new(Shared::new(agent), ui.clone());
    (inspector, ui, rx, [first.id(), second.id()], fixture)
}

fn viewed(ui: &Shared<UiStore>) -> Option<uuid::Uuid> {
    ui.borrow().select(inspected)
}

fn ctrl_c() -> KeyEvent {
    KeyEvent::new(Key::Char('c'), KeyModifiers::CONTROL)
}

#[test]
fn keys_without_an_open_inspector_do_nothing() {
    let (mut inspector, ui, mut rx, _, _fixture) = with_siblings();

    for key in [
        KeyEvent::new(Key::Esc, KeyModifiers::NONE),
        KeyEvent::new(Key::Down, KeyModifiers::NONE),
        KeyEvent::new(Key::Up, KeyModifiers::NONE),
        ctrl_c(),
    ] {
        inspector.handle_key(key);
    }

    assert_eq!(viewed(&ui), None);
    assert!(rx.try_recv().is_err());
}

#[test]
fn esc_closes_the_inspector() {
    let (mut inspector, ui, _rx, [first, _], _fixture) = with_siblings();
    open(&mut inspector, first);
    assert_eq!(viewed(&ui), Some(first));

    inspector.handle_key(KeyEvent::new(Key::Esc, KeyModifiers::NONE));

    assert_eq!(viewed(&ui), None);
}

#[test]
fn ctrl_c_stops_the_viewed_child_without_closing() {
    let (mut inspector, ui, mut rx, [first, _], _fixture) = with_siblings();
    open(&mut inspector, first);

    inspector.handle_key(ctrl_c());

    assert_eq!(viewed(&ui), Some(first));
    let (session_id, action) = rx.try_recv_to().unwrap();
    assert_eq!(session_id, first);
    assert!(matches!(action, Action::Cancel { .. }));
}

#[test]
fn scroll_keys_leave_the_inspector_open_and_send_nothing() {
    let (mut inspector, ui, mut rx, [first, _], _fixture) = with_siblings();
    open(&mut inspector, first);

    for code in [
        Key::Left,
        Key::Right,
        Key::PageUp,
        Key::PageDown,
        Key::Home,
        Key::End,
    ] {
        assert_eq!(inspector.on(&key(code)), None);
        assert_eq!(viewed(&ui), Some(first));
    }
    assert!(rx.try_recv().is_err());
}

#[test]
fn down_and_up_step_the_rows_and_up_from_the_first_returns_to_the_root() {
    let (mut inspector, ui, _rx, [first, second], _fixture) = with_siblings();
    open(&mut inspector, first);

    inspector.handle_key(KeyEvent::new(Key::Down, KeyModifiers::NONE));
    assert_eq!(viewed(&ui), Some(second));
    inspector.handle_key(KeyEvent::new(Key::Down, KeyModifiers::NONE));
    assert_eq!(viewed(&ui), Some(second), "Down on the last row stays");
    inspector.handle_key(KeyEvent::new(Key::Up, KeyModifiers::NONE));
    assert_eq!(viewed(&ui), Some(first));
    inspector.handle_key(KeyEvent::new(Key::Up, KeyModifiers::NONE));
    assert_eq!(viewed(&ui), None);
}

#[test]
fn left_and_right_do_nothing() {
    let (mut inspector, ui, mut rx, [first, _], _fixture) = with_siblings();
    open(&mut inspector, first);

    for code in [Key::Left, Key::Right] {
        assert_eq!(inspector.on(&key(code)), None);
        assert_eq!(viewed(&ui), Some(first));
    }
    assert!(rx.try_recv().is_err());
}

#[test]
fn up_or_down_from_a_child_without_a_row_returns_to_the_root() {
    for code in [Key::Up, Key::Down] {
        let (mut inspector, ui, _rx, _, _fixture) = with_siblings();
        open(&mut inspector, uuid::Uuid::new_v4());

        inspector.handle_key(KeyEvent::new(code, KeyModifiers::NONE));

        assert_eq!(viewed(&ui), None);
    }
}

/// An inspector over real stores: children whose transcripts are numbered lines, drawn at a
/// width of 40 and the height the test gives each draw.
struct Viewer {
    inspector: AgentInspector,
    ui: Shared<UiStore>,
    agent: Shared<AgentStore>,
    fixture: crate::ui::store::test_support::LiveFixture,
}

fn transcript(prefix: &str, count: usize) -> crate::agent::types::Turn {
    use crate::agent::types::{AssistantTurn, Item, ResponseItem, Turn, TurnStatus};
    let text = (1..=count)
        .map(|line| format!("{prefix} line {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    Turn::Assistant(AssistantTurn::for_test(
        TurnStatus::Finalized,
        chrono::Utc::now(),
        vec![Item::Response(ResponseItem::for_test(&text))],
    ))
}

impl Viewer {
    /// Lists a settled child with `count` lines of `prefix`; returns it as published.
    fn list(&mut self, prefix: &str, count: usize) -> crate::agent::types::Session {
        use crate::ui::store::test_support::{child_with_outcome, publish_child};
        let mut child = child_with_outcome(self.fixture.live.session(), prefix, None);
        child.turns_mut_for_test().push(transcript(prefix, count));
        publish_child(
            &mut self.fixture,
            &mut self.agent.borrow_mut(),
            child.clone(),
        );
        child
    }

    /// The Agent publishes `child` again with one more line, `later line 1`.
    fn grow(&mut self, mut child: crate::agent::types::Session) -> crate::agent::types::Session {
        child.turns_mut_for_test().push(transcript("later", 1));
        crate::ui::store::test_support::publish_child(
            &mut self.fixture,
            &mut self.agent.borrow_mut(),
            child.clone(),
        );
        child
    }

    /// Opens the child as the Agents picker does.
    fn open(&mut self, child: uuid::Uuid) {
        open(&mut self.inspector, child);
    }

    fn key(&mut self, code: Key) {
        self.inspector.on(&key(code));
    }

    /// Draws the inspector in `height` rows; the rows between the title and the hint.
    fn body(&mut self, height: u16) -> Vec<String> {
        use crate::ui::realm::components::prompt::test_support::rows;
        self.ui.borrow_mut().dispatch(UiAction::Resized(40, height));
        let rows = rows(40, height, |frame| self.inspector.view(frame, frame.area()));
        rows[1..rows.len() - 1].to_vec()
    }
}

fn viewer() -> Viewer {
    let fixture = crate::ui::store::test_support::LiveFixture::new();
    let agent = Shared::new(fixture.store());
    let ui = Shared::<UiStore>::default();
    Viewer {
        inspector: AgentInspector::new(agent.clone(), ui.clone()),
        ui,
        agent,
        fixture,
    }
}

/// A viewer opened on a settled child with a 30-line transcript.
fn on_a_long_transcript() -> Viewer {
    let mut viewer = viewer();
    let child = viewer.list("transcript", 30);
    viewer.open(child.id());
    viewer
}

fn shows(body: &[String], text: &str) -> bool {
    body.iter().any(|row| row.contains(text))
}

#[test]
fn end_then_page_up_moves_a_page_even_in_one_wake() {
    let mut viewer = on_a_long_transcript();
    viewer.body(20);
    viewer.key(Key::End);
    let at_end = viewer.body(20);
    assert!(shows(&at_end, "transcript line 30"), "{at_end:?}");

    viewer.key(Key::PageUp);
    let up_page = viewer.body(20);
    assert_ne!(up_page, at_end);
    assert!(!shows(&up_page, "transcript line 30"), "{up_page:?}");
    assert_eq!(up_page[10..], at_end[..at_end.len() - 10]);

    // End and PageUp handled before the next draw: still one page from the end.
    viewer.key(Key::Home);
    viewer.body(20);
    viewer.key(Key::End);
    viewer.key(Key::PageUp);
    assert_eq!(viewer.body(20), up_page);

    // Past the bottom and back in one wake: still one page.
    viewer.key(Key::End);
    viewer.body(20);
    viewer.key(Key::PageDown);
    viewer.key(Key::PageDown);
    viewer.key(Key::PageUp);
    assert_eq!(viewer.body(20), up_page);
}

#[test]
fn end_before_the_first_draw_lands_at_the_bottom() {
    let mut viewer = on_a_long_transcript();
    viewer.key(Key::End);
    assert!(shows(&viewer.body(12), "transcript line 30"));
}

#[test]
fn end_after_a_row_key_in_one_batch_reaches_the_next_rows_bottom() {
    let mut viewer = on_a_long_transcript();
    viewer.list("other", 60);
    viewer.body(12);

    viewer.key(Key::Down);
    viewer.key(Key::End);

    let body = viewer.body(12);
    assert!(shows(&body, "other line 60"), "{body:?}");
}

#[test]
fn a_resize_keeps_a_held_views_position_and_a_following_view_at_the_end() {
    let mut viewer = on_a_long_transcript();
    viewer.body(12);
    viewer.key(Key::PageUp);
    let held = viewer.body(12);

    // Shrinking keeps the first row on show.
    let shrunk = viewer.body(8);
    assert_eq!(shrunk[0], held[0], "the held row stays");
    assert!(!shows(&shrunk, "transcript line 30"), "{shrunk:?}");

    // Growing until the held view reaches the bottom follows again.
    let taller = viewer.body(40);
    assert!(shows(&taller, "transcript line 30"), "{taller:?}");
    viewer.body(12);
    assert!(shows(&viewer.body(12), "transcript line 30"));

    // A following view stays at the end through a resize.
    viewer.key(Key::End);
    assert!(shows(&viewer.body(8), "transcript line 30"));
    assert!(shows(&viewer.body(20), "transcript line 30"));
}

#[test]
fn a_child_publish_updates_the_transcript_but_a_root_only_publish_does_not() {
    let mut viewer = viewer();
    let child = viewer.list("first", 3);
    viewer.open(child.id());
    let before = viewer.body(12);
    assert!(shows(&before, "first line 1") && !shows(&before, "later line 1"));

    // A publish that touches only the root changes nothing on screen.
    viewer.fixture.edit(|root| root.live_mut().set_mode("plan"));
    viewer.agent.borrow_mut().drain_inbound();
    viewer.agent.borrow_mut().pin_root();
    assert_eq!(viewer.body(12), before);

    viewer.grow(child);
    let after = viewer.body(12);
    assert!(
        shows(&after, "first line 1") && shows(&after, "later line 1"),
        "{after:?}"
    );
}

#[test]
fn new_output_moves_a_following_view_and_leaves_a_held_view_in_place() {
    let mut viewer = viewer();
    let child = viewer.list("transcript", 30);
    viewer.open(child.id());
    assert!(shows(&viewer.body(12), "transcript line 30"));

    let child = viewer.grow(child);
    let following = viewer.body(12);
    assert!(shows(&following, "later line 1"), "{following:?}");

    viewer.key(Key::PageUp);
    let held = viewer.body(12);
    assert!(!shows(&held, "later line 1"), "{held:?}");
    viewer.grow(child);

    assert_eq!(viewer.body(12), held);
}

#[test]
fn a_page_down_to_the_bottom_or_end_follows_again() {
    let mut viewer = viewer();
    let child = viewer.list("transcript", 30);
    viewer.open(child.id());
    viewer.body(12);
    viewer.key(Key::Home);
    assert!(shows(&viewer.body(12), "transcript line 1"));

    for _ in 0..3 {
        viewer.key(Key::PageDown);
    }
    assert!(shows(&viewer.body(12), "transcript line 30"));
    viewer.grow(child.clone());
    assert!(
        shows(&viewer.body(12), "later line 1"),
        "reaching the bottom follows"
    );

    viewer.key(Key::Home);
    viewer.body(12);
    viewer.key(Key::End);
    viewer.grow(child);
    assert!(shows(&viewer.body(12), "later line 1"), "End follows");
}

#[test]
fn a_prompt_longer_than_the_screen_opens_on_the_newest_line() {
    use crate::agent::types::{
        AssignmentProvenance, DelegatedAssignment, DelegationMetadata, Session,
    };
    let text = (1..=40)
        .map(|n| format!("prompt line {n}"))
        .collect::<Vec<_>>()
        .join("\n");
    let child = Session::delegated(
        Default::default(),
        DelegationMetadata::new(
            uuid::Uuid::new_v4(),
            "spawn".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text,
            },
            "general label".into(),
        ),
    );
    let mut viewer = viewer();
    crate::ui::store::test_support::publish_child(
        &mut viewer.fixture,
        &mut viewer.agent.borrow_mut(),
        child.clone(),
    );
    viewer.open(child.id());

    let body = viewer.body(12);
    assert!(shows(&body, "prompt line 40"), "{body:?}");
    assert!(!shows(&body, "prompt line 1 "), "{body:?}");
    viewer.key(Key::Home);
    let top = viewer.body(12);
    assert!(
        shows(&top, "prompt line 1"),
        "the prompt is the first message: {top:?}"
    );
}

#[test]
fn a_page_up_before_the_first_draw_of_a_view_does_not_jump_to_the_top() {
    let mut viewer = viewer();
    let first = viewer.list("transcript", 60).id();
    let second = viewer.list("other", 60).id();
    viewer.open(first);

    // In the same wake as opening, and as switching, there is no extent to page up from.
    viewer.key(Key::PageUp);
    let body = viewer.body(12);
    assert!(shows(&body, "transcript line 60"), "{body:?}");

    viewer.key(Key::PageUp);
    viewer.open(second);
    viewer.key(Key::PageUp);
    let body = viewer.body(12);
    assert!(shows(&body, "other line 60"), "{body:?}");
}
