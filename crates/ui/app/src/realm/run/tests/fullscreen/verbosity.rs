use super::mouse::{LEFT, mouse};
use super::*;
use std::sync::Mutex;
use tuirealm::event::{MouseButton, MouseEventKind};

fn launch(level: Verbosity, wall_clock: WallClock) -> UiHarness {
    UiHarness::build_with(
        FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        },
        frozen_clock(),
        |mut opts| {
            opts.selection_metadata.display_mode = DisplayMode::Fullscreen;
            opts.selection_metadata.verbosity = level;
            opts.wall_clock = wall_clock;
            opts
        },
    )
}

/// A finished read whose output appears in verbose or when opened by a click.
pub(super) fn tool_turn(output: &str) -> Turn {
    let result =
        miso_core::types::fixture_tool_result(ToolItemStatus::Completed, output.to_string());
    let item = Item::Tool(ToolItem::fixture(
        "read",
        r#"{"path":"a.rs"}"#,
        ToolItemStatus::Completed,
        Some(result),
    ));
    assistant_turn_with_items(TurnStatus::Finalized, vec![item])
}

pub(super) fn with_read() -> UiHarness {
    read_at(Verbosity::Quiet)
}

fn read_at(level: Verbosity) -> UiHarness {
    let mut harness = launch(level, fixed_wall_clock());
    let mut root = Session::new();
    root.turns_mut_for_test().push(tool_turn("hidden needle"));
    harness.root(root);
    harness
}

fn toggle(harness: &mut UiHarness) -> String {
    harness.key_with_modifiers(Key::Char('o'), KeyModifiers::CONTROL);
    harness.frame()
}

pub(super) fn click(harness: &mut UiHarness, text: &str) -> String {
    let frame = harness.last_frame();
    let row = row_of(&frame, text);
    let (before, _) = frame.lines().nth(row).unwrap().split_once(text).unwrap();
    let column = (before.chars().count() + text.chars().count() / 2) as u16;
    mouse(harness, LEFT, column, row);
    mouse(harness, MouseEventKind::Up(MouseButton::Left), column, row);
    harness.frame()
}

#[test]
fn startup_verbosity_reaches_the_ui_store_once() {
    let mut harness = with_read();
    let first = harness.frame();
    assert!(first.contains("1 tool called"), "{first}");
    assert!(!first.contains("read(a.rs)"), "{first}");
    assert!(!first.contains("hidden needle"), "{first}");
    harness.key_with_modifiers(Key::Char('o'), KeyModifiers::CONTROL);
    for _ in 0..2 {
        let frame = harness.frame();
        assert!(frame.contains("read(a.rs)"), "{frame}");
        assert!(!frame.contains("hidden needle"), "{frame}");
        assert!(!frame.contains("1 tool called"), "{frame}");
    }
}

#[test]
fn ctrl_o_returns_to_quiet_with_only_its_own_opened_detail() {
    let mut harness = with_read();
    let quiet = harness.frame();
    assert!(quiet.contains("1 tool called"), "{quiet}");
    assert!(!quiet.contains("read(a.rs)"), "{quiet}");
    assert_eq!(harness.frame(), quiet);
    let normal = toggle(&mut harness);
    assert!(normal.contains("read(a.rs)"), "{normal}");
    assert!(!normal.contains("hidden needle"), "{normal}");
    assert_eq!(toggle(&mut harness), quiet);
    let tools = click(&mut harness, "1 tool called");
    assert!(
        tools.contains("▾ 1 tool called") && tools.contains("▸ read(a.rs)"),
        "{tools}"
    );
    let opened = click(&mut harness, "read(a.rs)");
    assert!(
        opened.contains("▾ read(a.rs)") && opened.contains("hidden needle"),
        "{opened}"
    );
    assert!(!toggle(&mut harness).contains("hidden needle"));
    assert_eq!(toggle(&mut harness), opened);
}

#[test]
fn the_wrapped_count_stays_clickable_on_a_narrow_terminal() {
    let mut harness = with_read();
    harness.model.terminal.as_mut().unwrap().width = 13;
    let closed = harness.frame();
    assert!(closed.contains("▸ 1 tool"), "{closed}");
    assert!(row_of(&closed, "called") > row_of(&closed, "1 tool"));
    let opened = click(&mut harness, "called");
    assert!(
        opened.contains("▾ 1 tool") && opened.contains("▸ read"),
        "{opened}"
    );
    let folded = click(&mut harness, "1 tool");
    assert!(
        folded.contains("▸ 1 tool") && !folded.contains("read(a"),
        "{folded}"
    );
}

#[test]
fn normal_and_verbose_switch_back_and_forth_without_folding_the_call() {
    for level in [Verbosity::Normal, Verbosity::Verbose] {
        let mut harness = read_at(level);
        let first = harness.frame();
        let second = toggle(&mut harness);
        for frame in [&first, &second] {
            assert!(frame.contains("read(a.rs)"), "{frame}");
            assert!(!frame.contains("1 tool called"), "{frame}");
        }
        assert_eq!(first.contains("hidden needle"), level == Verbosity::Verbose);
        assert_eq!(second.contains("hidden needle"), level == Verbosity::Normal);
        assert_eq!(toggle(&mut harness), first);
    }
}

#[test]
fn quiet_counts_seconds_without_a_publish_or_a_change_of_animation_phase() {
    let thinking = ReasoningItem::new("hidden thought", ReasoningItemStatus::Running);
    let start = DateTime::<Utc>::from(thinking.started_at().unwrap());
    let now = Arc::new(Mutex::new(start + chrono::Duration::seconds(2)));
    let clock = now.clone();
    let mut harness = launch(Verbosity::Quiet, Arc::new(move || *clock.lock().unwrap()));
    let mut root = Session::new();
    root.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Streaming,
        vec![Item::Reasoning(thinking)],
    ));
    harness.root(root);
    let first = harness.frame();
    assert!(first.contains("Thinking… (2s)"), "{first}");
    assert!(!first.contains("hidden thought"), "{first}");
    assert_eq!(harness.frame(), first);

    let expanded = click(&mut harness, "Thinking…");
    assert!(
        expanded.contains("▾") && expanded.contains("hidden thought"),
        "{expanded}"
    );

    *now.lock().unwrap() += chrono::Duration::seconds(3);
    let later = harness.frame();
    assert!(later.contains("Thinking… (5s)"), "{later}");
    assert!(later.contains("hidden thought"), "{later}");
    assert_eq!(later.matches("Thinking…").count(), 1);
    assert_eq!(harness.frame(), later);
}
