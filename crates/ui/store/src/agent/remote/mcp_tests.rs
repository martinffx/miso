//! The MCP state the store holds, driven through the fake Daemon connection.

use super::tests::{Rig, snapshot};
use super::*;
use miso_core::types::Session;

#[test]
fn a_late_store_starts_with_the_mcp_state_and_a_live_change_replaces_it() {
    use miso_core::types::{McpServerState, McpState, McpStatus};
    let state = |status| {
        std::sync::Arc::new(McpState {
            servers: vec![McpServerState::new("docs", status)],
            problems: Vec::new(),
        })
    };
    let mut rig = Rig::over(Snapshot {
        mcp: Some(state(McpStatus::Connecting)),
        ..snapshot(Session::default())
    });
    let held = |rig: &Rig| {
        rig.session()
            .live()
            .mcp()
            .map(|state| state.servers[0].status.clone())
    };
    assert_eq!(held(&rig), Some(McpStatus::Connecting));

    rig.update(Update::Live {
        after_seq: 0,
        change: LiveChange::Mcp(state(McpStatus::Connected)),
    });

    assert_eq!(held(&rig), Some(McpStatus::Connected));
}

#[test]
fn a_snapshots_project_servers_are_replaced_and_cleared_by_live_changes() {
    use miso_core::config::{FileHash, ProjectServersSummary, ServerAnswer};
    let summary = |answer| {
        std::sync::Arc::new(ProjectServersSummary {
            hash: FileHash::of(b"{}"),
            answer,
            servers: Vec::new(),
        })
    };
    let mut rig = Rig::over(Snapshot {
        project_servers: Some(summary(None)),
        ..snapshot(Session::default())
    });
    let held = |rig: &Rig| rig.session().live().project_servers().map(|s| s.answer);
    assert_eq!(held(&rig), Some(None));

    let approved = Some(ServerAnswer::Approved);
    for (published, expected) in [(Some(summary(approved)), Some(approved)), (None, None)] {
        rig.update(Update::Live {
            after_seq: 0,
            change: LiveChange::ProjectServers(published),
        });

        assert_eq!(held(&rig), expected);
    }
}
