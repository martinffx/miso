//! The typed messages: what a Client asks and what the daemon answers and announces. Each is
//! parsed once from a line into one of these, so the server and the Client never see raw JSON.

use super::MIN_SUPPORTED;
use super::codec::Incoming;
use super::error::{Fault, RpcError};
use miso_core::config::{ModelId, ProjectServersSummary};
use miso_core::definitions::AgentCatalog;
use miso_core::file_search::FileReference;
use miso_core::git_snapshot::GitSnapshot;
use miso_core::project::SessionOrigin;
use miso_core::prompt::ModeCatalogEntry;
use miso_core::protocol::{Action, Reply, RequestId};
use miso_core::provider::types::ProviderPause;
use miso_core::session_log::ListedSession;
use miso_core::session_log::{LogLine, Seq};
use miso_core::shell_permissions::PermissionsOverview;
use miso_core::skills::SkillCatalog;
use miso_core::types::event::LiveDelta;
use miso_core::types::{
    AgentColor, ContextBreakdown, LiveChange, McpState, ResultAttribution, RunOutcome, SessionUsage,
};
use miso_core::types::{RawSession, Session};
use semver::Version;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;
use std::collections::BTreeMap;
use std::path::PathBuf;
use uuid::Uuid;

const JSONRPC: &str = "2.0";
const UPDATE_METHOD: &str = "session/update";
/// The notice the Daemon sends every connected Client before it stops, when the user asked it to
/// (`miso stop`): those Clients wait for the user to send something before they connect again.
const STOPPED_METHOD: &str = "daemon/stopped";
const STATUS_METHOD: &str = "update/status";

// ---- Client to daemon ----

/// How `open` finds its Session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum OpenStart {
    New,
    Continue,
    Resume {
        id: Uuid,
    },
    /// Reopens a Session that may have no log: resumes the one under `id` if there is one, and
    /// else makes an empty Session with that id. A Daemon that predates it refuses the call.
    Empty {
        id: Uuid,
    },
}

/// The versions a peer says it is: its own, and the oldest it supports. For information: `hello`
/// never refuses, and the Client decides what the two mean (`client::hello`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelloParams {
    pub version: Version,
    #[serde(default = "no_minimum")]
    pub min_supported: Version,
}

impl HelloParams {
    /// This build's versions, where `version` is its build id.
    pub fn ours(version: Version) -> Self {
        Self {
            version,
            min_supported: MIN_SUPPORTED.parse().expect("MIN_SUPPORTED is semver"),
        }
    }
}

/// What a peer that sent no minimum supports: everything.
fn no_minimum() -> Version {
    Version::new(0, 0, 0)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenParams {
    pub start: OpenStart,
    pub cwd: PathBuf,
    /// The Client Environment, as names and values.
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachParams {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub plan_reviews: bool,
    pub session_id: Uuid,
}

/// A Session-changing request: the message's id is its Request Id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestParams {
    pub session_id: Uuid,
    pub action: Action,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilesParams {
    pub session_id: Uuid,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitParams {
    pub session_id: Uuid,
}

/// Asks for the stored root Sessions of one directory, or of every Project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionsParams {
    /// The directory the Sessions were launched from, resolved as `open` resolves its own; none
    /// asks for every Project's.
    #[serde(default)]
    pub cwd: Option<PathBuf>,
}

/// Asks the Daemon to stop. A peer's extra fields are ignored.
///
/// `deliberate` marks the stop the user asked for (`miso stop`): the Daemon then tells every
/// connected Client, which wait for the user to send something before connecting again. It is left
/// out when false, so the bytes of a plain shutdown are what they always were.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShutdownParams {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deliberate: bool,
}

/// Asks the Daemon to re-read config and project inputs for its live roots. `session_id` names
/// the root the requesting Client has open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReloadParams {
    pub session_id: Uuid,
}

/// Asks for one Subagent of the attached root, in a message of its own. `session_id` names the
/// root; `subagent_id` the Subagent the root listed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentParams {
    pub session_id: Uuid,
    pub subagent_id: Uuid,
}

/// What `update` asks of the Daemon's Self-Update.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
pub enum SelfUpdateParams {
    /// Looks for a newer release now, whatever the setting.
    Check,
    /// Installs the available release.
    Install,
    /// Stops announcing this version.
    Skip { version: Version },
}

/// The method and its params; the serde names are the JSON-RPC method names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "method", content = "params", rename_all = "lowercase")]
pub enum ClientCall {
    Hello(HelloParams),
    Open(OpenParams),
    Attach(AttachParams),
    Subagent(SubagentParams),
    Request(RequestParams),
    Files(FilesParams),
    Git(GitParams),
    Shutdown(ShutdownParams),
    Sessions(SessionsParams),
    Reload(ReloadParams),
    #[serde(rename = "update")]
    SelfUpdate(SelfUpdateParams),
}

impl ClientCall {
    const METHODS: [&'static str; 11] = [
        "hello", "open", "attach", "subagent", "request", "files", "git", "shutdown", "sessions",
        "reload", "update",
    ];
}

/// One call from a Client. Its `id` is echoed by the response; for a `request` it is the Request
/// Id, so a retry resends the same message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientMessage {
    pub id: RequestId,
    pub call: ClientCall,
}

impl Serialize for ClientMessage {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Wire<'a> {
            jsonrpc: &'static str,
            id: RequestId,
            #[serde(flatten)]
            call: &'a ClientCall,
        }
        Wire {
            jsonrpc: JSONRPC,
            id: self.id,
            call: &self.call,
        }
        .serialize(serializer)
    }
}

#[derive(Deserialize)]
struct RawRequest {
    jsonrpc: String,
    id: Option<RequestId>,
    method: String,
    #[serde(default)]
    params: Value,
}

/// The line as JSON, and the request id it names when it names a usable one.
fn json_line(line: &str) -> Result<(Value, Option<RequestId>), Fault> {
    let value = serde_json::from_str::<Value>(line)
        .map_err(|error| Fault::new(None, RpcError::Parse(error.to_string())))?;
    let id = value
        .get("id")
        .and_then(|id| RequestId::deserialize(id).ok());
    Ok((value, id))
}

fn check_version(version: &str, id: Option<RequestId>) -> Result<(), Fault> {
    if version == JSONRPC {
        return Ok(());
    }
    let message = format!("jsonrpc must be \"{JSONRPC}\"");
    Err(Fault::new(id, RpcError::InvalidRequest(message)))
}

impl Incoming for ClientMessage {
    fn parse(line: &str) -> Result<Self, Fault> {
        let (value, named) = json_line(line)?;
        let raw = serde_json::from_value::<RawRequest>(value)
            .map_err(|error| Fault::new(named, RpcError::InvalidRequest(error.to_string())))?;
        check_version(&raw.jsonrpc, named)?;
        let id = raw.id.ok_or_else(|| {
            Fault::new(
                None,
                RpcError::InvalidRequest("a request needs an id".into()),
            )
        })?;
        if !ClientCall::METHODS.contains(&raw.method.as_str()) {
            return Err(Fault::new(Some(id), RpcError::MethodNotFound(raw.method)));
        }
        let call = serde_json::json!({ "method": raw.method, "params": raw.params });
        let call = serde_json::from_value(call)
            .map_err(|error| Fault::new(Some(id), RpcError::InvalidParams(error.to_string())))?;
        Ok(Self { id, call })
    }
}

// ---- Daemon to Client ----

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelloResult {
    pub version: Version,
    #[serde(default = "no_minimum")]
    pub min_supported: Version,
}

impl HelloResult {
    /// This build's versions, where `version` is its build id.
    pub fn ours(version: Version) -> Self {
        let HelloParams {
            version,
            min_supported,
        } = HelloParams::ours(version);
        Self {
            version,
            min_supported,
        }
    }
}

/// What `open` returns.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Opened {
    pub session_id: Uuid,
    pub origin: SessionOrigin,
    // Boxed: the catalogs would make `Opened` the largest `ServerResult`.
    pub catalogs: Box<Catalogs>,
}

/// What the Client shows at startup that is not in the Session: the catalogs of the Session it
/// opened. They are read from the Session's own Workspace Root and Launch Directory, never from
/// the Client's directory.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Catalogs {
    pub skills: SkillCatalog,
    pub agents: AgentCatalog,
    pub modes: Vec<ModeCatalogEntry>,
    /// The prompt files the daemon skipped, for the banner.
    #[serde(default)]
    pub mode_diagnostics: Vec<miso_core::prompt::PromptDiagnostic>,
    pub permissions: PermissionsOverview,
    /// The Model a Session starts with when it stores none; its provider is the Provider Profile.
    pub model: ModelId,
    /// Whether Shell Calls are sandboxed, for the banner. A daemon that predates it sends none.
    #[serde(default)]
    pub sandbox: SandboxStatus,
}

/// The OS backend that sandboxes Shell Calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SandboxBackend {
    Seatbelt,
    Bubblewrap,
}

/// Whether the Daemon sandboxes Shell Calls, and under which Sandbox Mode. The mode is in the
/// variant, so a Sandbox that is active is never "off".
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SandboxStatus {
    /// Mode `on`: allowed calls run sandboxed. A peer that predates the removal of mode
    /// `prompt` may send `Prompt`, which means the same.
    #[serde(alias = "Prompt")]
    On(SandboxBackend),
    /// The mode asks for a Sandbox but no backend works; calls run unsandboxed. Carries why.
    Unavailable(String),
    /// Mode `off`.
    #[default]
    Off,
}

#[cfg(any(test, feature = "test-support"))]
impl Default for Catalogs {
    fn default() -> Self {
        Self {
            skills: SkillCatalog::default(),
            agents: AgentCatalog::default(),
            modes: miso_core::prompt::PromptModeRegistry::built_in().entries(),
            mode_diagnostics: Vec::new(),
            permissions: PermissionsOverview::default(),
            model: miso_core::config::Config::default().model,
            sandbox: SandboxStatus::default(),
        }
    }
}

/// A Session as of `seq`, with the live state that rebuilds on it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snapshot {
    pub seq: Seq,
    #[serde(deserialize_with = "parse_session")]
    pub session: Session,
    /// Applied to the Session in order with `Session::apply_live`.
    pub live: Vec<LiveChange>,
    /// The root's Subagents, without their Sessions: each is asked for with `subagent`.
    pub subagents: Vec<ListedSubagent>,
    /// Kept out of `live` so older Clients can still read the Snapshot, as with `mcp`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_breakdown: Option<std::sync::Arc<ContextBreakdown>>,
    /// The root's MCP servers, applied after `live` as `LiveChange::Mcp`. A field of its own, not
    /// one of `live`, so a peer that does not know it still reads the Snapshot. Absent when the
    /// root has no servers and no MCP problems.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp: Option<std::sync::Arc<McpState>>,
    /// The root's `.mcp.json` and the answer for it, applied after `live` as
    /// `LiveChange::ProjectServers`. A field of its own for the same reason as `mcp`, and per
    /// root, so a Client that opens a fresh root with `/clear` learns of it too. Absent when there
    /// is nothing to answer, and from a Daemon that predates it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_servers: Option<std::sync::Arc<ProjectServersSummary>>,
    /// The Sandbox the root runs under. Per root, so a Client that opens a fresh root with
    /// `/clear`, or reopens one after a lost connection, learns it. Absent from a Daemon that
    /// predates it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<SandboxStatus>,
    /// The wait of the root's call in progress, applied after `live` as
    /// `LiveChange::ProviderPause`. A field of its own for the same reason as `mcp`. Absent when
    /// no call waits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_pause: Option<ProviderPause>,
}

/// A Subagent as the root's Snapshot lists it, without its Session: its name, and whether it is
/// running or how its latest Assignment ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListedSubagent {
    pub session_id: Uuid,
    pub definition: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<AgentColor>,
    /// The Assignment the Subagent is on, from 0. A `ChildEnded` older than it is not this one's.
    pub assignment_number: u32,
    pub state: ListedState,
}

/// What a listed Subagent is doing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ListedState {
    /// Its Assignment is open: it is running, and its usage is what that Assignment has spent.
    Running { usage: SessionUsage },
    /// Its latest Assignment ended, with how it did.
    Ended { outcome: RunOutcome },
}

impl ListedSubagent {
    /// `session` as the root lists it, or `None` when it is not a Subagent. A running one's usage
    /// is what its open Assignment has spent: what the Delegating Session has not absorbed yet.
    pub fn of(session: &Session) -> Option<Self> {
        let delegation = session.delegation()?;
        let state = match delegation.outcome() {
            Some(outcome) => ListedState::Ended {
                outcome: outcome.clone(),
            },
            None => ListedState::Running {
                usage: session.open_assignment_usage().unwrap_or_default(),
            },
        };
        Some(Self {
            session_id: session.id(),
            definition: delegation.definition.clone(),
            label: delegation.label.clone(),
            color: delegation.color,
            assignment_number: delegation.assignment_number(),
            state,
        })
    }

    /// A Subagent the root holds only as the latest `Delegated Result` of one Assignment: it has
    /// finished, so it is listed as ended.
    pub fn from_result(result: &ResultAttribution) -> Self {
        Self {
            session_id: result.child_session_id,
            definition: result.definition.clone(),
            label: result.label.clone(),
            color: result.color,
            assignment_number: result.assignment_number,
            state: ListedState::Ended {
                outcome: result.outcome.clone(),
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChildSnapshot {
    pub session_id: Uuid,
    pub seq: Seq,
    #[serde(deserialize_with = "parse_session")]
    pub session: Session,
    pub live: Vec<LiveChange>,
    /// As `Snapshot::provider_pause`, for the child's call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_pause: Option<ProviderPause>,
    /// The child's own estimate, carried separately for the same reason as the root's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_breakdown: Option<std::sync::Arc<ContextBreakdown>>,
}

/// The most characters of a title the Protocol carries. A title is the raw text of a whole first
/// prompt, and a reader refuses a line over `MAX_LINE_BYTES` by ending the connection, so the
/// answer to `sessions` must not grow with what the user pasted.
pub const MAX_TITLE_CHARS: usize = 256;

/// A stored root Session as `sessions` lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionEntry {
    pub id: Uuid,
    pub launch_directory: PathBuf,
    /// The first prompt's text, cut to `MAX_TITLE_CHARS` characters with a trailing `…`.
    pub title: Option<String>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

impl SessionEntry {
    /// The entry for `listed`, or `None` when its directory is not UTF-8: JSON cannot carry it,
    /// and a line that cannot be written would end the connection.
    pub fn from_listed(listed: ListedSession) -> Option<Self> {
        if listed.launch_directory.to_str().is_none() {
            tracing::warn!(id = %listed.id, "leaving out a session whose directory is not UTF-8");
            return None;
        }
        let title = listed
            .title
            .map(|title| match title.char_indices().nth(MAX_TITLE_CHARS) {
                Some((end, _)) => format!("{}…", &title[..end]),
                None => title,
            });
        Some(Self {
            id: listed.id,
            launch_directory: listed.launch_directory,
            title,
            updated_at: listed.updated_at,
        })
    }
}

/// A `Session` is not `Deserialize`: its stored form is parsed, then validated, as the log does.
fn parse_session<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Session, D::Error> {
    let raw = RawSession::deserialize(deserializer)?;
    Session::try_from(raw).map_err(serde::de::Error::custom)
}

/// Where the Daemon's Self-Update stands: the `update/status` notification, and the answer to
/// `update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum SelfUpdateStatus {
    Current,
    Available {
        version: Version,
    },
    Installing {
        version: Version,
    },
    Installed {
        version: Version,
    },
    /// The install of this version failed, for this reason.
    Failed {
        version: Version,
        reason: String,
    },
}

/// What a request answers with. Self-describing, so a response parses without knowing which
/// request it answers.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ServerResult {
    Hello(HelloResult),
    Opened(Opened),
    Snapshot(Box<Snapshot>),
    /// The answer to `subagent`: one Subagent of the attached root, in a message of its own.
    Subagent(Box<ChildSnapshot>),
    Reply(Reply),
    /// The files of the open root's Workspace Root, unranked: the Client ranks them.
    Files(Vec<FileReference>),
    /// The Git Snapshot of the open root's Workspace Root; `None` when the probe timed out or
    /// could not run, so the Client keeps the one it has.
    Git(Option<GitSnapshot>),
    /// The answer to `shutdown`, sent before the Daemon exits. A deliberate `shutdown` gets
    /// `Stopping` instead, from a Daemon that knows it; a Daemon that predates `deliberate`
    /// answers this, and the count of unfinished work is then unknown.
    Shutdown,
    /// The answer to a deliberate `shutdown` (`miso stop`), sent before the Daemon exits, with
    /// how many live root Sessions had unfinished work. A Daemon sends it only when the Client
    /// set `deliberate`, because an older Client cannot read a result variant it does not know.
    Stopping {
        unfinished: usize,
    },
    /// The answer to `sessions`: root Sessions with a turn, newest first.
    Sessions(Vec<SessionEntry>),
    /// The answer to `reload`: the open root's freshly read catalogs.
    Reloaded(Box<Catalogs>),
    /// The answer to `update`: where the Self-Update then stands.
    SelfUpdate(SelfUpdateStatus),
}

/// What `session/update` announces about one attached Session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Update {
    Committed {
        lines: Vec<LogLine>,
    },
    Delta {
        after_seq: Seq,
        delta: LiveDelta,
    },
    Live {
        after_seq: Seq,
        change: LiveChange,
    },
    /// The root's log was deleted or the root stopped, or a turnless root with no log took a change
    /// no line carries (its followers are told to attach again): open or attach again.
    Closed,
    /// The Client fell behind: attach again for a snapshot.
    Lagged,
}

/// One message from the daemon.
#[derive(Debug, Clone)]
pub enum ServerMessage {
    /// The answer to a request.
    Result { id: RequestId, result: ServerResult },
    /// A refusal. `id` is `None` only when the request's id could not be read.
    Error {
        id: Option<RequestId>,
        error: RpcError,
    },
    /// The `session/update` notification.
    SessionUpdate { session_id: Uuid, update: Update },
    /// The `daemon/stopped` notice: the Daemon is exiting because the user asked it to
    /// (`miso stop`). It belongs to the connection, not to a Session, so it is no `Update`: a
    /// Client waits for the user to send something before connecting again.
    DaemonStopped,
    /// The `update/status` notification, after a connection's first `attach` and on each change.
    /// Like `DaemonStopped` it belongs to the connection. A Client that predates it ignores it.
    SelfUpdateStatus(SelfUpdateStatus),
}

impl ServerMessage {
    pub fn ok(id: RequestId, result: ServerResult) -> Self {
        Self::Result { id, result }
    }

    pub fn error(id: Option<RequestId>, error: RpcError) -> Self {
        Self::Error { id, error }
    }
}

/// What the server answers a bad line with.
impl From<Fault> for ServerMessage {
    fn from(fault: Fault) -> Self {
        Self::error(fault.id, fault.error)
    }
}

#[derive(Deserialize)]
struct UpdateParams {
    session_id: Uuid,
    update: Update,
}

impl Serialize for ServerMessage {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct UpdateParamsRef<'a> {
            session_id: Uuid,
            update: &'a Update,
        }
        /// A notice carries no fields; its `params` is an empty object.
        #[derive(Serialize)]
        struct NoParams {}
        #[derive(Serialize)]
        #[serde(untagged)]
        enum Wire<'a> {
            Result {
                jsonrpc: &'static str,
                id: RequestId,
                result: &'a ServerResult,
            },
            Error {
                jsonrpc: &'static str,
                id: Option<RequestId>,
                error: &'a RpcError,
            },
            Notification {
                jsonrpc: &'static str,
                method: &'static str,
                params: UpdateParamsRef<'a>,
            },
            Status {
                jsonrpc: &'static str,
                method: &'static str,
                params: &'a SelfUpdateStatus,
            },
            Notice {
                jsonrpc: &'static str,
                method: &'static str,
                params: NoParams,
            },
        }
        match self {
            Self::Result { id, result } => Wire::Result {
                jsonrpc: JSONRPC,
                id: *id,
                result,
            },
            Self::Error { id, error } => Wire::Error {
                jsonrpc: JSONRPC,
                id: *id,
                error,
            },
            Self::SessionUpdate { session_id, update } => Wire::Notification {
                jsonrpc: JSONRPC,
                method: UPDATE_METHOD,
                params: UpdateParamsRef {
                    session_id: *session_id,
                    update,
                },
            },
            Self::DaemonStopped => Wire::Notice {
                jsonrpc: JSONRPC,
                method: STOPPED_METHOD,
                params: NoParams {},
            },
            Self::SelfUpdateStatus(status) => Wire::Status {
                jsonrpc: JSONRPC,
                method: STATUS_METHOD,
                params: status,
            },
        }
        .serialize(serializer)
    }
}

/// The envelope, with `params` and `result` left as their own text: a Snapshot is one long line,
/// and a `Value` of all of it would take several times its size.
#[derive(Deserialize)]
struct RawServerMessage<'a> {
    jsonrpc: String,
    #[serde(default)]
    id: Option<RequestId>,
    method: Option<String>,
    #[serde(borrow)]
    params: Option<&'a RawValue>,
    #[serde(borrow)]
    result: Option<&'a RawValue>,
    error: Option<RpcError>,
}

impl Incoming for ServerMessage {
    fn parse(line: &str) -> Result<Self, Fault> {
        let raw = match serde_json::from_str::<RawServerMessage>(line) {
            Ok(raw) => raw,
            // Read again as a whole, to tell a line that is not JSON from one that is not a
            // message, and to name the request it answers.
            Err(error) => {
                let (_, named) = json_line(line)?;
                let error = RpcError::InvalidRequest(error.to_string());
                return Err(Fault::new(named, error));
            }
        };
        let named = raw.id;
        let invalid = |message: String| Fault::new(named, RpcError::InvalidRequest(message));
        check_version(&raw.jsonrpc, named)?;
        match raw {
            RawServerMessage {
                method: Some(method),
                params,
                ..
            } => {
                // A notice carries nothing: a peer's params, or none, are both fine.
                if method == STOPPED_METHOD {
                    return Ok(Self::DaemonStopped);
                }
                let params = params.map_or("null", RawValue::get);
                let bad_params = |error: serde_json::Error| {
                    Fault::new(named, RpcError::InvalidParams(error.to_string()))
                };
                if method == STATUS_METHOD {
                    let status = serde_json::from_str(params).map_err(bad_params)?;
                    return Ok(Self::SelfUpdateStatus(status));
                }
                if method != UPDATE_METHOD {
                    return Err(Fault::new(named, RpcError::MethodNotFound(method)));
                }
                let UpdateParams { session_id, update } =
                    serde_json::from_str(params).map_err(bad_params)?;
                Ok(Self::SessionUpdate { session_id, update })
            }
            RawServerMessage {
                id,
                error: Some(error),
                result: None,
                ..
            } => Ok(Self::error(id, error)),
            RawServerMessage {
                id: Some(id),
                error: None,
                result: Some(result),
                ..
            } => {
                let result = serde_json::from_str(result.get()).map_err(|error| {
                    Fault::new(Some(id), RpcError::InvalidParams(error.to_string()))
                })?;
                Ok(Self::ok(id, result))
            }
            _ => Err(invalid(
                "a response carries an id and exactly one of result and error".into(),
            )),
        }
    }
}
