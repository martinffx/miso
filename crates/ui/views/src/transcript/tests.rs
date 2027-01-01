use super::*;
use crate::viewed_agent::agent_list_key;
use crate::viewed_agent::tests::{viewed, with_siblings};
use miso_core::protocol::AgentError;
use miso_ui_components::transcript::position::Position;
use miso_ui_store::agent::SubmissionSource;
use miso_ui_store::composer::DraftKind;
use miso_ui_store::ui::{
    PickerRequest, TranscriptMode, UiAction, transcript_mode, transcript_position,
};
use ratatui::style::Modifier;
use tuirealm::component::{AppComponent, Component};
use tuirealm::event::{
    Event, Key, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind, NoUserEvent,
};

fn key(code: Key) -> Event<NoUserEvent> {
    Event::Keyboard(KeyEvent::new(code, KeyModifiers::NONE))
}

/// What the Agents picker does on Enter: asks the UI Store to show `child`.
fn open(transcript: &mut Transcript, child: uuid::Uuid) {
    transcript
        .ui
        .borrow_mut()
        .dispatch(UiAction::Inspect(Some(child)));
    // What the frame does before the draw: asks for the Session and reads the answer.
    let mut agent = transcript.agent.borrow_mut();
    agent.view_subagent(Some(child));
    agent.drain_inbound();
    agent.pin_root();
    agent.observe_listing();
}

#[test]
fn scroll_keys_scroll_without_a_message() {
    let mut viewer = on_a_long_transcript();
    let following = viewer.body(12);
    assert_eq!(viewer.transcript.on(&key(Key::PageUp)), None);
    assert_ne!(viewer.body(12), following, "a page up scrolls");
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
    viewer.step(true);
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

    // A frame while main is shown has the transcript forget its scroll.
    viewer.ui.borrow_mut().dispatch(UiAction::Inspect(None));
    viewer.body(0);
    viewer.open(id);

    assert_eq!(viewer.body(12), following);
    viewer.key(Key::PageUp);
    assert_eq!(viewer.body(12), held);
}

#[test]
fn scroll_keys_leave_the_inspector_open_and_send_nothing() {
    let (agent, ui, mut rx, [first, _], _fixture) = with_siblings();
    let mut transcript = Transcript::new(agent, ui.clone());
    open(&mut transcript, first);

    for code in [
        Key::Left,
        Key::Right,
        Key::PageUp,
        Key::PageDown,
        Key::Home,
        Key::End,
        Key::Esc,
        Key::Down,
        Key::Up,
    ] {
        assert_eq!(transcript.on(&key(code)), None);
        assert_eq!(viewed(&ui), Some(first));
    }
    assert!(rx.try_recv().is_err());
}

/// A Transcript over real stores: children whose transcripts are numbered lines, drawn at a
/// width of 40 and the height the test gives each draw.
struct Viewer {
    transcript: Transcript,
    ui: Shared<UiStore>,
    agent: Shared<AgentStore>,
    fixture: miso_ui_store::test_support::LiveFixture,
}

fn transcript(prefix: &str, count: usize) -> miso_core::types::Turn {
    use miso_core::types::{AssistantTurn, Item, ResponseItem, Turn, TurnStatus};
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
    fn list(&mut self, prefix: &str, count: usize) -> miso_core::types::Session {
        use miso_ui_store::test_support::{child_with_outcome, publish_child};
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
    fn grow(&mut self, mut child: miso_core::types::Session) -> miso_core::types::Session {
        child.turns_mut_for_test().push(transcript("later", 1));
        miso_ui_store::test_support::publish_child(
            &mut self.fixture,
            &mut self.agent.borrow_mut(),
            child.clone(),
        );
        child
    }

    /// Opens the child as the Agents picker does.
    fn open(&mut self, child: uuid::Uuid) {
        open(&mut self.transcript, child);
    }

    fn key(&mut self, code: Key) {
        self.transcript.on(&key(code));
    }

    /// Sending a message follows the latest output again.
    fn follow(&mut self) {
        let to = viewed(&self.ui).expect("a child is viewed");
        send_to(self, to);
        self.ui.borrow_mut().dispatch(UiAction::MessageSent);
    }

    /// Pages up until the first row shows.
    fn scroll_to_top(&mut self) {
        for _ in 0..10 {
            self.key(Key::PageUp);
        }
    }

    /// Views the next agent along the Agent List, with Up or Down and then Enter in it.
    fn step(&mut self, down: bool) {
        self.ui.borrow_mut().dispatch(UiAction::FocusList);
        for code in [if down { Key::Down } else { Key::Up }, Key::Enter] {
            agent_list_key(&self.agent, &self.ui, &Event::Keyboard(code.into()));
        }
    }

    /// A frame over `height` rows, the Tick and then the draw: the transcript alone.
    fn body(&mut self, height: u16) -> Vec<String> {
        use crate::prompt::test_support::rows;
        self.ui.borrow_mut().dispatch(UiAction::Resized(40, height));
        self.transcript.on(&Event::Tick);
        rows(40, height, |frame| {
            self.transcript.view(frame, frame.area())
        })
    }
}

fn viewer() -> Viewer {
    let fixture = miso_ui_store::test_support::LiveFixture::new();
    let agent = Shared::new(fixture.store());
    let ui = Shared::<UiStore>::default();
    Viewer {
        transcript: Transcript::new(agent.clone(), ui.clone()),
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
    let mut viewer = viewer();
    let child = viewer.list("transcript", 60);
    viewer.open(child.id());
    viewer.body(20);
    viewer.follow();
    let at_end = viewer.body(20);
    assert!(shows(&at_end, "transcript line 60"), "{at_end:?}");

    // A page is the view's height less the two rows it keeps in sight; the bottom row is the
    // follow control.
    viewer.key(Key::PageUp);
    let up_page = viewer.body(20);
    assert_ne!(up_page, at_end);
    assert!(!shows(&up_page, "transcript line 60"), "{up_page:?}");
    assert_eq!(up_page[17..19], at_end[..2]);

    // End and PageUp handled before the next draw: still one page from the end.
    viewer.scroll_to_top();
    viewer.body(20);
    viewer.follow();
    viewer.key(Key::PageUp);
    assert_eq!(viewer.body(20), up_page);

    // Past the bottom and back in one wake: still one page.
    viewer.follow();
    viewer.body(20);
    viewer.key(Key::PageDown);
    viewer.key(Key::PageDown);
    viewer.key(Key::PageUp);
    assert_eq!(viewer.body(20), up_page);
}

#[test]
fn end_before_the_first_draw_lands_at_the_bottom() {
    let mut viewer = on_a_long_transcript();
    viewer.follow();
    assert!(shows(&viewer.body(12), "transcript line 30"));
}

#[test]
fn end_after_a_row_key_in_one_batch_reaches_the_next_rows_bottom() {
    let mut viewer = on_a_long_transcript();
    viewer.list("other", 60);
    viewer.body(12);

    viewer.step(true);
    viewer.follow();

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
    assert!(taller[0].starts_with("> Assignment"), "{taller:?}");
    viewer.body(12);
    assert!(shows(&viewer.body(12), "transcript line 30"));

    // A following view stays at the end through a resize.
    viewer.follow();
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

    // The held rows stay; only the follow control row learns of the new output.
    let after = viewer.body(12);
    assert_eq!(after[..11], held[..11]);
    assert!(shows(&after, "New activity"), "{after:?}");
}

#[test]
fn output_a_held_child_put_out_is_new_activity() {
    let mut viewer = viewer();
    let child = viewer.list("transcript", 30);
    viewer.open(child.id());
    viewer.body(12);
    viewer.key(Key::PageUp);
    assert!(shows(&viewer.body(12), "Back to bottom"));

    viewer.grow(child);

    assert!(shows(&viewer.body(12), "New activity"));
}

#[test]
fn only_new_activity_shows_as_new_activity() {
    let mut viewer = viewer();
    let mut child = viewer.list("older", 30);
    child.turns_mut_for_test().push(transcript("latest", 30));
    miso_ui_store::test_support::publish_child(
        &mut viewer.fixture,
        &mut viewer.agent.borrow_mut(),
        child.clone(),
    );
    viewer.open(child.id());
    viewer.body(12);
    viewer.key(Key::PageUp);
    assert!(shows(&viewer.body(12), "Back to bottom"));

    // An old settled turn changes and an older one is added.
    child.turns_mut_for_test().remove(0);
    child
        .turns_mut_for_test()
        .insert(0, transcript("changed", 2));
    child
        .turns_mut_for_test()
        .insert(0, transcript("oldest", 2));
    miso_ui_store::test_support::publish_child(
        &mut viewer.fixture,
        &mut viewer.agent.borrow_mut(),
        child.clone(),
    );
    let body = viewer.body(12);
    assert!(!shows(&body, "New activity"), "{body:?}");

    viewer.grow(child);
    assert!(shows(&viewer.body(12), "New activity"));
}

#[test]
fn a_page_down_to_the_bottom_or_end_follows_again() {
    let mut viewer = viewer();
    let child = viewer.list("transcript", 30);
    viewer.open(child.id());
    viewer.body(12);
    viewer.scroll_to_top();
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

    viewer.scroll_to_top();
    viewer.body(12);
    viewer.follow();
    viewer.grow(child);
    assert!(shows(&viewer.body(12), "later line 1"), "End follows");
}

#[test]
fn a_prompt_longer_than_the_screen_opens_on_the_newest_line() {
    use miso_core::types::{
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
    miso_ui_store::test_support::publish_child(
        &mut viewer.fixture,
        &mut viewer.agent.borrow_mut(),
        child.clone(),
    );
    viewer.open(child.id());

    let body = viewer.body(12);
    assert!(shows(&body, "prompt line 40"), "{body:?}");
    assert!(!shows(&body, "prompt line 1 "), "{body:?}");
    viewer.scroll_to_top();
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

/// The user sent a message from the Composer of the viewed child `to`, which awaits the Agent.
fn send_to(viewer: &Viewer, to: uuid::Uuid) {
    let source = SubmissionSource::Composer {
        draft: "hi".into(),
        kind: DraftKind::Prompt,
        agent: Some(to),
    };
    viewer
        .agent
        .borrow_mut()
        .submit("hi".into(), source)
        .unwrap();
}

#[test]
fn a_sent_message_follows_the_latest_output_and_enter_alone_does_not() {
    let mut viewer = viewer();
    let child = viewer.list("transcript", 30).id();
    viewer.open(child);
    viewer.body(12);
    viewer.key(Key::PageUp);
    let held = viewer.body(12);
    assert!(!shows(&held, "transcript line 30"), "{held:?}");

    // Enter alone sends nothing and leaves the view where it is.
    viewer.key(Key::Enter);
    assert_eq!(viewer.body(12), held);

    viewer.ui.borrow_mut().dispatch(UiAction::MessageSent);
    let body = viewer.body(12);
    assert!(shows(&body, "transcript line 30"), "{body:?}");
}

#[test]
fn a_modal_that_has_the_keys_keeps_page_up_and_page_down() {
    let mut viewer = on_a_long_transcript();
    let following = viewer.body(12);
    viewer
        .ui
        .borrow_mut()
        .dispatch(UiAction::OpenPicker(PickerRequest::Help));

    viewer.key(Key::PageUp);

    assert_eq!(
        viewer.body(12),
        following,
        "the Help Menu's, not the transcript's"
    );
}

/// Where the store says the transcript is read from.
fn position(viewer: &Viewer) -> Position {
    viewer.ui.borrow().select(transcript_position)
}

#[test]
fn draws_nothing_while_no_child_is_viewed_or_the_viewed_one_is_not_listed() {
    let mut viewer = viewer();
    viewer.list("transcript", 3);
    assert!(viewer.body(6).iter().all(String::is_empty));

    viewer.open(uuid::Uuid::new_v4());

    assert!(viewer.body(6).iter().all(String::is_empty));
}

#[test]
fn a_listed_childs_stored_error_shows_last() {
    let mut viewer = viewer();
    let mut child = viewer.list("transcript", 3);
    child.live_mut().set_error(AgentError::Other("boom".into()));
    miso_ui_store::test_support::publish_child(
        &mut viewer.fixture,
        &mut viewer.agent.borrow_mut(),
        child.clone(),
    );
    viewer.open(child.id());

    let body = viewer.body(24);

    let last = body.iter().rfind(|row| !row.is_empty());
    assert!(last.is_some_and(|row| row.contains("boom")), "{body:?}");
}

#[test]
fn a_child_times_its_quiet_thought_but_its_shell_shows_only_output() {
    use miso_core::tool::context::ToolProgress;
    use miso_core::types::{
        AssistantTurn, Item, ReasoningItem, ReasoningItemStatus, ToolItem, ToolItemStatus, Turn,
        TurnStatus,
    };
    use miso_ui_store::test_support::{child_with_outcome, publish_child};

    let mut viewer = viewer();
    let mut child = child_with_outcome(viewer.fixture.live.session(), "general", None);
    let shell = ToolItem::fixture("shell", "{}", ToolItemStatus::Running, None);
    let start = chrono::DateTime::from_timestamp(100, 0).unwrap();
    child.live_mut().set_tool_progress(
        shell.id(),
        ToolProgress {
            text: "working".into(),
            data: None,
            started_at: Some(start),
        },
    );
    let thought = ReasoningItem::new("checking", ReasoningItemStatus::Running);
    let mut saved = serde_json::to_value(thought).unwrap();
    saved["started_at"] = serde_json::json!(std::time::SystemTime::from(start));
    child
        .turns_mut_for_test()
        .push(Turn::Assistant(AssistantTurn::for_test(
            TurnStatus::Streaming,
            start,
            vec![
                Item::Tool(shell),
                Item::Reasoning(serde_json::from_value(saved).unwrap()),
            ],
        )));
    publish_child(
        &mut viewer.fixture,
        &mut viewer.agent.borrow_mut(),
        child.clone(),
    );
    viewer.open(child.id());
    viewer
        .ui
        .borrow_mut()
        .dispatch(UiAction::Verbosity(Verbosity::Quiet));
    for secs in [5, 6] {
        viewer.ui.borrow_mut().dispatch(UiAction::Phase {
            phase: 0,
            now: start + chrono::Duration::seconds(secs),
        });
        let body = viewer.body(12);
        assert!(shows(&body, &format!("Thinking… ({secs}s)")), "{body:?}");
    }
    viewer
        .ui
        .borrow_mut()
        .dispatch(UiAction::Verbosity(Verbosity::Normal));
    let body = viewer.body(12);
    assert!(shows(&body, "working"), "{body:?}");
    assert!(!shows(&body, "(6s)"), "{body:?}");
}

#[test]
fn a_running_thought_pulses_only_while_its_child_runs() {
    use miso_core::types::{
        AssistantTurn, Item, ReasoningItem, ReasoningItemStatus, RunOutcome, Turn, TurnStatus,
    };
    use miso_ui_store::test_support::{child_with_outcome, publish_child};
    let done = RunOutcome::Completed {
        response: "done".into(),
    };
    for (outcome, pulses) in [(None, true), (Some(done), false)] {
        let mut viewer = viewer();
        let mut child = child_with_outcome(viewer.fixture.live.session(), "general", outcome);
        child
            .turns_mut_for_test()
            .push(Turn::Assistant(AssistantTurn::for_test(
                TurnStatus::Streaming,
                chrono::Utc::now(),
                vec![Item::Reasoning(ReasoningItem::new(
                    "checking",
                    ReasoningItemStatus::Running,
                ))],
            )));
        publish_child(
            &mut viewer.fixture,
            &mut viewer.agent.borrow_mut(),
            child.clone(),
        );
        viewer.open(child.id());
        let mut at = |phase| {
            viewer.ui.borrow_mut().dispatch(UiAction::Phase {
                phase,
                now: chrono::DateTime::UNIX_EPOCH,
            });
            viewer.body(12)
        };

        let (dot, blank) = (at(1), at(2));

        assert!(shows(&dot, "Thought: checking"), "{dot:?}");
        assert_eq!(dot != blank, pulses, "{dot:?} {blank:?}");
    }
}

#[test]
fn drawing_twice_gives_the_same_buffer_and_writes_nothing() {
    let mut viewer = on_a_long_transcript();
    for _ in 0..2 {
        let first = viewer.body(12);
        let read_from = position(&viewer);
        assert_eq!(viewer.body(12), first);
        assert_eq!(position(&viewer), read_from);
        viewer.key(Key::PageUp);
    }
}

#[test]
fn find_is_searching_until_it_has_been_through_all_the_text() {
    let mut viewer = viewer();
    // More than one Tick's share of the search.
    let long = "plenty of words to look through ".repeat(100);
    let child = viewer.list(&long, 20);
    viewer.open(child.id());
    viewer.body(12);
    viewer
        .ui
        .borrow_mut()
        .dispatch(UiAction::TranscriptMode(Some(TranscriptMode::Find)));
    viewer.body(12);
    assert!(
        !viewer.transcript.is_searching(),
        "nothing is asked for yet"
    );
    viewer.transcript.on(&Event::Paste("words".into()));

    viewer.body(12);
    assert!(viewer.transcript.is_searching());

    for _ in 0..20 {
        viewer.body(12);
    }
    assert!(!viewer.transcript.is_searching());
}

#[test]
fn a_tick_follows_again_once_a_held_views_last_draw_reached_the_end() {
    let mut viewer = on_a_long_transcript();
    viewer.body(12);
    viewer.key(Key::PageUp);
    viewer.body(12);
    let held = position(&viewer);

    // A draw that reaches the end only clamps what it shows; the next Tick follows.
    viewer.body(40);
    assert_eq!(position(&viewer), held, "a draw writes nothing");
    viewer.transcript.on(&Event::Tick);
    assert_eq!(position(&viewer), Position::Latest);

    // A page up after a draw that reached the end is not undone by the Tick.
    viewer.body(12);
    viewer.key(Key::PageUp);
    viewer.transcript.on(&Event::Tick);
    assert_ne!(position(&viewer), Position::Latest);
}

#[test]
fn a_change_of_width_keeps_the_same_text_at_the_top_of_a_held_view() {
    let mut viewer = viewer();
    let long = "a first line long enough to wrap twice when the terminal is narrow ".repeat(2);
    let mut child = miso_ui_store::test_support::child_with_outcome(
        viewer.fixture.live.session(),
        "general",
        None,
    );
    for turn in [transcript(&long, 1), transcript("transcript", 30)] {
        child.turns_mut_for_test().push(turn);
    }
    miso_ui_store::test_support::publish_child(
        &mut viewer.fixture,
        &mut viewer.agent.borrow_mut(),
        child.clone(),
    );
    viewer.open(child.id());
    viewer.body(12);
    viewer.key(Key::PageUp);
    let held = viewer.body(12);

    viewer.ui.borrow_mut().dispatch(UiAction::Resized(20, 12));
    let narrow = crate::prompt::test_support::rows(20, 12, |frame| {
        viewer.transcript.view(frame, frame.area())
    });

    // The same line is at the top; the narrower terminal wraps it early.
    assert!(
        held[0].starts_with(narrow[0].trim_end()),
        "{narrow:?} {held:?}"
    );
}

#[test]
fn viewing_another_child_resets_the_position_and_opening_the_same_one_keeps_it() {
    let mut viewer = viewer();
    let first = viewer.list("transcript", 30).id();
    let second = viewer.list("other", 30).id();
    viewer.open(first);
    viewer.body(12);
    viewer.key(Key::PageUp);
    let held = position(&viewer);
    assert_ne!(held, Position::Latest);

    viewer.open(first);
    assert_eq!(position(&viewer), held);

    viewer.open(second);
    assert_eq!(position(&viewer), Position::Latest);
}

#[test]
fn a_word_with_no_width_after_a_full_row_opens() {
    let mut viewer = viewer();
    // 37 cells of room at a width of 40.
    let child = viewer.list(&format!("{} \u{200b} cd", "a".repeat(37)), 1);
    viewer.open(child.id());

    let body = viewer.body(12);

    assert!(shows(&body, "cd line 1"), "{body:?}");
}

#[test]
fn a_held_row_of_a_running_thought_stays_as_it_pulses() {
    use miso_core::types::{
        AssistantTurn, Item, ReasoningItem, ReasoningItemStatus, Turn, TurnStatus,
    };
    use miso_ui_store::test_support::{child_with_outcome, publish_child};
    let words = (1..=400)
        .map(|index| format!("w{index:03}"))
        .collect::<Vec<_>>()
        .join(" ");
    let mut viewer = viewer();
    let mut child = child_with_outcome(viewer.fixture.live.session(), "general", None);
    child
        .turns_mut_for_test()
        .push(Turn::Assistant(AssistantTurn::for_test(
            TurnStatus::Streaming,
            chrono::Utc::now(),
            vec![Item::Reasoning(ReasoningItem::new(
                &words,
                ReasoningItemStatus::Running,
            ))],
        )));
    publish_child(
        &mut viewer.fixture,
        &mut viewer.agent.borrow_mut(),
        child.clone(),
    );
    viewer.open(child.id());
    let at = |viewer: &mut Viewer, phase| {
        viewer.ui.borrow_mut().dispatch(UiAction::Phase {
            phase,
            now: chrono::DateTime::UNIX_EPOCH,
        });
        viewer.body(12)
    };
    // The blank frame of the pulse.
    at(&mut viewer, 2);
    viewer.key(Key::PageUp);
    let top = at(&mut viewer, 2)[0].clone();

    for phase in 3..=10 {
        assert_eq!(at(&mut viewer, phase)[0], top, "phase {phase}");
    }
}

/// A view of a child that answered with a table, a grid at width 40 and records at 18.
fn on_a_table() -> Viewer {
    let mut viewer = viewer();
    let mut child = miso_ui_store::test_support::child_with_outcome(
        viewer.fixture.live.session(),
        "general",
        None,
    );
    let answer = "above text\n\n| Name | Notes |\n|---|---|\n| alphabetical | one two |";
    child.turns_mut_for_test().push(transcript(answer, 1));
    miso_ui_store::test_support::publish_child(
        &mut viewer.fixture,
        &mut viewer.agent.borrow_mut(),
        child.clone(),
    );
    viewer.open(child.id());
    viewer
}

impl Viewer {
    /// A draw at `width`, then the Tick that settles what the draw let go of.
    fn draw_at(&mut self, width: u16) -> Vec<String> {
        self.ui.borrow_mut().dispatch(UiAction::Resized(width, 30));
        let rows = crate::prompt::test_support::rows(width, 30, |frame| {
            self.transcript.view(frame, frame.area())
        });
        self.transcript.on(&Event::Tick);
        rows
    }

    fn mouse(&mut self, kind: MouseEventKind, row: usize, column: usize) {
        self.transcript.on(&Event::Mouse(MouseEvent {
            kind,
            modifiers: KeyModifiers::NONE,
            column: column as u16,
            row: row as u16,
        }));
    }

    fn mode(&self) -> Option<TranscriptMode> {
        self.ui.borrow().select(transcript_mode)
    }
}

#[test]
fn a_resize_drops_a_mouse_selection_only_with_an_end_in_a_table() {
    for (needle, kept) in [("above", true), ("alpha", false)] {
        let mut viewer = on_a_table();
        let rows = viewer.draw_at(40);
        let row = rows.iter().position(|row| row.contains(needle)).unwrap();
        viewer.mouse(MouseEventKind::Down(MouseButton::Left), row, 3);
        viewer.mouse(MouseEventKind::Drag(MouseButton::Left), row, 7);
        assert_eq!(viewer.mode(), Some(TranscriptMode::Selection));

        viewer.draw_at(18);

        let mode = kept.then_some(TranscriptMode::Selection);
        assert_eq!(viewer.mode(), mode, "{needle}");
    }
}

impl Viewer {
    /// The first cell shown reversed in a draw at `width`, as `(row, column)`.
    fn cursor_at(&mut self, width: u16) -> (u16, u16) {
        let backend = tuirealm::ratatui::backend::TestBackend::new(width, 30);
        let mut terminal = tuirealm::ratatui::Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| self.transcript.view(frame, frame.area()))
            .unwrap();
        let buffer = terminal.backend().buffer();
        (0..30)
            .flat_map(|row| (0..width).map(move |column| (row, column)))
            .find(|&(row, column)| {
                let style = buffer[(column, row)].style();
                style.add_modifier.contains(Modifier::REVERSED)
            })
            .expect("a cursor")
    }
}

#[test]
fn a_resize_keeps_select_mode_on_with_its_cursor_at_the_rows_start() {
    let mut viewer = on_a_table();
    viewer.draw_at(40);
    viewer
        .ui
        .borrow_mut()
        .dispatch(UiAction::TranscriptMode(Some(TranscriptMode::Select)));
    viewer.transcript.on(&Event::Tick);
    viewer.draw_at(40);
    let start = viewer.cursor_at(40);
    for code in [Key::Right, Key::Right, Key::Right] {
        viewer.key(code);
    }
    assert_ne!(viewer.cursor_at(40), start);

    let rows = viewer.draw_at(18);

    assert_eq!(viewer.mode(), Some(TranscriptMode::Select));
    let row = usize::from(viewer.cursor_at(18).0);
    assert_eq!(rows[row].trim(), "Name", "{rows:?}");
    viewer.draw_at(40);
    assert_eq!(viewer.cursor_at(40), start);
}

mod logo;
mod verbosity;
