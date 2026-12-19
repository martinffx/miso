use super::session_fixtures::{simple_call, viewport_child};
use super::*;
use crate::agent::types::{McpServerState, McpState, McpStatus};

fn failed_git() -> std::sync::Arc<McpState> {
    std::sync::Arc::new(McpState {
        servers: vec![McpServerState::new(
            "git",
            McpStatus::Failed("timed out".into()),
        )],
        problems: Vec::new(),
    })
}

fn row_of(frame: &str, text: &str) -> Option<usize> {
    frame.lines().position(|row| row.contains(text))
}

#[test]
fn a_failed_server_shows_above_the_composer_in_the_root_and_not_under_the_inspector() {
    use tuirealm::event::Key;
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(24),
        ..Default::default()
    });
    let root = Session::new();
    let root_id = harness.root(root.clone());
    harness.child(root_id, viewport_child(&root, "Reviewer"));
    assert_eq!(row_of(&harness.frame(), "MCP git"), None);

    harness
        .model
        .update_published(|session| session.live_mut().set_mcp(failed_git()));
    let frame = harness.frame();
    let mcp = row_of(&frame, "MCP git: timed out").expect(&frame);
    let composer = frame
        .lines()
        .position(|row| row.starts_with('>'))
        .expect(&frame);
    assert!(mcp < composer, "{frame}");

    // Another frame with nothing new draws the same rows.
    assert_eq!(harness.frame(), frame);

    harness.inspect_first_agent();
    assert_eq!(harness.focus(), Some(Id::Composer));
    assert_eq!(row_of(&harness.frame(), "MCP git"), None);
    harness.key(Key::Esc);
    assert!(row_of(&harness.frame(), "MCP git: timed out").is_some());
}

/// The way a user reads the MCP tab from a Subagent's view, with the real Screen and focus.
#[test]
fn the_mcp_tab_of_config_offers_no_action_over_a_subagents_view() {
    use tuirealm::event::Key;
    for viewing in [true, false] {
        let mut harness = UiHarness::with_terminal(FakeTerminal {
            screen_height: Some(24),
            ..Default::default()
        });
        let root = Session::new();
        let root_id = harness.root(root.clone());
        harness.child(root_id, viewport_child(&root, "Reviewer"));
        harness
            .model
            .update_published(|session| session.live_mut().set_mcp(failed_git()));
        harness.frame();
        if viewing {
            harness.inspect_first_agent();
            harness.frame();
        }
        harness.open_config();
        harness.frame();
        assert_eq!(harness.focus(), Some(Id::Config));
        assert_eq!(harness.model.screen().viewed().is_some(), viewing);
        for key in [Key::Right, Key::Right, Key::Right, Key::Right, Key::Enter] {
            harness.advance(std::time::Duration::from_secs(1));
            harness.key(key);
            harness.frame();
        }
        let frame = harness.frame();
        assert!(frame.contains("error: timed out"), "{frame}");
        assert_eq!(frame.contains("1. Reconnect"), !viewing, "{frame}");
        harness.commands();
        harness.advance(std::time::Duration::from_secs(1));
        harness.key(Key::Enter);
        assert_eq!(harness.commands().is_empty(), viewing);
    }
}

#[test]
fn a_second_enter_meant_for_an_approval_does_not_choose_in_the_mcp_tab_behind_it() {
    use tuirealm::event::Key;
    let second = std::time::Duration::from_secs(1);
    let mut harness = UiHarness::with_terminal(FakeTerminal {
        screen_height: Some(24),
        ..Default::default()
    });
    let root = Session::new();
    harness.root(root.clone());
    harness
        .model
        .update_published(|session| session.live_mut().set_mcp(failed_git()));
    harness.frame();
    harness.open_config();
    harness.frame();
    for key in [Key::Right, Key::Right, Key::Right, Key::Right, Key::Enter] {
        harness.advance(second);
        harness.key(key);
        harness.frame();
    }
    harness.advance(second);
    assert!(harness.frame().contains("1. Reconnect"));

    let child = harness.waiting_child(vec![simple_call(uuid::Uuid::new_v4(), "test")]);
    harness.frame();
    assert_eq!(harness.focus(), Some(Id::Approval));
    harness.advance(second);
    harness.key(Key::Enter);
    harness.clear_waiting(child);
    harness.frame();
    assert_eq!(harness.focus(), Some(Id::Config));
    harness.commands();

    harness.key(Key::Enter);
    assert!(harness.commands().is_empty());
    harness.frame();
    harness.advance(second);
    harness.key(Key::Enter);
    assert!(matches!(
        harness.commands().as_slice(),
        [Action::McpServer { .. }]
    ));
}
