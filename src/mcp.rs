//! Connections to MCP servers: start one, list its tools and call one.
//!
//! This is the only code that imports `rmcp`, and no `rmcp` type is in its interface. A server's
//! answers are untrusted: they are parsed once here into Miso's own types. A failure is one of a
//! fixed set of reasons with fixed text, because library and IO error text can quote URLs, header
//! values and environment values. For the same reason `rmcp`'s own log events are never written
//! (`without_library_logs`).

mod http;
mod process_group;
mod stdio;

pub use process_group::stop_all_servers;

use crate::config::{ResolvedMcpServer, ResolvedTransport};
use crate::project::ClientEnv;
use process_group::GroupGuard;
use rmcp::ServiceExt;
use rmcp::model::{
    CallToolRequestParams, ClientCapabilities, ClientConfig, ContentBlock, Implementation,
    ResourceContents,
};
use rmcp::service::{RoleClient, RunningService, ServiceError};
use serde_json::{Map, Value};
use std::path::Path;
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use tracing_subscriber::filter::{FilterFn, filter_fn};

/// Longest tool description kept, in bytes.
const MAX_DESCRIPTION_BYTES: usize = 8 * 1024;
/// Longest MIME type kept, in bytes.
const MAX_MIME_BYTES: usize = 128;

/// A filter for the log output layer that drops every `rmcp` event. A per-layer filter works
/// after the user's log filter, so nothing a user sets can bring those events back.
pub fn without_library_logs() -> FilterFn<impl Fn(&tracing::Metadata<'_>) -> bool> {
    filter_fn(|metadata| {
        let target = metadata.target();
        target != "rmcp" && !target.starts_with("rmcp::")
    })
}

/// Why a server could not be used. The text is fixed and holds no configured value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum McpFailure {
    #[error("could not be started")]
    NotStarted,
    #[error("did not finish starting in time")]
    StartupTimedOut,
    #[error("did not complete the MCP handshake")]
    HandshakeFailed,
    #[error("could not list its tools")]
    ToolListFailed,
    #[error("could not be reached")]
    Unreachable,
    #[error("needs credentials; set `headers` (OAuth is not supported)")]
    NeedsCredentials,
    #[error("answered with a redirect, which is never followed")]
    Redirected,
    #[error("answered with HTTP status {0}")]
    HttpStatus(u16),
    #[error("sets a header name that MCP reserves")]
    ReservedHeader,
}

/// Why a call to a tool gave no result. The text is fixed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CallFailure {
    #[error("the tool did not answer in time")]
    TimedOut,
    #[error("the call was cancelled")]
    Cancelled,
    #[error("the connection to the server is gone")]
    Unavailable,
    #[error("the server rejected the call")]
    Rejected,
    #[error("the server sent an answer that could not be read")]
    BadAnswer,
}

/// One tool a server offers, as the server named it.
#[derive(Debug, Clone, PartialEq)]
pub struct ListedTool {
    pub name: String,
    pub description: Option<String>,
    /// A JSON object. It is not yet checked as a JSON Schema.
    pub input_schema: Value,
    /// The server's own claim, `readOnlyHint`. It never affects approval.
    pub read_only: bool,
}

/// What a tool call returned.
#[derive(Debug, Clone, PartialEq)]
pub struct CallResult {
    pub content: Vec<McpContent>,
    pub structured: Option<Value>,
    /// The server reported the call as failed (`isError`); `content` says why.
    pub is_error: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum McpContent {
    Text(String),
    /// Image, audio or a binary resource. Its bytes are dropped.
    Binary {
        kind: BinaryKind,
        mime_type: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryKind {
    Image,
    Audio,
    Resource,
}

/// A started server with its handshake done and its tools listed. Dropping it closes the
/// connection and kills the server's whole process group.
pub struct McpConnection {
    // First, so the group is killed before `service` is dropped and its leader reaped. A server
    // reached over HTTP has no process.
    _group: Option<GroupGuard>,
    service: RunningService<RoleClient, ClientConfig>,
    tools: Vec<ListedTool>,
    tool_timeout: Duration,
}

impl std::fmt::Debug for McpConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpConnection").finish_non_exhaustive()
    }
}

impl McpConnection {
    /// Starts `server` in `workspace_root`, shakes hands and lists every page of its tools, all
    /// within the server's startup timeout.
    pub async fn connect(
        server: &ResolvedMcpServer,
        workspace_root: &Path,
        env: &ClientEnv,
    ) -> Result<Self, McpFailure> {
        let start = start(server, workspace_root, env);
        match tokio::time::timeout(server.timeouts.startup, start).await {
            Ok(Ok((group, service, tools))) => Ok(Self {
                _group: group,
                service,
                tools,
                tool_timeout: server.timeouts.tool,
            }),
            Ok(Err(failure)) => Err(failure),
            Err(_) => Err(McpFailure::StartupTimedOut),
        }
    }

    pub fn tools(&self) -> &[ListedTool] {
        &self.tools
    }

    /// Calls `tool`. When the tool timeout passes or `cancel` fires the request is abandoned,
    /// which sends MCP's cancelled notification, and a late answer is dropped unread.
    pub async fn call(
        &self,
        tool: &str,
        arguments: Map<String, Value>,
        cancel: &CancellationToken,
    ) -> Result<CallResult, CallFailure> {
        let mut params = CallToolRequestParams::new(tool.to_owned());
        params.arguments = Some(arguments);
        let call = self.service.peer().call_tool(params);
        let answer = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(CallFailure::Cancelled),
            answer = tokio::time::timeout(self.tool_timeout, call) => answer,
        };
        match answer {
            Err(_) => Err(CallFailure::TimedOut),
            Ok(Err(error)) => Err(call_failure(&error)),
            Ok(Ok(result)) => Ok(CallResult {
                content: result.content.iter().map(content).collect(),
                structured: result.structured_content,
                is_error: result.is_error.unwrap_or(false),
            }),
        }
    }
}

async fn start(
    server: &ResolvedMcpServer,
    workspace_root: &Path,
    env: &ClientEnv,
) -> Result<
    (
        Option<GroupGuard>,
        RunningService<RoleClient, ClientConfig>,
        Vec<ListedTool>,
    ),
    McpFailure,
> {
    let info = ClientConfig::new(
        ClientCapabilities::default(),
        Implementation::new("miso", env!("CARGO_PKG_VERSION")),
    );
    let (group, service) = match &server.transport {
        ResolvedTransport::Stdio {
            command,
            args,
            env: vars,
        } => {
            let (transport, group) =
                stdio::spawn(&server.name, command, args, vars, workspace_root, env)
                    .map_err(|_| McpFailure::NotStarted)?;
            let service = info
                .serve(transport)
                .await
                .map_err(|_| McpFailure::HandshakeFailed)?;
            (Some(group), service)
        }
        ResolvedTransport::Http { url, headers } => (None, http::serve(info, url, headers).await?),
    };
    // The startup timeout is the only bound on the pages a server may keep offering.
    let listed = service
        .peer()
        .list_all_tools_with_max_pages(usize::MAX)
        .await
        .map_err(|error| http::request_failure(&error).unwrap_or(McpFailure::ToolListFailed))?;
    let tools = listed.items.into_iter().map(tool).collect();
    Ok((group, service, tools))
}

fn tool(tool: rmcp::model::Tool) -> ListedTool {
    ListedTool {
        name: tool.name.into_owned(),
        description: tool
            .description
            .map(|text| clip(text.into_owned(), MAX_DESCRIPTION_BYTES)),
        input_schema: Value::Object((*tool.input_schema).clone()),
        read_only: tool
            .annotations
            .and_then(|annotations| annotations.read_only_hint)
            .unwrap_or(false),
    }
}

fn content(block: &ContentBlock) -> McpContent {
    match block {
        ContentBlock::Text(text) => McpContent::Text(text.text.clone()),
        ContentBlock::Image(image) => binary(BinaryKind::Image, Some(&image.mime_type)),
        ContentBlock::Audio(audio) => binary(BinaryKind::Audio, Some(&audio.mime_type)),
        ContentBlock::Resource(resource) => match &resource.resource {
            ResourceContents::TextResourceContents { text, .. } => McpContent::Text(text.clone()),
            ResourceContents::BlobResourceContents { mime_type, .. } => {
                binary(BinaryKind::Resource, mime_type.as_ref())
            }
            _ => binary(BinaryKind::Resource, None),
        },
        ContentBlock::ResourceLink(link) => McpContent::Text(link.uri.clone()),
        // A kind of content this build does not know.
        _ => binary(BinaryKind::Resource, None),
    }
}

fn binary(kind: BinaryKind, mime_type: Option<&String>) -> McpContent {
    McpContent::Binary {
        kind,
        mime_type: mime_type.map(|mime| clip(mime.clone(), MAX_MIME_BYTES)),
    }
}

fn call_failure(error: &ServiceError) -> CallFailure {
    match error {
        ServiceError::McpError(_) => CallFailure::Rejected,
        ServiceError::TransportSend(_)
        | ServiceError::TransportClosed
        | ServiceError::Cancelled { .. } => CallFailure::Unavailable,
        ServiceError::Timeout { .. } => CallFailure::TimedOut,
        _ => CallFailure::BadAnswer,
    }
}

/// Cuts `text` to at most `max` bytes at a character boundary.
fn clip(mut text: String, max: usize) -> String {
    if text.len() > max {
        let mut end = max;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    text
}

#[cfg(test)]
mod tests;
