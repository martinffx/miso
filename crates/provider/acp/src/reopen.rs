//! Reopen the recorded conversation once. A failed request may already have taken effect.

use super::{
    AcpSessionId, Agent, ConnectionTo, Path, RuntimeCapabilities, SessionConfigOption, failure,
};
use agent_client_protocol::v1::schema::{LoadSessionRequest, McpServer, ResumeSessionRequest};

pub(super) async fn restore(
    cx: &ConnectionTo<Agent>,
    cwd: &Path,
    id: &AcpSessionId,
    capabilities: &RuntimeCapabilities,
    servers: Vec<McpServer>,
) -> Result<Vec<SessionConfigOption>, &'static str> {
    // The local log already holds the transcript. During load the client has no
    // active prompt, so history notifications have no stream to publish to.
    let options = if capabilities.resume {
        cx.send_request(ResumeSessionRequest::new(id.as_str().to_owned(), cwd).mcp_servers(servers))
            .block_task()
            .await
            .map_err(failure)?
            .config_options
    } else if capabilities.load {
        cx.send_request(LoadSessionRequest::new(id.as_str().to_owned(), cwd).mcp_servers(servers))
            .block_task()
            .await
            .map_err(failure)?
            .config_options
    } else {
        return Err("agent supports neither session/resume nor session/load");
    };
    Ok(options.unwrap_or_default())
}
