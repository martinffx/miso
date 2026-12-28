use super::*;
use crate::clipboard::{Clipboard, Delivery};
use miso_core::types::{
    AssistantTurn, Item, ReasoningItem, ReasoningItemStatus, Session, ToolItem, ToolItemStatus,
    Turn, TurnStatus, fixture_tool_result,
};
use miso_ui_components::transcript::selection::Copied;
use miso_ui_store::test_support::{child_with_outcome, publish_child};
use miso_ui_store::ui::CopyId;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};
use tuirealm::event::{MouseButton, MouseEvent, MouseEventKind};

const DOWN: MouseEventKind = MouseEventKind::Down(MouseButton::Left);
const UP: MouseEventKind = MouseEventKind::Up(MouseButton::Left);

fn work() -> Turn {
    let call = |name, input: &str, status, result: &str| {
        Item::Tool(ToolItem::fixture(
            name,
            input,
            status,
            Some(fixture_tool_result(status, result.into())),
        ))
    };
    let read = |result| {
        call(
            "read",
            r#"{"path":"file.rs"}"#,
            ToolItemStatus::Completed,
            result,
        )
    };
    Turn::Assistant(AssistantTurn::for_test(
        TurnStatus::Finalized,
        chrono::Utc::now(),
        vec![
            Item::Reasoning(ReasoningItem::new(
                "my plan",
                ReasoningItemStatus::Completed,
            )),
            read("first result"),
            read("last result"),
            call(
                "shell",
                r#"{"command":"false"}"#,
                ToolItemStatus::Failed,
                "oops",
            ),
            call("todo", "{}", ToolItemStatus::Completed, "done"),
        ],
    ))
}

fn root(level: Verbosity, before: usize) -> Viewer {
    let mut viewer = viewer();
    viewer.fixture.edit(|session| {
        if before > 0 {
            session
                .turns_mut_for_test()
                .push(transcript("intro", before));
        }
        session.turns_mut_for_test().push(work());
    });
    {
        let mut agent = viewer.agent.borrow_mut();
        agent.drain_inbound();
        agent.pin_root();
    }
    viewer
        .ui
        .borrow_mut()
        .dispatch(UiAction::DisplayMode(DisplayMode::Fullscreen));
    viewer.ui.borrow_mut().dispatch(UiAction::Verbosity(level));
    viewer
}

fn mouse(viewer: &mut Viewer, kind: MouseEventKind, row: u16, column: u16) {
    viewer.transcript.on(&Event::Mouse(MouseEvent {
        kind,
        row,
        column,
        modifiers: KeyModifiers::NONE,
    }));
}

#[track_caller]
fn row_of(rows: &[String], text: &str) -> u16 {
    rows.iter()
        .position(|row| row.contains(text))
        .unwrap_or_else(|| panic!("{text:?} missing in {rows:?}")) as u16
}

fn click(viewer: &mut Viewer, row: u16, column: u16) {
    mouse(viewer, DOWN, row, column);
    mouse(viewer, UP, row, column);
}

#[test]
fn clicking_the_same_label_twice_holds_the_header_then_resumes_following() {
    for before in [0, 40] {
        for (line, first, other) in [
            ("Thought", "my plan", "▸ 4 tools called"),
            ("4 tools called", "read(file.rs)", "▸ Thought"),
        ] {
            let mut viewer = root(Verbosity::Quiet, before);
            let start = Instant::now();
            let now = Arc::new(std::sync::Mutex::new(start));
            let clock = now.clone();
            viewer.transcript = Transcript::new(viewer.agent.clone(), viewer.ui.clone())
                .with_clock(Arc::new(move || *clock.lock().unwrap()));
            let closed = viewer.body(18);
            let row = row_of(&closed, line);
            assert!(closed[usize::from(row)].starts_with('▸'), "{closed:?}");
            click(&mut viewer, row, 6);
            let opened = viewer.body(18);
            assert_eq!(row_of(&opened, line), row);
            assert!(opened[usize::from(row)].starts_with('▾'), "{opened:?}");
            assert!(row_of(&opened, first) > row, "{opened:?}");
            assert!(shows(&opened, other), "{opened:?}");
            assert_eq!(viewer.body(18), opened);
            assert!(shows(&opened, "Back to bottom"), "{opened:?}");
            *now.lock().unwrap() = start + Duration::from_millis(400);
            click(&mut viewer, row, 6);
            viewer.body(18);
            assert_eq!(viewer.body(18), closed);
            assert_eq!(position(&viewer), Position::Latest);
        }
    }
}

#[test]
fn quiet_sections_and_repeated_calls_toggle_independently() {
    let mut viewer = root(Verbosity::Quiet, 0);
    let closed = viewer.body(28);
    click(&mut viewer, row_of(&closed, "failed"), 2);
    let calls = viewer.body(28);
    assert_eq!(
        calls
            .iter()
            .filter(|row| row.contains("read(file.rs)"))
            .count(),
        2
    );
    assert!(!shows(&calls, "my plan"));
    assert!(shows(&calls, "▾ 4 tools called") && shows(&calls, "▸ Thought"));
    assert_eq!(
        calls
            .iter()
            .filter(|row| row.contains("shell(false)"))
            .count(),
        1
    );
    assert!(shows(&calls, "▸ read(file.rs)"));
    let first = row_of(&calls, "read(file.rs)");
    click(&mut viewer, first, 3);
    let opened = viewer.body(28);
    assert!(shows(&opened, "▾ read(file.rs)"));
    assert!(shows(&opened, "first result"));
    assert!(!shows(&opened, "last result"));
    for inert in ["first result", "todo"] {
        click(&mut viewer, row_of(&opened, inert), 0);
        assert_eq!(viewer.body(28), opened);
    }
    let second = opened
        .iter()
        .rposition(|row| row.contains("read(file.rs)"))
        .unwrap() as u16;
    click(&mut viewer, second, 2);
    let both = viewer.body(28);
    assert!(shows(&both, "last result") && shows(&both, "first result"));
    click(&mut viewer, first, 1);
    let last = viewer.body(28);
    assert!(shows(&last, "last result") && !shows(&last, "first result"));
    click(&mut viewer, row_of(&last, "▸ Thought"), 2);
    let together = viewer.body(28);
    assert!(shows(&together, "my plan") && shows(&together, "last result"));
    assert!(shows(&together, "▾ Thought"));
    click(&mut viewer, row_of(&together, "my plan"), 0);
    assert_eq!(viewer.body(28), together);
    click(&mut viewer, row_of(&together, "4 tools called"), 8);
    let thought = viewer.body(28);
    assert!(shows(&thought, "my plan") && shows(&thought, "▸ 4 tools called"));
    assert!(!shows(&thought, "read(file.rs)"));
    click(&mut viewer, row_of(&thought, "tools called"), 2);
    assert_eq!(viewer.body(28), together);
    click(&mut viewer, row_of(&together, "▾ Thought"), 8);
    assert_eq!(viewer.body(28), last);
}

#[test]
fn quiet_and_normal_restore_their_own_open_headers() {
    let mut viewer = root(Verbosity::Quiet, 0);
    let quiet = viewer.body(28);
    click(&mut viewer, row_of(&quiet, "tools called"), 2);
    let tools = viewer.body(28);
    click(&mut viewer, row_of(&tools, "read(file.rs)"), 3);
    let detail = viewer.body(28);
    assert!(shows(&detail, "first result") && !shows(&detail, "last result"));
    viewer.ui.borrow_mut().dispatch(UiAction::ToggleVerbosity);
    let normal = viewer.body(28);
    assert!(shows(&normal, "×2") && !shows(&normal, "first result"));
    click(&mut viewer, row_of(&normal, "shell(false)"), 2);
    let shell = viewer.body(28);
    assert!(shows(&shell, "oops"));
    viewer.ui.borrow_mut().dispatch(UiAction::ToggleVerbosity);
    assert_eq!(viewer.body(28), detail);
    viewer.ui.borrow_mut().dispatch(UiAction::ToggleVerbosity);
    assert_eq!(viewer.body(28), shell);
}

#[test]
fn a_single_call_with_output_opens_and_a_card_with_nothing_more_stays_put() {
    let mut viewer = root(Verbosity::Normal, 0);
    let closed = viewer.body(18);
    click(&mut viewer, row_of(&closed, "todo(done)"), 2);
    assert_eq!(viewer.body(18), closed);
    assert_eq!(position(&viewer), Position::Latest);
    let row = row_of(&closed, "shell(false)");
    click(&mut viewer, row, 0);
    let opened = viewer.body(18);
    assert!(shows(&opened, "oops"), "{opened:?}");
    assert!(!shows(&opened, "first result"));
    click(&mut viewer, row, 1);
    assert_eq!(viewer.body(18), closed);
}

#[test]
fn a_verbose_header_is_inert() {
    let mut viewer = root(Verbosity::Verbose, 0);
    let before = viewer.body(24);
    click(&mut viewer, row_of(&before, "read(file.rs)"), 2);
    assert_eq!(viewer.body(24), before);
    assert_eq!(position(&viewer), Position::Latest);
}

#[test]
fn opening_a_folded_run_at_the_top_keeps_its_first_result_in_reach() {
    let mut viewer = root(Verbosity::Normal, 40);
    let closed = viewer.body(18);
    let height = 18 - row_of(&closed, "×2");
    let folded = viewer.body(height);
    assert!(folded[0].contains("×2"));
    click(&mut viewer, 0, 3);
    let opened = viewer.body(height);
    assert!(opened[0].contains("read(file.rs)"), "{opened:?}");
    assert!(shows(&opened, "first result"), "{opened:?}");
}

#[test]
fn switching_the_view_or_the_level_during_a_press_abandons_it() {
    let mut viewer = root(Verbosity::Normal, 0);
    let child = viewer.list("child", 3);
    let closed = viewer.body(20);
    let row = row_of(&closed, "×2");
    mouse(&mut viewer, DOWN, row, 2);
    viewer.open(child.id());
    viewer.body(20);
    mouse(&mut viewer, UP, row, 2);
    viewer.ui.borrow_mut().dispatch(UiAction::Inspect(None));
    assert_eq!(viewer.body(20), closed);

    mouse(&mut viewer, DOWN, row, 3);
    viewer.ui.borrow_mut().dispatch(UiAction::ToggleVerbosity);
    viewer.body(20);
    mouse(&mut viewer, UP, row, 3);
    assert_eq!(viewer.body(20), root(Verbosity::Verbose, 0).body(20));
}

#[test]
fn returning_to_the_same_level_before_release_cancels_the_press() {
    let mut viewer = root(Verbosity::Quiet, 0);
    let closed = viewer.body(18);
    let row = row_of(&closed, "tools called");
    mouse(&mut viewer, DOWN, row, 2);
    let toggle = Event::Keyboard(KeyEvent::new(Key::Char('o'), KeyModifiers::CONTROL));
    for _ in 0..2 {
        viewer.ui.borrow_mut().dispatch(UiAction::ToggleVerbosity);
        viewer.transcript.on(&toggle);
    }
    mouse(&mut viewer, UP, row, 2);
    assert_eq!(viewer.body(18), closed);
}

#[test]
fn resizing_between_press_and_release_cancels_the_click() {
    let mut viewer = root(Verbosity::Normal, 40);
    let closed = viewer.body(18);
    let row = row_of(&closed, "shell(false)");
    let height = 18 + (row - row_of(&closed, "×2"));
    mouse(&mut viewer, DOWN, row, 2);
    let resized = viewer.body(height);
    assert_eq!(row_of(&resized, "×2"), row);
    mouse(&mut viewer, UP, row, 2);
    assert_eq!(viewer.body(height), resized);
    assert_eq!(position(&viewer), Position::Latest);
    click(&mut viewer, row, 2);
    assert!(shows(&viewer.body(height), "first result"));
}

#[test]
fn a_wheel_drag_or_release_elsewhere_cancels_the_click() {
    let mut viewer = root(Verbosity::Normal, 0);
    let closed = viewer.body(20);
    let row = row_of(&closed, "×2");
    mouse(&mut viewer, DOWN, row, 2);
    mouse(&mut viewer, MouseEventKind::ScrollUp, row, 2);
    mouse(&mut viewer, UP, row, 2);
    assert_eq!(viewer.body(20), closed);
    mouse(&mut viewer, DOWN, row, 3);
    mouse(&mut viewer, UP, 30, 3);
    assert_eq!(viewer.body(20), closed);
    mouse(&mut viewer, DOWN, row, 4);
    mouse(&mut viewer, MouseEventKind::Drag(MouseButton::Left), row, 4);
    mouse(&mut viewer, UP, row, 4);
    assert_eq!(viewer.body(20), closed);
    for (down, up) in [
        (KeyModifiers::SHIFT, KeyModifiers::NONE),
        (KeyModifiers::NONE, KeyModifiers::CONTROL),
    ] {
        for (kind, modifiers) in [(DOWN, down), (UP, up)] {
            viewer.transcript.on(&Event::Mouse(MouseEvent {
                kind,
                row,
                column: 5,
                modifiers,
            }));
        }
        assert_eq!(viewer.body(20), closed);
    }
}

#[derive(Clone, Default)]
struct Copies(Rc<RefCell<Vec<String>>>);

impl Clipboard for Copies {
    fn copy(&mut self, copied: Copied) -> CopyId {
        self.0.borrow_mut().push(copied.text);
        CopyId(1)
    }

    fn finished(&mut self) -> Vec<Delivery> {
        Vec::new()
    }
}

#[test]
fn a_drag_copies_and_two_clicks_toggle_once_and_copy_a_word() {
    let mut viewer = root(Verbosity::Normal, 0);
    let copies = Copies::default();
    let now = Instant::now();
    viewer.transcript = Transcript::new(viewer.agent.clone(), viewer.ui.clone())
        .with_clock(Arc::new(move || now))
        .with_clipboard(Shared::new(Some(Box::new(copies.clone()))));
    let closed = viewer.body(20);
    let row = row_of(&closed, "×2");
    assert!(shows(&closed, "▸ read(file.rs)"));
    mouse(&mut viewer, DOWN, row, 2);
    mouse(&mut viewer, MouseEventKind::Drag(MouseButton::Left), row, 6);
    mouse(&mut viewer, UP, row, 6);
    assert_eq!(copies.0.borrow().as_slice(), ["read"]);
    assert!(!shows(&viewer.body(20), "first result"));
    click(&mut viewer, row, 3);
    assert!(shows(&viewer.body(20), "first result"));
    click(&mut viewer, row, 3);
    assert!(shows(&viewer.body(20), "first result"));
    assert_eq!(copies.0.borrow().as_slice(), ["read", "read"]);
}

fn both_panes_open_with_the_root_hidden() -> Viewer {
    let mut viewer = root(Verbosity::Normal, 0);
    let mut child = child_with_outcome(viewer.fixture.live.session(), "general", None);
    child.turns_mut_for_test().push(work());
    publish_child(
        &mut viewer.fixture,
        &mut viewer.agent.borrow_mut(),
        child.clone(),
    );
    let root_row = row_of(&viewer.body(20), "×2");
    click(&mut viewer, root_row, 0);
    assert!(shows(&viewer.body(20), "first result"));
    viewer.open(child.id());
    let child_closed = viewer.body(20);
    let child_row = row_of(&child_closed, "×2");
    click(&mut viewer, child_row, 1);
    assert!(shows(&viewer.body(20), "first result"));
    viewer.ui.borrow_mut().dispatch(UiAction::Inspect(None));
    assert!(shows(&viewer.body(20), "first result"));
    viewer.open(child.id());
    assert!(shows(&viewer.body(20), "first result"));
    viewer
}

#[test]
fn a_round_trip_restores_both_panes_even_when_the_root_is_hidden() {
    let mut viewer = both_panes_open_with_the_root_hidden();
    for _ in 0..2 {
        viewer.ui.borrow_mut().dispatch(UiAction::ToggleVerbosity);
        viewer.body(20);
    }
    assert!(shows(&viewer.body(20), "first result"));
    viewer.ui.borrow_mut().dispatch(UiAction::Inspect(None));
    assert!(shows(&viewer.body(20), "first result"));
}

#[test]
fn toggling_back_before_the_next_draw_keeps_both_panes_open() {
    let mut viewer = both_panes_open_with_the_root_hidden();
    let toggle = Event::Keyboard(KeyEvent::new(Key::Char('o'), KeyModifiers::CONTROL));
    for _ in 0..2 {
        viewer.ui.borrow_mut().dispatch(UiAction::ToggleVerbosity);
        viewer.transcript.on(&toggle);
    }
    assert!(shows(&viewer.body(20), "first result"));
    viewer.ui.borrow_mut().dispatch(UiAction::Inspect(None));
    assert!(shows(&viewer.body(20), "first result"));
}

#[test]
fn a_scrollback_child_ignores_clicks() {
    let mut viewer = viewer();
    let mut child = child_with_outcome(viewer.fixture.live.session(), "general", None);
    child.turns_mut_for_test().push(work());
    publish_child(
        &mut viewer.fixture,
        &mut viewer.agent.borrow_mut(),
        child.clone(),
    );
    viewer.open(child.id());
    let closed = viewer.body(18);
    assert!(!shows(&closed, "▸") && !shows(&closed, "▾"), "{closed:?}");
    click(&mut viewer, row_of(&closed, "×2"), 3);
    assert_eq!(viewer.body(18), closed);
    assert_eq!(position(&viewer), Position::Latest);
}

#[test]
fn a_new_session_with_the_same_cards_starts_closed() {
    let mut viewer = root(Verbosity::Normal, 0);
    let row = row_of(&viewer.body(20), "×2");
    click(&mut viewer, row, 0);
    assert!(shows(&viewer.body(20), "first result"));
    let mut replacement = Session::new();
    replacement
        .turns_mut_for_test()
        .push((*viewer.fixture.live.session().turns()[0]).clone());
    viewer.fixture.replace(&replacement);
    *viewer.agent.borrow_mut() = viewer.fixture.store();
    let replaced = viewer.body(20);
    assert!(shows(&replaced, "×2"), "{replaced:?}");
}

#[test]
fn changing_the_child_forgets_only_the_childs_open_cards() {
    let mut viewer = root(Verbosity::Normal, 0);
    let mut first = child_with_outcome(viewer.fixture.live.session(), "one", None);
    let mut second = child_with_outcome(viewer.fixture.live.session(), "two", None);
    for session in [&mut first, &mut second] {
        session
            .turns_mut_for_test()
            .push((*viewer.fixture.live.session().turns()[0]).clone());
        publish_child(
            &mut viewer.fixture,
            &mut viewer.agent.borrow_mut(),
            session.clone(),
        );
    }
    let row = row_of(&viewer.body(20), "×2");
    click(&mut viewer, row, 0);
    assert!(shows(&viewer.body(20), "first result"));
    viewer.open(first.id());
    let row = row_of(&viewer.body(20), "×2");
    click(&mut viewer, row, 0);
    assert!(shows(&viewer.body(20), "first result"));
    viewer.open(second.id());
    assert!(shows(&viewer.body(20), "×2"));
    viewer.ui.borrow_mut().dispatch(UiAction::Inspect(None));
    assert!(shows(&viewer.body(20), "first result"));
}
