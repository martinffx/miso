//! Starting the MCP servers of one root: connect them all, register their tools, and say how it
//! went.
//!
//! Servers connect in parallel, each within its own startup timeout. Their tools are then
//! registered one at a time in the order of the definitions, so a tool's name never depends on
//! which server answered first. The connections belong to the root's loop: `Connections` is held
//! until the loop ends and kills every server when it drops, whether the loop ended, panicked or
//! was aborted. A Subagent's registry copy holds only a weak handle, so it cannot keep a server
//! alive past the root.

use std::path::Path;
use std::sync::{Arc, Weak};

use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

use crate::agent::shell_permissions::ShellPermissions;
use crate::agent::tools::mcp::{McpCaller, ServerTools, adapt_tools};
use crate::agent::types::{McpProblemEntry, McpServerState, McpState, McpStatus};
use crate::config::{McpConfig, McpProblem};
use crate::mcp::{CallFailure, CallResult, McpConnection};
use crate::project::ClientEnv;
use crate::tool::{ToolRegistry, ToolRegistryError};

/// The live connections of a root. Dropping them ends their servers.
#[derive(Default)]
pub(super) struct Connections {
    _held: Vec<Arc<McpConnection>>,
}

/// Connects the servers of `config`, registers their tools in `registry` and publishes the state
/// through `publish`: first every server as connecting, then how each ended. Does nothing, and
/// publishes nothing, when the configuration has no server and no problem.
pub(super) async fn start(
    config: &McpConfig,
    workspace_root: &Path,
    env: &ClientEnv,
    permissions: &ShellPermissions,
    registry: &mut ToolRegistry,
    mut publish: impl FnMut(McpState),
) -> Connections {
    if config.servers.is_empty() && config.problems.is_empty() {
        return Connections::default();
    }
    let mut problems: Vec<McpProblemEntry> = config.problems.iter().map(entry).collect();
    // A server whose variables do not resolve fails with that reason and is never connected.
    let resolved: Vec<_> = config
        .servers
        .iter()
        .map(|server| server.resolve(env))
        .collect();
    let mut statuses: Vec<McpStatus> = resolved
        .iter()
        .map(|resolved| match resolved {
            Ok(_) => McpStatus::Connecting,
            Err(problem) => McpStatus::Failed(problem.reason.clone()),
        })
        .collect();
    publish(state(config, &statuses, &problems));

    let attempts = resolved.iter().map(|resolved| async move {
        match resolved {
            Ok(server) => Some(McpConnection::connect(server, workspace_root, env).await),
            Err(_) => None,
        }
    });
    let outcomes = futures::future::join_all(attempts).await;

    let mut connected = Vec::new();
    for (index, outcome) in outcomes.into_iter().enumerate() {
        match outcome {
            Some(Ok(connection)) => {
                statuses[index] = McpStatus::Connected;
                connected.push((index, Arc::new(connection)));
            }
            Some(Err(failure)) => statuses[index] = McpStatus::Failed(failure.to_string()),
            None => {}
        }
    }
    // Dropped with this function if it is cancelled before it returns, which ends the servers.
    let connections = Connections {
        _held: connected
            .iter()
            .map(|(_, connection)| Arc::clone(connection))
            .collect(),
    };

    let servers: Vec<ServerTools<'_>> = connected
        .iter()
        .map(|(index, connection)| {
            let server = &config.servers[*index];
            ServerTools {
                server: server.name.clone(),
                only: server.tools.as_deref(),
                listed: connection.tools(),
                caller: Arc::new(Held(Arc::downgrade(connection))),
            }
        })
        .collect();
    let adapted = adapt_tools(&servers, permissions);
    problems.extend(adapted.problems.iter().map(entry));
    for tool in adapted.tools {
        if let Err(error) = registry.register(Arc::new(tool)) {
            problems.push(not_registered(&error));
        }
    }
    publish(state(config, &statuses, &problems));
    connections
}

fn state(config: &McpConfig, statuses: &[McpStatus], problems: &[McpProblemEntry]) -> McpState {
    McpState {
        servers: config
            .servers
            .iter()
            .zip(statuses)
            .map(|(server, status)| McpServerState {
                name: server.name.clone(),
                status: status.clone(),
            })
            .collect(),
        problems: problems.to_vec(),
    }
}

fn entry(problem: &McpProblem) -> McpProblemEntry {
    McpProblemEntry {
        label: problem.label.clone(),
        reason: problem.reason.clone(),
    }
}

/// A tool the registry refused. The library's text can quote the server's schema, so the reason is
/// fixed and the label is the cleaned tool name.
fn not_registered(error: &ToolRegistryError) -> McpProblemEntry {
    let (label, reason) = match error {
        ToolRegistryError::InvalidSchema { tool, .. } => (
            tool,
            "has an input schema that is not valid, so it is not offered",
        ),
        ToolRegistryError::DuplicateName(tool) => {
            (tool, "has the name of another tool, so it is not offered")
        }
    };
    tracing::warn!(tool = %label, "an MCP tool was dropped: {reason}");
    McpProblemEntry {
        label: label.clone(),
        reason: reason.to_owned(),
    }
}

/// Calls through a connection the root owns. Once the root lets go of it, calls fail as a server
/// that is gone.
struct Held(Weak<McpConnection>);

#[async_trait::async_trait]
impl McpCaller for Held {
    async fn call(
        &self,
        tool: &str,
        arguments: Map<String, Value>,
        cancel: &CancellationToken,
    ) -> Result<CallResult, CallFailure> {
        match self.0.upgrade() {
            Some(connection) => connection.call(tool, arguments, cancel).await,
            None => Err(CallFailure::Unavailable),
        }
    }
}
