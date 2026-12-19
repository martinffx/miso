//! The MCP servers of one loop and the Tool Registry that holds their tools.
//!
//! `McpServers` is the only owner of the registry the loop reads. It builds it from the tools
//! that are not of an MCP server and the tools of every connected server, in the order of the
//! definitions, so a tool's name never depends on which server answered first.
//!
//! The connections belong to the loop: dropping `McpServers` closes every server, whether the
//! loop ended, panicked or was aborted. A Subagent's registry copy holds only a weak handle, so it
//! cannot keep a server alive past the root.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Weak};

use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

use crate::agent::mcp_permissions::ServerName;
use crate::agent::shell_permissions::ShellPermissions;
use crate::agent::tools::mcp::{McpCaller, ServerTools, adapt_tools};
use crate::agent::types::{McpServerState, McpState, McpStatus};
use crate::config::mcp::McpServer;
use crate::config::mcp_json::summarize;
use crate::config::{McpConfig, McpProblem};
use crate::mcp::{CallFailure, CallResult, McpConnection};
use crate::project::ClientEnv;
use crate::tool::{ToolRegistry, ToolRegistryError};

pub(crate) struct McpServers {
    /// The built-in and delegation tools.
    tools: Arc<ToolRegistry>,
    /// What the MCP tools ask before a call.
    permissions: ShellPermissions,
    servers: Vec<Server>,
    config_problems: Vec<McpProblem>,
    /// What was wrong with the tools of the connected servers.
    tool_problems: Vec<McpProblem>,
    /// `tools` and the tools of every connected server.
    registry: Arc<ToolRegistry>,
}

struct Server {
    definition: McpServer,
    link: Link,
    /// The server's own names of the tools in the registry, set when it is rebuilt.
    offered: Vec<String>,
}

enum Link {
    /// Turned off in `miso.toml`: never resolved or connected.
    Disabled,
    Connecting,
    Connected(Arc<McpConnection>),
    Failed(String),
}

impl McpServers {
    /// Connects the servers of `config` in parallel, each within its own startup timeout, and
    /// publishes the state through `publish`: first every server as connecting, then how each
    /// ended. A server named in `disabled` is listed as disabled and never started. Publishes
    /// nothing when the configuration has no server and no problem. Dropping the future ends the
    /// servers it started.
    pub(crate) async fn start(
        tools: Arc<ToolRegistry>,
        permissions: ShellPermissions,
        config: McpConfig,
        disabled: &HashSet<ServerName>,
        workspace_root: &Path,
        env: &ClientEnv,
        mut publish: impl FnMut(McpState),
    ) -> Self {
        // A server whose variables do not resolve fails with that reason and is never connected.
        let (servers, resolved): (Vec<_>, Vec<_>) = config
            .servers
            .into_iter()
            .map(|definition| {
                let (link, resolved) = if disabled.contains(&definition.name) {
                    (Link::Disabled, None)
                } else {
                    match definition.resolve(env) {
                        Ok(resolved) => (Link::Connecting, Some(resolved)),
                        Err(problem) => (Link::Failed(problem.reason), None),
                    }
                };
                let offered = Vec::new();
                let server = Server {
                    definition,
                    link,
                    offered,
                };
                (server, resolved)
            })
            .unzip();
        let mut this = Self {
            registry: Arc::clone(&tools),
            tools,
            permissions,
            servers,
            config_problems: config.problems,
            tool_problems: Vec::new(),
        };
        if this.servers.is_empty() && this.config_problems.is_empty() {
            return this;
        }
        publish(this.state());

        let attempts = resolved.iter().map(|resolved| async move {
            match resolved {
                Some(server) => Some(McpConnection::connect(server, workspace_root, env).await),
                None => None,
            }
        });
        let outcomes = futures::future::join_all(attempts).await;
        for (server, outcome) in this.servers.iter_mut().zip(outcomes) {
            match outcome {
                Some(Ok(connection)) => server.link = Link::Connected(Arc::new(connection)),
                Some(Err(failure)) => server.link = Link::Failed(failure.to_string()),
                None => {}
            }
        }
        this.rebuild();
        publish(this.state());
        this
    }

    /// The tools the next Provider Call and tool call read.
    pub(crate) fn registry(&self) -> &Arc<ToolRegistry> {
        &self.registry
    }

    /// Takes the other tools and the permissions of a `/reload`. The running connections stay, and
    /// their tools ask the new permissions.
    pub(super) fn reload(&mut self, tools: Arc<ToolRegistry>, permissions: ShellPermissions) {
        self.tools = tools;
        self.permissions = permissions;
        self.rebuild();
    }

    fn rebuild(&mut self) {
        let connected: Vec<ServerTools<'_>> = self
            .servers
            .iter()
            .filter_map(|server| match &server.link {
                Link::Connected(connection) => Some(ServerTools {
                    server: server.definition.name.clone(),
                    only: server.definition.tools.as_deref(),
                    listed: connection.tools(),
                    caller: Arc::new(Held(Arc::downgrade(connection))),
                }),
                Link::Disabled | Link::Connecting | Link::Failed(_) => None,
            })
            .collect();
        let adapted = adapt_tools(&connected, &self.permissions);
        let mut problems = adapted.problems;
        let mut registry = (*self.tools).clone();
        let mut offered: HashMap<ServerName, Vec<String>> = HashMap::new();
        for tool in adapted.tools {
            let (server, own_name) = (tool.server().clone(), tool.own_name().to_owned());
            match registry.register(Arc::new(tool)) {
                Ok(()) => offered.entry(server).or_default().push(own_name),
                Err(error) => problems.push(not_registered(&error)),
            }
        }
        for server in &mut self.servers {
            server.offered = offered.remove(&server.definition.name).unwrap_or_default();
        }
        self.tool_problems = problems;
        self.registry = Arc::new(registry);
    }

    fn state(&self) -> McpState {
        McpState {
            servers: self
                .servers
                .iter()
                .map(|server| McpServerState {
                    name: server.definition.name.clone(),
                    status: match &server.link {
                        Link::Disabled => McpStatus::Disabled,
                        Link::Connecting => McpStatus::Connecting,
                        Link::Connected(_) => McpStatus::Connected,
                        Link::Failed(reason) => McpStatus::Failed(reason.clone()),
                    },
                    source: server.definition.source,
                    summary: Some(summarize(&server.definition)),
                    tools: server.offered.clone(),
                    // Nothing sets it yet: changes apply between turns.
                    pending: false,
                })
                .collect(),
            problems: [&self.config_problems[..], &self.tool_problems[..]].concat(),
        }
    }
}

/// A tool the registry refused. The library's text can quote the server's schema, so the reason is
/// fixed and the label is the cleaned tool name.
fn not_registered(error: &ToolRegistryError) -> McpProblem {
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
    McpProblem {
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
