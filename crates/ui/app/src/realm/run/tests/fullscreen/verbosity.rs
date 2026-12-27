use super::mouse::{LEFT, mouse};
use super::*;
use std::sync::Mutex;
use tuirealm::event::{MouseButton, MouseEventKind};

fn quiet(wall_clock: WallClock) -> UiHarness {
    UiHarness::build_with(
        FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        },
        frozen_clock(),
        |mut opts| {
            opts.selection_metadata.display_mode = DisplayMode::Fullscreen;
            opts.selection_metadata.verbosity = Verbosity::Quiet;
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
    let mut harness = quiet(fixed_wall_clock());
    let mut root = Session::new();
    root.turns_mut_for_test().push(tool_turn("hidden needle"));
    harness.root(root);
    harness
}

pub(super) fn click(harness: &mut UiHarness, text: &str) -> String {
    let row = row_of(&harness.last_frame(), text);
    mouse(harness, LEFT, 3, row);
    mouse(harness, MouseEventKind::Up(MouseButton::Left), 3, row);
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
fn quiet_starts_with_a_count_and_ctrl_o_cycles_back_to_it() {
    let mut harness = with_read();
    let quiet = harness.frame();
    assert!(quiet.contains("1 tool called"), "{quiet}");
    assert!(!quiet.contains("read(a.rs)"), "{quiet}");
    assert_eq!(harness.frame(), quiet);
    let cycle = |harness: &mut UiHarness| {
        harness.key_with_modifiers(Key::Char('o'), KeyModifiers::CONTROL);
        harness.frame()
    };
    let normal = cycle(&mut harness);
    assert!(normal.contains("read(a.rs)"), "{normal}");
    assert!(!normal.contains("hidden needle"), "{normal}");
    let verbose = cycle(&mut harness);
    assert!(verbose.contains("hidden needle"), "{verbose}");
    assert_eq!(cycle(&mut harness), quiet);
}

#[test]
fn quiet_counts_seconds_without_a_publish_or_a_change_of_animation_phase() {
    let thinking = ReasoningItem::new("hidden thought", ReasoningItemStatus::Running);
    let start = DateTime::<Utc>::from(thinking.started_at().unwrap());
    let now = Arc::new(Mutex::new(start + chrono::Duration::seconds(2)));
    let clock = now.clone();
    let mut harness = quiet(Arc::new(move || *clock.lock().unwrap()));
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

    *now.lock().unwrap() += chrono::Duration::seconds(3);
    let later = harness.frame();
    assert!(later.contains("Thinking… (5s)"), "{later}");
    assert_eq!(harness.frame(), later);
}
