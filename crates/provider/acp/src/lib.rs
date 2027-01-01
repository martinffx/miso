//! A client for external ACP agents.

mod permission;
mod process;
mod reopen;
mod updates;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::ConnectionTo;
use agent_client_protocol::v1::schema::{
    EnvVariable, InitializeRequest, McpServer, McpServerStdio, NewSessionRequest, PromptRequest,
    SessionConfigKind, SessionConfigOption, SessionConfigOptionCategory,
    SessionConfigSelectOptions, SetSessionConfigOptionRequest, StopReason,
};
use agent_client_protocol::{Agent, ErrorCode};
use miso_core::acp::{Conversation, Delegation, PromptEnd, Relay};
use miso_core::config::AcpProfile;
use miso_core::project::ClientEnv;
use miso_core::types::{AcpSessionId, RuntimeCapabilities};
use process::Process;
use std::path::Path;
use std::time::Duration;

/// One external agent process and its negotiated conversation.
pub struct AcpClient {
    process: Process,
    conversation: Conversation,
    command: String,
    selector: Option<String>,
    default_model: Option<String>,
    delegation: Option<Delegation>,
}

impl AcpClient {
    pub async fn start(
        profile: &AcpProfile,
        cwd: &Path,
        env: &ClientEnv,
        model: &str,
    ) -> Result<Self, String> {
        Self::connect(profile, cwd, env, model, None, None).await
    }

    /// Only the agent that owns the recorded conversation may continue it.
    pub async fn reopen(
        profile: &AcpProfile,
        cwd: &Path,
        env: &ClientEnv,
        model: &str,
        session_id: &AcpSessionId,
    ) -> Result<Self, String> {
        Self::connect(profile, cwd, env, model, Some(session_id), None)
            .await
            .map_err(|why| format!("Could not reopen the recorded ACP conversation. {why}"))
    }

    /// Only Main receives a private MCP relay. A Subagent uses start or reopen.
    pub async fn main(
        profile: &AcpProfile,
        cwd: &Path,
        env: &ClientEnv,
        model: &str,
        recorded: Option<&AcpSessionId>,
        offer: Option<(Relay, Delegation)>,
    ) -> Result<Self, String> {
        Self::connect(profile, cwd, env, model, recorded, offer)
            .await
            .map_err(|why| match recorded {
                Some(_) => format!("Could not reopen the recorded ACP conversation. {why}"),
                None => why,
            })
    }

    async fn connect(
        profile: &AcpProfile,
        cwd: &Path,
        env: &ClientEnv,
        model: &str,
        recorded: Option<&AcpSessionId>,
        offer: Option<(Relay, Delegation)>,
    ) -> Result<Self, String> {
        let (servers, lease, delegation) = match offer {
            Some((relay, feed)) => {
                let path = relay.socket.to_str().ok_or("invalid relay socket path")?;
                let server = McpServerStdio::new("miso", relay.executable)
                    .args(vec![Relay::COMMAND.to_owned(), path.to_owned()])
                    .env(vec![EnvVariable::new(Relay::KEY, relay.secret)]);
                (
                    vec![McpServer::Stdio(server)],
                    Some(relay.lease),
                    Some(feed),
                )
            }
            None => (Vec::new(), None, None),
        };
        let process = Process::start(profile, cwd, env, lease).await?;
        let startup = negotiate(&process.connection, cwd, model, recorded, servers);
        let result = tokio::time::timeout(Duration::from_secs(30), startup)
            .await
            .unwrap_or(Err("ACP startup timed out"));
        match result {
            Ok((conversation, selector, default_model)) => Ok(Self {
                selector,
                default_model,
                process,
                conversation,
                delegation,
                command: profile.command().to_owned(),
            }),
            Err(error) => {
                process.close().await;
                Err(format!("{}: {error}", profile.command()))
            }
        }
    }

    pub fn conversation(&self) -> &Conversation {
        &self.conversation
    }

    pub async fn close(self) {
        self.process.close().await;
    }
}

impl miso_core::acp::AcpClient for AcpClient {
    fn take_delegation(&mut self) -> Option<Delegation> {
        self.delegation.take()
    }

    fn conversation(&self) -> &Conversation {
        self.conversation()
    }

    fn select_model<'a>(
        &'a mut self,
        model: &'a str,
    ) -> std::pin::Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
        Box::pin(async move {
            let model = if model == "default" {
                self.default_model
                    .as_deref()
                    .ok_or_else(|| format!("{}: no default model advertised", self.command))?
            } else {
                model
            };
            let mut capabilities = self.conversation.capabilities.clone();
            tokio::time::timeout(
                Duration::from_secs(30),
                select_model(
                    &self.process.connection,
                    self.conversation.session_id.as_str(),
                    self.selector.as_deref(),
                    model,
                    &mut capabilities,
                ),
            )
            .await
            .unwrap_or(Err("model selection timed out"))
            .map_err(|why| format!("{}: {why}", self.command))?;
            self.conversation.capabilities = capabilities;
            Ok(())
        })
    }

    fn prompt(
        &self,
        text: String,
        updates: tokio::sync::mpsc::Sender<miso_core::acp::Update>,
    ) -> std::pin::Pin<Box<dyn Future<Output = Result<PromptEnd, String>> + Send + '_>> {
        Box::pin(async move {
            let request = PromptRequest::new(
                self.conversation.session_id.as_str().to_owned(),
                vec![text.into()],
            );
            let stream = self.process.updates.clone();
            stream
                .begin(self.conversation.session_id.as_str().to_owned(), updates)
                .await;
            let (done, response) = tokio::sync::oneshot::channel();
            let prompt_error = |error| format!("{}: {}", self.command, failure(error));
            // The dispatch barrier drains preceding notifications and detaches the
            // prompt before the next notification can reach a Client.
            self.process
                .connection
                .prepare_request(request)
                .on_receiving_result(async move |reply| {
                    stream.finish().await;
                    let _ = done.send(reply);
                    Ok(())
                })
                .map_err(prompt_error)?;
            let response = response
                .await
                .map_err(|_| "ACP agent disconnected")?
                .map_err(prompt_error)?;
            match response.stop_reason {
                StopReason::EndTurn => Ok(PromptEnd::Finished),
                StopReason::Cancelled => Ok(PromptEnd::Cancelled),
                _ => Err("ACP agent stopped before completing the prompt".into()),
            }
        })
    }

    fn answer(
        &self,
        id: miso_core::types::ItemId,
        option: Option<String>,
    ) -> std::pin::Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        Box::pin(self.process.updates.answer(id, option))
    }

    fn cancel(&self) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            let _ = self.process.connection.send_notification(
                agent_client_protocol::v1::schema::CancelNotification::new(
                    self.conversation.session_id.as_str().to_owned(),
                ),
            );
            self.process.updates.finish().await;
        })
    }

    fn close(self: Box<Self>) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin((*self).close())
    }
}

// Agent errors may echo prompts or credentials. Translate only known codes.
fn failure(error: agent_client_protocol::Error) -> &'static str {
    match error.code {
        ErrorCode::AUTH_REQUIRED => "sign in to this CLI and try again",
        ErrorCode::RESOURCE_NOT_FOUND => {
            "the requested ACP resource has expired or cannot be found"
        }
        _ => "ACP agent exited or returned an invalid response",
    }
}

async fn negotiate(
    cx: &ConnectionTo<Agent>,
    cwd: &Path,
    model: &str,
    recorded: Option<&AcpSessionId>,
    servers: Vec<McpServer>,
) -> Result<(Conversation, Option<String>, Option<String>), &'static str> {
    let init = cx
        .send_request(InitializeRequest::new(ProtocolVersion::V1))
        .block_task()
        .await
        .map_err(failure)?;
    if init.protocol_version != ProtocolVersion::V1 {
        return Err("unsupported ACP protocol version");
    }
    let mut capabilities = RuntimeCapabilities {
        load: init.agent_capabilities.load_session,
        resume: init
            .agent_capabilities
            .session_capabilities
            .resume
            .is_some(),
        ..Default::default()
    };
    let (session_id, options) = match recorded {
        Some(id) => (
            id.clone(),
            reopen::restore(cx, cwd, id, &capabilities, servers).await?,
        ),
        None => {
            let new = cx
                .send_request(NewSessionRequest::new(cwd).mcp_servers(servers))
                .block_task()
                .await
                .map_err(failure)?;
            (
                AcpSessionId::try_from(new.session_id.to_string())?,
                new.config_options.unwrap_or_default(),
            )
        }
    };
    let selector = read_models(&options, &mut capabilities).map(|o| o.id.to_string());
    let default_model = capabilities.current_model.clone();
    if model != "default" {
        select_model(
            cx,
            session_id.as_str(),
            selector.as_deref(),
            model,
            &mut capabilities,
        )
        .await?;
    }
    Ok((
        Conversation {
            session_id,
            capabilities,
        },
        selector,
        default_model,
    ))
}

async fn select_model(
    cx: &ConnectionTo<Agent>,
    session_id: &str,
    selector: Option<&str>,
    model: &str,
    capabilities: &mut RuntimeCapabilities,
) -> Result<(), &'static str> {
    if capabilities.current_model.as_deref() == Some(model) {
        return Ok(());
    }
    let selector = selector
        .filter(|_| capabilities.models.iter().any(|id| id == model))
        .ok_or("agent does not advertise the requested model")?;
    let request =
        SetSessionConfigOptionRequest::new(session_id.to_owned(), selector.to_owned(), model);
    let updated = cx.send_request(request).block_task().await.map_err(|e| {
        if e.code == ErrorCode::AUTH_REQUIRED {
            failure(e)
        } else {
            "agent rejected the model selection"
        }
    })?;
    read_models(&updated.config_options, capabilities);
    if capabilities.current_model.as_deref() != Some(model) {
        return Err("agent did not confirm the requested model");
    }
    Ok(())
}

fn read_models<'a>(
    options: &'a [SessionConfigOption],
    capabilities: &mut RuntimeCapabilities,
) -> Option<&'a SessionConfigOption> {
    capabilities.models.clear();
    capabilities.current_model = None;
    let option = options
        .iter()
        .find(|o| o.category == Some(SessionConfigOptionCategory::Model))?;
    let SessionConfigKind::Select(select) = &option.kind else {
        return None;
    };
    let models = &mut capabilities.models;
    let mut add = |entries: &[agent_client_protocol::v1::schema::SessionConfigSelectOption]| {
        models.extend(entries.iter().map(|o| o.value.to_string()));
    };
    match &select.options {
        SessionConfigSelectOptions::Ungrouped(entries) => add(entries),
        SessionConfigSelectOptions::Grouped(groups) => {
            for group in groups {
                add(&group.options);
            }
        }
        _ => return None,
    }
    capabilities.current_model = Some(select.current_value.to_string());
    Some(option)
}
