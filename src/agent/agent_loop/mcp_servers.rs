//! The MCP servers of one loop and the Tool Registry that holds their tools.
//!
//! `McpServers` is the only owner of the registry the loop reads. It builds it from the tools
//! that are not of an MCP server and the tools of every connected server, in the order of the
//! definitions, so a tool's name never depends on which server answered first.
//!
//! A server changes only between turns. A change is asked for at any time and waits as pending; the
//! loop calls `settle` when no turn is running, which applies it, and no step here waits: a task
//! that the server's `Link` owns closes and connects. A connect that ends during a turn is kept
//! until the next `settle` too. It does not keep an idle root open: a root that closes ends the
//! servers that are still connecting.
//!
//! The connections belong to the loop: dropping `McpServers` closes every server, whether the
//! loop ended, panicked or was aborted. A Subagent's registry copy holds only a weak handle, so it
//! cannot keep a server alive past the root.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::task::Poll;

use serde_json::{Map, Value};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::agent::live_session::LiveSession;
use crate::agent::mcp_permissions::ServerName;
use crate::agent::shell_permissions::ShellPermissions;
use crate::agent::tools::mcp::{McpCaller, ServerTools, adapt_tools};
use crate::agent::types::{LiveChange, McpServerState, McpState, McpStatus};
use crate::config::mcp::McpServer;
use crate::config::mcp_json::summarize;
use crate::config::{McpConfig, McpProblem};
use crate::mcp::{CallFailure, CallResult, McpConnection, McpFailure, ProcessSlot};
use crate::project::ClientEnv;
use crate::tool::{ToolRegistry, ToolRegistryError};

pub(crate) struct McpServers {
    /// The built-in and delegation tools.
    tools: Arc<ToolRegistry>,
    /// What the MCP tools ask before a call.
    permissions: ShellPermissions,
    servers: Vec<Server>,
    /// Where the servers run and the variables they read, for every start of one.
    workspace_root: PathBuf,
    env: ClientEnv,
    config_problems: Vec<McpProblem>,
    /// What was wrong with the tools of the connected servers.
    tool_problems: Vec<McpProblem>,
    /// `tools` and the tools of every connected server.
    registry: Arc<ToolRegistry>,
}

struct Server {
    definition: McpServer,
    link: Link,
    /// What `settle` must do to the server once no turn is running.
    pending: Option<Change>,
    /// Held by the server's process, so the next one starts only after it ended.
    slot: ProcessSlot,
    /// The server's own names of the tools in the registry, set when it is rebuilt.
    offered: Vec<String>,
}

enum Change {
    Reconnect,
}

type Connected = Result<Arc<McpConnection>, McpFailure>;

enum Link {
    /// Turned off in `miso.toml`: never resolved or connected.
    Disabled,
    /// The one task that connects. Dropping the set aborts it, which ends a process it started.
    Connecting(JoinSet<Connected>),
    /// The connect ended, and `settle` has not taken it in yet: to everyone else the server is
    /// still connecting.
    Arrived(Connected),
    Connected(Arc<McpConnection>),
    Failed(String),
}

impl Server {
    /// Starts connecting in the background, in place of whatever the server was doing. A server
    /// whose variables do not resolve fails with that reason and is never connected.
    fn connect(&mut self, workspace_root: &Path, env: &ClientEnv) {
        // A Subagent's call may hold the connection too, so letting go of it is not enough.
        if let Link::Connected(connection) = &self.link {
            connection.close();
        }
        self.link = match self.definition.resolve(env) {
            Ok(server) => {
                let (slot, root, env) = (self.slot.clone(), workspace_root.to_owned(), env.clone());
                let mut task = JoinSet::new();
                task.spawn(async move {
                    McpConnection::connect(&server, &slot, &root, &env)
                        .await
                        .map(Arc::new)
                });
                Link::Connecting(task)
            }
            Err(problem) => Link::Failed(problem.reason),
        };
    }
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
        let servers = config
            .servers
            .into_iter()
            .map(|definition| {
                let off = disabled.contains(&definition.name);
                let mut server = Server {
                    definition,
                    link: Link::Disabled,
                    pending: None,
                    slot: ProcessSlot::default(),
                    offered: Vec::new(),
                };
                if !off {
                    server.connect(workspace_root, env);
                }
                server
            })
            .collect();
        let mut this = Self {
            registry: Arc::clone(&tools),
            tools,
            permissions,
            servers,
            workspace_root: workspace_root.to_owned(),
            env: env.clone(),
            config_problems: config.problems,
            tool_problems: Vec::new(),
        };
        if this.servers.is_empty() && this.config_problems.is_empty() {
            return this;
        }
        publish(this.state());
        while this
            .servers
            .iter()
            .any(|server| matches!(server.link, Link::Connecting(_)))
        {
            this.connect_ended().await;
        }
        if let Some(state) = this.settle() {
            publish(state);
        }
        this
    }

    /// Asks for `name` to be closed and started again by the next `settle`, and returns the state
    /// that says so. None when nothing changes: the name is unknown, the server is disabled, or it
    /// already waits for this.
    pub(super) fn reconnect(&mut self, name: &ServerName) -> Option<McpState> {
        let server = self
            .servers
            .iter_mut()
            .find(|server| server.definition.name == *name)
            .filter(|server| server.pending.is_none() && !matches!(server.link, Link::Disabled))?;
        server.pending = Some(Change::Reconnect);
        Some(self.state())
    }

    /// Applies what is pending and takes in the connects that ended. The only place where the
    /// tools of the servers change, so call it only while no turn is running. Returns the new
    /// state when anything changed, and then the registry is a new one too. It never waits.
    pub(super) fn settle(&mut self) -> Option<McpState> {
        let mut changed = false;
        for server in &mut self.servers {
            match (server.pending.take(), &server.link) {
                (Some(Change::Reconnect), _) => server.connect(&self.workspace_root, &self.env),
                (None, Link::Arrived(outcome)) => {
                    server.link = match outcome {
                        Ok(connection) => Link::Connected(Arc::clone(connection)),
                        Err(failure) => Link::Failed(failure.to_string()),
                    };
                }
                (None, _) => continue,
            }
            changed = true;
        }
        changed.then(|| {
            self.rebuild();
            self.state()
        })
    }

    /// Resolves when a connect has ended, once for each, and never while none runs. `settle` then
    /// takes it in. Cancel-safe: the result is kept in the same poll that finds it.
    pub(super) async fn connect_ended(&mut self) {
        std::future::poll_fn(|cx| {
            for server in &mut self.servers {
                if let Link::Connecting(task) = &mut server.link
                    && let Poll::Ready(Some(ended)) = task.poll_join_next(cx)
                {
                    // A task only fails to join when it panicked.
                    server.link = Link::Arrived(ended.unwrap_or(Err(McpFailure::NotStarted)));
                    return Poll::Ready(());
                }
            }
            Poll::Pending
        })
        .await;
    }

    /// The tools the next Provider Call and tool call read.
    pub(crate) fn registry(&self) -> &Arc<ToolRegistry> {
        &self.registry
    }

    /// Takes the other tools and the permissions of a `/reload`, which may land during a turn. The
    /// running connections stay, and their tools ask the new permissions. What is pending or has
    /// arrived still waits for `settle`.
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
                Link::Disabled | Link::Connecting(_) | Link::Arrived(_) | Link::Failed(_) => None,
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
                        Link::Connecting(_) | Link::Arrived(_) => McpStatus::Connecting,
                        Link::Connected(_) => McpStatus::Connected,
                        Link::Failed(reason) => McpStatus::Failed(reason.clone()),
                    },
                    source: server.definition.source,
                    summary: Some(summarize(&server.definition)),
                    tools: server.offered.clone(),
                    pending: server.pending.is_some(),
                })
                .collect(),
            problems: [&self.config_problems[..], &self.tool_problems[..]].concat(),
        }
    }
}

pub(super) fn publish(live: &mut LiveSession, state: McpState) {
    live.change(|draft| draft.emit(LiveChange::Mcp(Arc::new(state))));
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
