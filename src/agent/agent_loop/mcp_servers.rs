//! The MCP servers of one loop and the Tool Registry that holds their tools.
//!
//! `McpServers` is the only owner of the registry the loop reads. It builds it from the tools
//! that are not of an MCP server and the tools of every connected server, in the order of the
//! definitions, so a tool's name never depends on which server answered first.
//!
//! Two things say what should run: the servers the saved config allows (`RootServers` and the
//! disabled names, which `follow` takes from every published config) and a reconnect the user asked
//! for. A server changes only between turns. Until then the difference with what runs is pending;
//! the loop calls `settle` when no turn is running, which applies it, and `settle` never waits: a
//! task that the server's `Link` owns connects. A connect that ends during a turn is kept until the
//! next `settle` too. It does not keep an idle root open: a root that closes ends the servers that
//! are still connecting.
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
use crate::config::mcp::{McpServer, clip};
use crate::config::mcp_json::{self, ProjectServers, summarize};
use crate::config::{
    ConfigState, McpConfig, McpProblem, ProjectServerDecision, ProjectServersSummary,
    SavedDefaults, TrustStanding, home_of,
};
use crate::mcp::{CallFailure, CallResult, McpConnection, McpFailure, ProcessSlot};
use crate::project::ClientEnv;
use crate::tool::{ToolRegistry, ToolRegistryError};

/// The servers a root may start, as its trust and the answer for its `.mcp.json` allow. The same
/// for a new root and for one that follows a published config, so both start the same servers.
#[derive(Clone)]
pub(crate) struct RootServers {
    /// The `[mcp.servers]` of `miso.toml` as the process loaded them: a new or edited definition
    /// needs `/restart`.
    miso: McpConfig,
    /// The canonical Workspace Root and HOME, which the trust is worked out from.
    root: PathBuf,
    home: Option<PathBuf>,
    /// What `loaded` was read for. The file is read again only when one of them changes.
    trust: TrustStanding,
    decision: Option<ProjectServerDecision>,
    loaded: ProjectServers,
}

/// The servers of `miso.toml` alone, for a root with no `.mcp.json` to follow.
impl From<McpConfig> for RootServers {
    fn from(miso: McpConfig) -> Self {
        Self {
            loaded: ProjectServers {
                mcp: miso.clone(),
                summary: None,
            },
            miso,
            root: PathBuf::new(),
            home: None,
            trust: TrustStanding::Untrustable,
            decision: None,
        }
    }
}

impl RootServers {
    /// Reads the `.mcp.json` of the canonical `root`, so it blocks. A file that is not the version
    /// `saved` approves adds no server.
    pub(crate) fn read(
        miso: McpConfig,
        root: PathBuf,
        env: &ClientEnv,
        saved: &SavedDefaults,
    ) -> Self {
        Self {
            root,
            home: home_of(env),
            ..Self::from(miso)
        }
        .read_for(saved)
    }

    fn read_for(mut self, saved: &SavedDefaults) -> Self {
        (self.trust, self.decision) = self.standing(saved);
        self.loaded = mcp_json::load(&self.root, &self.trust, &saved.project_servers, &self.miso);
        self
    }

    fn standing(&self, saved: &SavedDefaults) -> (TrustStanding, Option<ProjectServerDecision>) {
        let trust = TrustStanding::of(&self.root, self.home.as_deref(), &saved.projects);
        let decision = trust.key().and_then(|key| saved.project_servers.get(key));
        let decision = decision.copied();
        (trust, decision)
    }

    /// Reads the file again, off the executor, when `saved` changes this root's trust or answer.
    async fn follow(&mut self, saved: &Arc<SavedDefaults>) {
        let (trust, decision) = self.standing(saved);
        if trust == self.trust && decision == self.decision {
            return;
        }
        let (held, saved) = (self.clone(), Arc::clone(saved));
        match tokio::task::spawn_blocking(move || held.read_for(&saved)).await {
            Ok(read) => *self = read,
            Err(error) => tracing::warn!(%error, "`.mcp.json` was not read again"),
        }
    }

    pub(crate) fn trust(&self) -> &TrustStanding {
        &self.trust
    }

    pub(crate) fn summary(&self) -> Option<&ProjectServersSummary> {
        self.loaded.summary.as_ref()
    }
}

pub(crate) struct McpServers {
    /// The built-in and delegation tools.
    tools: Arc<ToolRegistry>,
    /// What the MCP tools ask before a call.
    permissions: ShellPermissions,
    /// What should run: these servers, without those named in `disabled`.
    allowed: RootServers,
    disabled: HashSet<ServerName>,
    servers: Vec<Server>,
    /// Held by the process of the server of this name, so that a later one, also of another
    /// definition or after the server was removed, starts only after it ended.
    slots: HashMap<ServerName, ProcessSlot>,
    /// Where the servers run and the variables they read, for every start of one.
    workspace_root: PathBuf,
    env: ClientEnv,
    /// What was wrong with the tools of the connected servers.
    tool_problems: Vec<McpProblem>,
    /// `tools` and the tools of every connected server.
    registry: Arc<ToolRegistry>,
}

struct Server {
    definition: McpServer,
    link: Link,
    /// The user asked to close the server and start it again.
    reconnect: bool,
    /// The server's own names of the tools in the registry, set when it is rebuilt.
    offered: Vec<String>,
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

impl Link {
    /// Starts connecting in the background. A server whose variables do not resolve fails with that
    /// reason and is never connected.
    fn connect(
        definition: &McpServer,
        slot: ProcessSlot,
        workspace_root: &Path,
        env: &ClientEnv,
    ) -> Self {
        match definition.resolve(env) {
            Ok(server) => {
                let (root, env) = (workspace_root.to_owned(), env.clone());
                let mut task = JoinSet::new();
                task.spawn(async move {
                    McpConnection::connect(&server, &slot, &root, &env)
                        .await
                        .map(Arc::new)
                });
                Self::Connecting(task)
            }
            Err(problem) => Self::Failed(problem.reason),
        }
    }
}

/// Every way to let go of a server ends it. A Subagent's call may hold the connection too, so
/// dropping this handle to it would not be enough.
impl Drop for Link {
    fn drop(&mut self) {
        if let Self::Connected(connection) = self {
            connection.close();
        }
    }
}

impl McpServers {
    /// Connects the servers of `allowed` in parallel, each within its own startup timeout, and
    /// publishes the state through `publish`: first every server as connecting, then how each
    /// ended. A server named in `disabled` is listed as disabled and never started. Publishes
    /// nothing when the configuration has no server and no problem. Dropping the future ends the
    /// servers it started.
    pub(crate) async fn start(
        tools: Arc<ToolRegistry>,
        permissions: ShellPermissions,
        allowed: RootServers,
        disabled: HashSet<ServerName>,
        workspace_root: &Path,
        env: &ClientEnv,
        mut publish: impl FnMut(McpState),
    ) -> Self {
        let mut this = Self {
            registry: Arc::clone(&tools),
            tools,
            permissions,
            allowed,
            disabled,
            servers: Vec::new(),
            slots: HashMap::new(),
            workspace_root: workspace_root.to_owned(),
            env: env.clone(),
            tool_problems: Vec::new(),
        };
        this.apply();
        let first = this.state();
        if first == McpState::default() {
            return this;
        }
        publish(first);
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
            .filter(|server| !server.reconnect && !matches!(server.link, Link::Disabled))?;
        server.reconnect = true;
        Some(self.state())
    }

    /// Takes in what a published config says about this root's servers, and returns the state that
    /// shows what it makes pending, if anything. A failed save leaves the Saved Defaults as they
    /// were, so it changes nothing.
    pub(super) async fn follow(&mut self, config: &ConfigState) -> Option<McpState> {
        let before = self.state();
        self.disabled.clone_from(&config.saved.disabled_servers);
        self.allowed.follow(&config.saved).await;
        let state = self.state();
        (state != before).then_some(state)
    }

    /// The root's `.mcp.json` as last read, for the user to answer.
    pub(super) fn summary(&self) -> Option<&ProjectServersSummary> {
        self.allowed.summary()
    }

    /// Takes in the connects that ended and makes what runs the servers that should. The only
    /// place where the tools of the servers change, so call it only while no turn is running.
    /// Returns the new state when anything changed, and then the registry is a new one too. It
    /// never waits.
    pub(super) fn settle(&mut self) -> Option<McpState> {
        let mut changed = false;
        for server in &mut self.servers {
            if let Link::Arrived(outcome) = &server.link {
                server.link = match outcome {
                    Ok(connection) => Link::Connected(Arc::clone(connection)),
                    Err(failure) => Link::Failed(failure.to_string()),
                };
                changed = true;
            }
        }
        // With no server pending, each one that runs should, so only an added one changes the count.
        if self.servers.iter().any(|server| self.pending(server))
            || self.servers.len() != self.allowed.loaded.mcp.servers.len()
        {
            self.apply();
            changed = true;
        }
        changed.then(|| {
            self.rebuild();
            self.state()
        })
    }

    /// Whether the next `settle` changes `server`: it is to be removed, replaced, stopped, started
    /// or reconnected.
    fn pending(&self, server: &Server) -> bool {
        let name = &server.definition.name;
        let allowed = &self.allowed.loaded.mcp.servers;
        server.reconnect
            || !allowed.contains(&server.definition)
            || self.disabled.contains(name) != matches!(server.link, Link::Disabled)
    }

    /// Ends every server that is pending and starts those that should run, in the order of the
    /// definitions. A server with nothing pending is left alone.
    fn apply(&mut self) {
        let (mut kept, ended): (Vec<_>, Vec<_>) = std::mem::take(&mut self.servers)
            .into_iter()
            .partition(|server| !self.pending(server));
        drop(ended);
        for definition in &self.allowed.loaded.mcp.servers {
            let name = &definition.name;
            let running = kept.iter().position(|kept| kept.definition.name == *name);
            self.servers.push(match running {
                Some(index) => kept.swap_remove(index),
                None => Server {
                    definition: definition.clone(),
                    link: if self.disabled.contains(name) {
                        Link::Disabled
                    } else {
                        let slot = self.slots.entry(name.clone()).or_default().clone();
                        Link::connect(definition, slot, &self.workspace_root, &self.env)
                    },
                    reconnect: false,
                    offered: Vec::new(),
                },
            });
        }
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
                Ok(()) => offered.entry(server).or_default().push(clip(&own_name)),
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
                    pending: self.pending(server),
                })
                .collect(),
            problems: [
                &self.allowed.loaded.mcp.problems[..],
                &self.tool_problems[..],
            ]
            .concat(),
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
