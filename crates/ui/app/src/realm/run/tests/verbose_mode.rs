use super::*;
use miso_core::types::{Item, ToolItem, ToolItemStatus, fixture_tool_result};
use tuirealm::event::{Key, KeyModifiers};

const BODY: &str = "BODY-MARKER";
const HEADER: &str = "read(src/lib.rs)";

fn read_card() -> Item {
    Item::Tool(ToolItem::fixture(
        "read",
        r#"{"path": "src/lib.rs"}"#,
        ToolItemStatus::Completed,
        Some(fixture_tool_result(
            ToolItemStatus::Completed,
            BODY.to_string(),
        )),
    ))
}

/// A `read` still running, so its card stays in the live tail; Verbose Mode shows its input.
fn session_with_running_read() -> Session {
    let mut session = Session::default();
    session.turns_mut_for_test().push(user_turn("look at it"));
    session.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Streaming,
        vec![Item::Tool(ToolItem::fixture(
            "read",
            format!(r#"{{"path": "src/lib.rs", "note": "{BODY}"}}"#),
            ToolItemStatus::Running,
            None,
        ))],
    ));
    session
}

fn ctrl_o(model: &mut Runtime<FakeTerminal>) {
    send_key_with_modifiers(model, Key::Char('o'), KeyModifiers::CONTROL);
}

#[test]
fn ctrl_o_in_the_composer_toggles_the_transcript_between_header_and_body() {
    let mut model = test_model();
    model.publish(session_with_running_read());

    let normal = frame_text(&mut model);
    assert!(normal.contains(HEADER), "{normal}");
    assert!(!normal.contains(BODY), "Normal is the default: {normal}");

    ctrl_o(&mut model);
    let verbose = frame_text(&mut model);
    assert!(verbose.contains(HEADER), "{verbose}");
    assert!(verbose.contains(BODY), "{verbose}");

    ctrl_o(&mut model);
    assert!(!frame_text(&mut model).contains(BODY));
}

#[test]
fn ctrl_o_leaves_the_draft_alone() {
    let mut model = test_model();
    type_text(&mut model, "abc");
    ctrl_o(&mut model);
    assert!(frame_text(&mut model).contains("abc"));
    type_text(&mut model, "d");
    assert!(frame_text(&mut model).contains("abcd"));
}

#[test]
fn a_toggle_between_turns_never_duplicates_or_drops_a_turn() {
    let mut model = test_model();
    let mut root = Session::new();
    root.turns_mut_for_test().push(user_turn("first ask"));
    root.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Finalized,
        vec![
            read_card(),
            Item::Response(ResponseItem::for_test("first done")),
        ],
    ));
    model.publish(root.clone());
    let normal = frame_text(&mut model);
    assert!(normal.contains(HEADER), "{normal}");
    assert!(!normal.contains(BODY), "{normal}");

    ctrl_o(&mut model);
    root.turns_mut_for_test().push(user_turn("second ask"));
    root.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Finalized,
        vec![
            read_card(),
            Item::Response(ResponseItem::for_test("second done")),
        ],
    ));
    model.publish(root.clone());
    let verbose = frame_text(&mut model);
    assert!(verbose.contains(BODY), "{verbose}");
    ctrl_o(&mut model);
    root.turns_mut_for_test().push(user_turn("third ask"));
    root.turns_mut_for_test()
        .push(assistant_turn("third done", TurnStatus::Finalized));
    model.publish(root);

    let frame = frame_text(&mut model);
    assert_once_in_order(
        &frame,
        &[
            "first ask",
            "first done",
            "second ask",
            "second done",
            "third ask",
            "third done",
        ],
    );
    assert_eq!(frame.matches(HEADER).count(), 2, "{frame}");
}

#[test]
fn the_inspector_shows_the_mode_in_force_when_it_is_reopened() {
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(24),
        ..Default::default()
    });
    let root = Session::new();
    let root_id = harness.root(root.clone());
    let mut child = viewport_child(&root, "Reviewer");
    child.turns_mut_for_test().push(assistant_turn_with_items(
        TurnStatus::Finalized,
        vec![read_card()],
    ));
    harness.child(root_id, child);

    let open_inspector = |harness: &mut UiHarness| {
        harness
            .model
            .submit("/agents".into(), SubmissionSource::Picker);
        tick_picker(&mut harness.model);
        harness.key(Key::Enter);
        harness.frame()
    };

    let normal = open_inspector(&mut harness);
    assert!(normal.contains(HEADER), "{normal}");
    assert!(!normal.contains(BODY), "{normal}");
    harness.key(Key::Esc);

    harness.key_with_modifiers(Key::Char('o'), KeyModifiers::CONTROL);
    let verbose = open_inspector(&mut harness);
    assert!(verbose.contains(HEADER), "{verbose}");
    assert!(verbose.contains(BODY), "{verbose}");
}
