//! The MCP state the store holds, driven through the fake Daemon connection.

use super::tests::{Rig, snapshot};
use super::*;

#[test]
fn a_late_store_starts_with_the_mcp_state_and_a_live_change_replaces_it() {
    use crate::agent::mcp_permissions::ServerName;
    use crate::agent::types::{McpServerState, McpState, McpStatus};
    let state = |status| {
        std::sync::Arc::new(McpState {
            servers: vec![McpServerState {
                name: ServerName::try_from("docs".to_owned()).unwrap(),
                status,
            }],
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
