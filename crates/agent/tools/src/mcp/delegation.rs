//! A single-use socket for the stdio relay of one external Main.
//! Only this launch knows the secret. No request chooses a Session or a Tool Registry.

use miso_core::acp::{Delegation, DelegationCall, Relay};
use miso_core::tool::ToolDefinition;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ListToolsResult,
    PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt};
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, oneshot, watch};
use uuid::Uuid;

/// Return the Main's stdio launch offer and the Agent's end of the connection. The offer runs
/// `executable`, the `miso` recorded at startup (`miso_core::build::Build`).
pub fn listen(executable: PathBuf, definition: ToolDefinition) -> io::Result<(Relay, Delegation)> {
    // The Daemon owns the parent directory. Use a short path within sun_path on macOS.
    let directory = tempfile::Builder::new()
        .prefix("miso-")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in("/tmp")?;
    let socket = directory.path().join("mcp");
    let listener = UnixListener::bind(&socket)?;
    let secret = Uuid::new_v4().simple().to_string();
    let (lease, revoked) = oneshot::channel();
    let (status, available) = watch::channel(false);
    let (send, calls) = mpsc::channel(16);
    let server = Main {
        tool: Tool::new(
            "subagent",
            definition.description,
            definition
                .parameters
                .as_object()
                .cloned()
                .ok_or_else(|| io::Error::other("invalid subagent schema"))?,
        ),
        status,
        send,
    };
    let token = secret.clone();
    tokio::spawn(async move {
        let connection = async move {
            let Some(stream) = authenticate(listener, &token).await else {
                return;
            };
            drop(directory);
            if let Ok(service) = server.serve(stream).await {
                let _ = service.waiting().await;
            }
        };
        tokio::select! {
            biased;
            _ = revoked => {},
            () = connection => {},
        }
    });
    Ok((
        Relay {
            executable,
            socket,
            secret,
            lease,
        },
        Delegation { available, calls },
    ))
}

async fn authenticate(listener: UnixListener, secret: &str) -> Option<UnixStream> {
    loop {
        let (mut stream, _) = listener.accept().await.ok()?;
        let mut bytes = [0; 32];
        if matches!(
            tokio::time::timeout(Duration::from_secs(2), stream.read_exact(&mut bytes)).await,
            Ok(Ok(_))
        ) && bytes == secret.as_bytes()
        {
            return Some(stream);
        }
    }
}

/// Hidden stdio process. It spawns nothing. The caller passes only a socket path on argv.
/// Keep the blocking input reader off the main thread: socket EOF must exit even with stdin open.
pub fn relay(path: &Path) -> io::Result<()> {
    let secret =
        std::env::var(Relay::KEY).map_err(|_| io::Error::other("missing relay authorization"))?;
    let mut socket = std::os::unix::net::UnixStream::connect(path)?;
    socket.write_all(secret.as_bytes())?;
    let mut writer = socket.try_clone()?;
    std::thread::Builder::new().spawn(move || {
        let _ = io::copy(&mut io::stdin().lock(), &mut writer);
        let _ = writer.shutdown(std::net::Shutdown::Write);
    })?;
    // On Linux, io::copy can splice from the socket while holding the stdout pipe lock.
    // The client must be able to read a reply while we wait for the next one.
    let mut output = io::stdout().lock();
    let mut buffer = [0; 8192];
    loop {
        let n = match socket.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        output.write_all(&buffer[..n])?;
        output.flush()?;
    }
}

struct Main {
    tool: Tool,
    status: watch::Sender<bool>,
    send: mpsc::Sender<DelegationCall>,
}

impl Drop for Main {
    fn drop(&mut self) {
        self.status.send_if_modified(std::mem::take);
    }
}

impl ServerHandler for Main {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        self.status.send_replace(true);
        Ok(ListToolsResult::with_all_items(vec![self.tool.clone()]))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        if request.name != "subagent" {
            return Err(ErrorData::invalid_params("unknown tool", None));
        }
        let (reply, result) = oneshot::channel();
        let call = DelegationCall {
            id: context.id.to_string(),
            arguments: serde_json::Value::Object(request.arguments.unwrap_or_default()),
            reply,
        };
        let unavailable = || ErrorData::internal_error("delegation unavailable", None);
        self.send.try_send(call).map_err(|_| unavailable())?;
        let result = tokio::select! {
            biased;
            () = context.ct.cancelled() => return Err(unavailable()),
            result = result => result.map_err(|_| unavailable())?,
        };
        Ok(match result {
            Ok(text) => CallToolResult::success(vec![ContentBlock::text(text)]),
            Err(text) => CallToolResult::error(vec![ContentBlock::text(text)]),
        }
        .into())
    }
}

#[cfg(test)]
mod tests;
