use crate::ui::realm::agents::{InspectorMsg, InspectorState, inspector_props, sibling};
use crate::ui::realm::types::UiMsg;
use crate::ui::store::ui::{UiAction, inspected, phase, terminal_size, theme};
use crate::ui::store::{AgentStore, Shared, UiStore};
use crate::ui::views::InspectorView;
use tuirealm::command::{Cmd, CmdResult};
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::NoUserEvent;
use tuirealm::event::{Event, Key, KeyModifiers};
use tuirealm::props::{AttrValue, Attribute, QueryResult};
use tuirealm::ratatui::Frame;
use tuirealm::ratatui::layout::Rect;
use tuirealm::ratatui::widgets::Paragraph;
use tuirealm::state::State;

const HINT: &str = "↑↓ scroll · ←→ siblings · Esc root · Ctrl-C stop viewed agent";

/// The Agent Inspector Component: one child's transcript, scrolled by its own keys. It selects
/// its props (the viewed child, its outcome, the width, the phase) in its draw and owns the
/// scroll, which it clamps there and resets when the inspector opens (the Agents picker asks the
/// UI Store for it) or the viewed child changes. Esc, Ctrl-C and the sibling keys act through the
/// stores in `on`.
pub(crate) struct AgentInspector {
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    view: InspectorView,
    state: InspectorState,
    /// The child the scroll belongs to; any other, or none, starts the scroll afresh.
    scrolled: Option<uuid::Uuid>,
}

impl AgentInspector {
    pub fn new(agent: Shared<AgentStore>, ui: Shared<UiStore>) -> Self {
        Self {
            agent,
            ui,
            view: InspectorView::default(),
            state: InspectorState::default(),
            scrolled: None,
        }
    }

    /// Starts the scroll at the top when the viewed child is not the one it belongs to: the
    /// inspector was just opened, or a sibling is now viewed.
    fn follow_viewed(&mut self) {
        let viewed = self.ui.borrow().select(inspected);
        if viewed != self.scrolled {
            self.scrolled = viewed;
            self.state = InspectorState::default();
        }
    }

    /// Esc closes, Ctrl-C stops the viewed child, a sibling key switches to the next child.
    pub fn handle_key(&mut self, key: tuirealm::event::KeyEvent) {
        let Some(viewed) = self.ui.borrow().select(inspected) else {
            return;
        };
        match key.code {
            Key::Esc => self.ui.borrow_mut().dispatch(UiAction::Inspect(None)),
            Key::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.agent.borrow_mut().cancel(Some(viewed));
            }
            Key::Left | Key::Right => {
                let next = sibling(self.agent.borrow().state(), viewed, key.code == Key::Right);
                if let Some(next) = next {
                    self.ui.borrow_mut().dispatch(UiAction::Inspect(Some(next)));
                }
            }
            _ => {}
        }
    }
}

/// The scroll a key asks for, if it is one of the inspector's scroll keys.
fn scroll_msg(key: Key) -> Option<InspectorMsg> {
    match key {
        Key::Up => Some(InspectorMsg::Up),
        Key::Down => Some(InspectorMsg::Down),
        Key::PageUp => Some(InspectorMsg::PageUp),
        Key::PageDown => Some(InspectorMsg::PageDown),
        Key::Home => Some(InspectorMsg::Home),
        Key::End => Some(InspectorMsg::End),
        _ => None,
    }
}

impl Component for AgentInspector {
    fn view(&mut self, frame: &mut Frame, area: Rect) {
        self.follow_viewed();
        let (tick, (width, _), theme) = {
            let ui = self.ui.borrow();
            (ui.select(phase), ui.select(terminal_size), ui.select(theme))
        };
        let viewed = self.ui.borrow().select(inspected);
        let props = inspector_props(self.agent.borrow().state(), viewed, width, tick, &theme);
        let view = &mut self.view;
        if let Some(props) = props {
            view.apply_props(props);
        }
        let row = self.state.drawn(view.max_scroll(area.height));
        view.draw(row, area, frame);
        if area.height > 1 {
            frame.render_widget(
                Paragraph::new(HINT),
                Rect::new(area.x, area.bottom() - 1, area.width, 1),
            );
        }
    }

    fn query<'a>(&'a self, _attr: Attribute) -> Option<QueryResult<'a>> {
        None
    }

    fn attr(&mut self, _attr: Attribute, _value: AttrValue) {}

    fn state(&self) -> State {
        State::None
    }

    fn perform(&mut self, cmd: Cmd) -> CmdResult {
        CmdResult::Invalid(cmd)
    }
}

impl AppComponent<UiMsg, NoUserEvent> for AgentInspector {
    /// Scroll keys change the scroll here. Every other key acts through the stores (Esc closes,
    /// Ctrl-C stops the viewed child, a sibling key switches the viewed child) and the Screen
    /// re-derives focus. A sibling key also starts the scroll afresh, so keys after it in the same
    /// frame scroll the new child rather than the old one.
    fn on(&mut self, ev: &Event<NoUserEvent>) -> Option<UiMsg> {
        let Event::Keyboard(key) = ev else {
            return None;
        };
        self.follow_viewed();
        match scroll_msg(key.code) {
            Some(msg) => {
                self.state.update(msg);
                None
            }
            None => {
                if matches!(key.code, Key::Left | Key::Right) {
                    self.state = InspectorState::default();
                }
                self.handle_key(*key);
                self.follow_viewed();
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::protocol::Command;
    use tuirealm::event::{KeyEvent, KeyModifiers};

    fn inspector() -> AgentInspector {
        AgentInspector::new(Shared::new(AgentStore::detached()), Shared::default())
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
        let mut inspector = inspector();
        assert_eq!(inspector.on(&key(Key::PageDown)), None);
        assert_ne!(inspector.state, InspectorState::default());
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
    fn a_sibling_key_and_opening_start_the_scroll_afresh() {
        let mut inspector = inspector();
        inspector.on(&key(Key::PageDown));
        assert_eq!(inspector.on(&key(Key::Right)), None);
        assert_eq!(inspector.state, InspectorState::default());

        // Scrolled in one child, then another child is opened: the scroll starts at the top.
        open(&mut inspector, uuid::Uuid::new_v4());
        inspector.on(&key(Key::PageDown));
        let scrolled = inspector.state;
        inspector.on(&key(Key::PageDown));
        open(&mut inspector, uuid::Uuid::new_v4());
        inspector.on(&key(Key::PageDown));
        assert_eq!(inspector.state, scrolled);
    }

    #[test]
    fn closing_and_opening_the_same_child_again_starts_the_scroll_afresh() {
        use crate::agent::types::{AssistantTurn, Item, ResponseItem, Turn, TurnStatus};
        use crate::ui::realm::components::prompt::test_support::rows;
        use crate::ui::store::test_support::{LiveFixture, child_with_outcome, publish_child};

        let mut fixture = LiveFixture::new();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let mut agent = AgentStore::new(fixture.view.clone(), tx);
        let mut child = child_with_outcome(fixture.live.session(), "general", None);
        let text = (0..200)
            .map(|n| format!("row-{n}"))
            .collect::<Vec<_>>()
            .join("\n\n");
        child
            .turns_mut_for_test()
            .push(Turn::Assistant(AssistantTurn::for_test(
                TurnStatus::Finalized,
                chrono::Utc::now(),
                vec![Item::Response(ResponseItem::for_test(&text))],
            )));
        let id = child.id();
        publish_child(&mut fixture, &mut agent, child);
        let ui = Shared::<UiStore>::default();
        ui.borrow_mut().dispatch(UiAction::Resized(40, 10));
        let mut inspector = AgentInspector::new(Shared::new(agent), ui.clone());
        let drawn = |inspector: &mut AgentInspector| {
            rows(40, 10, |frame| inspector.view(frame, frame.area())).join("|")
        };

        open(&mut inspector, id);
        let top = drawn(&mut inspector);
        inspector.on(&key(Key::PageDown));
        let scrolled = drawn(&mut inspector);
        assert_ne!(scrolled, top, "a page down moves the transcript");
        inspector.on(&key(Key::PageDown));

        inspector.on(&key(Key::Esc));
        open(&mut inspector, id);
        inspector.on(&key(Key::PageDown));

        assert_eq!(drawn(&mut inspector), scrolled);
    }

    /// An inspector over a fake Agent whose root lists two children, `first` launched before
    /// `second`; the commands the Agent receives come back on the receiver.
    fn with_siblings() -> (
        AgentInspector,
        Shared<UiStore>,
        tokio::sync::mpsc::UnboundedReceiver<Command>,
        [uuid::Uuid; 2],
        crate::ui::store::test_support::LiveFixture,
    ) {
        use crate::ui::store::test_support::{LiveFixture, child_with_outcome, publish_child};
        let mut fixture = LiveFixture::new();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let mut agent = AgentStore::new(fixture.view.clone(), tx);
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
            KeyEvent::new(Key::Right, KeyModifiers::NONE),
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
        let Command::SessionCommand {
            session_id,
            command,
        } = rx.try_recv().unwrap()
        else {
            panic!("expected a scoped command");
        };
        assert_eq!(session_id, first);
        assert!(matches!(*command, Command::Cancel));
    }

    #[test]
    fn scroll_keys_leave_the_inspector_open_and_send_nothing() {
        let (mut inspector, ui, mut rx, [first, _], _fixture) = with_siblings();
        open(&mut inspector, first);

        for code in [
            Key::Up,
            Key::Down,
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
    fn sibling_keys_cycle_by_launch_order() {
        let (mut inspector, ui, _rx, [first, second], _fixture) = with_siblings();
        open(&mut inspector, first);

        inspector.handle_key(KeyEvent::new(Key::Right, KeyModifiers::NONE));
        assert_eq!(viewed(&ui), Some(second));
        inspector.handle_key(KeyEvent::new(Key::Right, KeyModifiers::NONE));
        assert_eq!(viewed(&ui), Some(first));
        inspector.handle_key(KeyEvent::new(Key::Left, KeyModifiers::NONE));
        assert_eq!(viewed(&ui), Some(second));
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
        fn grow(&mut self, mut child: crate::agent::types::Session) {
            child.turns_mut_for_test().push(transcript("later", 1));
            crate::ui::store::test_support::publish_child(
                &mut self.fixture,
                &mut self.agent.borrow_mut(),
                child,
            );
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
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let agent = Shared::new(AgentStore::new(fixture.view.clone(), tx));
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
    fn end_then_up_moves_exactly_one_line_even_in_one_wake() {
        let mut viewer = on_a_long_transcript();
        viewer.body(12);
        viewer.key(Key::End);
        let at_end = viewer.body(12);
        assert!(shows(&at_end, "transcript line 30"), "{at_end:?}");

        viewer.key(Key::Up);
        let up_one = viewer.body(12);
        assert_eq!(up_one[1..], at_end[..at_end.len() - 1]);
        assert_ne!(up_one[0], at_end[0]);

        // End and Up handled before the next draw: still one line from the end.
        viewer.key(Key::Home);
        viewer.body(12);
        viewer.key(Key::End);
        viewer.key(Key::Up);
        assert_eq!(viewer.body(12), up_one);

        // Past the bottom and back in one wake: still one line.
        viewer.key(Key::End);
        viewer.body(12);
        viewer.key(Key::Down);
        viewer.key(Key::Down);
        viewer.key(Key::Up);
        assert_eq!(viewer.body(12), up_one);
    }

    #[test]
    fn end_before_the_first_draw_lands_at_the_bottom() {
        let mut viewer = on_a_long_transcript();
        viewer.key(Key::End);
        assert!(shows(&viewer.body(12), "transcript line 30"));
    }

    #[test]
    fn end_after_a_sibling_key_in_one_batch_reaches_the_siblings_bottom() {
        let mut viewer = on_a_long_transcript();
        viewer.list("other", 60);
        viewer.body(12);

        viewer.key(Key::Right);
        viewer.key(Key::End);

        let body = viewer.body(12);
        assert!(shows(&body, "other line 60"), "{body:?}");
    }

    #[test]
    fn the_scroll_is_a_row_that_a_resize_keeps_consistent_with_the_drawn_frame() {
        let mut viewer = on_a_long_transcript();
        viewer.body(12);
        viewer.key(Key::End);
        let at_end = viewer.body(12);

        // Shrinking keeps the first row on show, not the end.
        let shrunk = viewer.body(8);
        assert_eq!(shrunk[0], at_end[0], "the scroll is a row, not the end");

        // Growing back past the content anchors at the end, and Up moves one line from there.
        viewer.body(12);
        viewer.key(Key::End);
        viewer.body(12);
        let taller = viewer.body(20);
        assert!(shows(&taller, "transcript line 30"), "{taller:?}");
        viewer.key(Key::Up);
        let up_one = viewer.body(20);
        assert_eq!(up_one[1..], taller[..taller.len() - 1]);
    }

    #[test]
    fn a_child_publish_updates_the_transcript_but_a_root_only_publish_does_not() {
        let mut viewer = viewer();
        let child = viewer.list("first", 3);
        viewer.open(child.id());
        let before = viewer.body(12);
        assert!(shows(&before, "first line 1") && !shows(&before, "later line 1"));

        // A publish that touches only the root changes nothing on screen.
        viewer
            .fixture
            .live
            .edit_for_test(|root| root.live_mut().set_mode("plan"));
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
    fn a_transcript_scrolled_to_the_end_does_not_follow_the_child_as_it_grows() {
        let mut viewer = viewer();
        let child = viewer.list("transcript", 30);
        viewer.open(child.id());
        viewer.body(12);
        viewer.key(Key::End);
        let at_end = viewer.body(12);

        viewer.grow(child);

        assert_eq!(viewer.body(12), at_end);
    }
}
