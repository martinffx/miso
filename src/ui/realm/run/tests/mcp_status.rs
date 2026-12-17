use super::session_fixtures::viewport_child;
use super::*;
use crate::agent::mcp_permissions::ServerName;
use crate::agent::types::{McpServerState, McpState, McpStatus};

fn failed_git() -> std::sync::Arc<McpState> {
    std::sync::Arc::new(McpState {
        servers: vec![McpServerState {
            name: ServerName::try_from("git".to_string()).unwrap(),
            status: McpStatus::Failed("timed out".into()),
        }],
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
    assert_eq!(harness.focus(), Some(Id::AgentInspector));
    assert_eq!(row_of(&harness.frame(), "MCP git"), None);
    harness.key(Key::Esc);
    assert!(row_of(&harness.frame(), "MCP git: timed out").is_some());
}
