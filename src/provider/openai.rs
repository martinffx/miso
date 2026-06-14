use crate::agent::types::{
    CallSettings, Effort, Entry, EntryContent, EntryStatus, Role, UserMessage,
};
use crate::auth::SecretValue;
use crate::auth::openai_oauth;
use crate::provider::trait_def::Provider;
use crate::provider::types::{ProviderError, ProviderEvent, StopReason};
use async_stream::stream;
use futures::{Stream, StreamExt};
use http::Extensions;
use reqwest::header::{
    ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue, USER_AGENT,
};
use reqwest::{Request, Response, StatusCode};
use reqwest_middleware::{ClientBuilder, ClientWithMiddleware, Middleware, Next};
use reqwest_tracing::TracingMiddleware;
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use uuid::Uuid;

const OPENAI_API_BASE: &str = "https://api.openai.com/v1";
const OPENAI_CODEX_BASE: &str = "https://chatgpt.com/backend-api/codex";
const CODEX_DEFAULT_INSTRUCTIONS: &str = "You are a helpful assistant.";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const READ_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_ERROR_BODY_BYTES: usize = 64 * 1024;
const MAX_SSE_BUFFER_BYTES: usize = 1024 * 1024;
const SAFE_RESPONSE_HEADERS: &[&str] = &[
    "retry-after",
    "x-ratelimit-limit-requests",
    "x-ratelimit-remaining-requests",
    "x-ratelimit-reset-requests",
    "x-ratelimit-limit-tokens",
    "x-ratelimit-remaining-tokens",
    "x-ratelimit-reset-tokens",
    "openai-processing-ms",
    "x-request-id",
    "cf-ray",
];
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OpenAiBackend {
    PublicApi,
    ChatGptCodex,
}

impl OpenAiBackend {
    fn base_url(self) -> &'static str {
        match self {
            Self::PublicApi => OPENAI_API_BASE,
            Self::ChatGptCodex => OPENAI_CODEX_BASE,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::PublicApi => "api",
            Self::ChatGptCodex => "chatgpt_codex",
        }
    }

    fn responses_url(self) -> String {
        format!("{}/responses", self.base_url())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OpenAiAuthMode {
    ApiKey,
    OAuth,
}

impl OpenAiAuthMode {
    fn label(self) -> &'static str {
        match self {
            Self::ApiKey => "api_key",
            Self::OAuth => "oauth",
        }
    }
}

#[derive(Debug)]
struct DiagnosticsMiddleware;

#[async_trait::async_trait]
impl Middleware for DiagnosticsMiddleware {
    async fn handle(
        &self,
        req: Request,
        extensions: &mut Extensions,
        next: Next<'_>,
    ) -> reqwest_middleware::Result<Response> {
        let method = req.method().clone();
        let url = req.url().clone();
        let result = next.run(req, extensions).await;

        if let Ok(response) = &result
            && !response.status().is_success()
        {
            let sanitized_url = format!(
                "{}://{}{}",
                url.scheme(),
                url.host_str().unwrap_or("unknown"),
                url.path()
            );
            tracing::warn!(
                http_method = %method,
                url = %sanitized_url,
                status = %response.status(),
                safe_headers = ?collect_safe_headers(response.headers()),
                "provider response returned non-success status"
            );
        }

        result
    }
}

pub struct OpenAiProvider {
    credentials: OpenAiCredentials,
    backend: OpenAiBackend,
    auth_mode: OpenAiAuthMode,
}

impl std::fmt::Debug for OpenAiProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenAiProvider")
            .field("backend", &self.backend)
            .field("auth_mode", &self.auth_mode)
            .finish_non_exhaustive()
    }
}

#[derive(Clone)]
enum OpenAiCredentials {
    ApiKey(ClientWithMiddleware),
    OAuth(Arc<Mutex<OAuthSession>>),
}

struct OAuthSession {
    auth_path: PathBuf,
    access: SecretValue,
    refresh: SecretValue,
    expires: u64,
    account_id: String,
    client: ClientWithMiddleware,
}

impl OpenAiProvider {
    pub fn for_api_key(api_key: SecretValue) -> Result<Self, ProviderError> {
        Self::new(
            api_key,
            OpenAiBackend::PublicApi,
            OpenAiAuthMode::ApiKey,
            None,
            None,
            None,
            None,
        )
    }

    pub fn for_oauth(
        access_token: SecretValue,
        refresh_token: SecretValue,
        expires: u64,
        account_id: String,
        auth_path: PathBuf,
    ) -> Result<Self, ProviderError> {
        Self::new(
            access_token,
            OpenAiBackend::ChatGptCodex,
            OpenAiAuthMode::OAuth,
            Some(refresh_token),
            Some(expires),
            Some(account_id),
            Some(auth_path),
        )
    }

    fn new(
        bearer_token: SecretValue,
        backend: OpenAiBackend,
        auth_mode: OpenAiAuthMode,
        refresh_token: Option<SecretValue>,
        expires: Option<u64>,
        account_id: Option<String>,
        auth_path: Option<PathBuf>,
    ) -> Result<Self, ProviderError> {
        if bearer_token.expose_secret().trim().is_empty() {
            return Err(ProviderError::Credential(
                "OpenAI credentials must not be empty".to_string(),
            ));
        }

        let credentials = match auth_mode {
            OpenAiAuthMode::ApiKey => {
                OpenAiCredentials::ApiKey(build_client(bearer_token.expose_secret(), None)?)
            }
            OpenAiAuthMode::OAuth => {
                let refresh = refresh_token.ok_or_else(|| {
                    ProviderError::Credential(
                        "OpenAI OAuth refresh token missing; run 'miso auth openai'".to_string(),
                    )
                })?;
                let expires = expires.ok_or_else(|| {
                    ProviderError::Credential(
                        "OpenAI OAuth expiry missing; run 'miso auth openai'".to_string(),
                    )
                })?;
                let account_id = account_id.ok_or_else(|| {
                    ProviderError::Credential(
                        "OpenAI OAuth credentials missing chatgpt_account_id; run 'miso auth openai'"
                            .to_string(),
                    )
                })?;
                let auth_path = auth_path.ok_or_else(|| {
                    ProviderError::Configuration(
                        "OpenAI OAuth auth store path missing during provider construction"
                            .to_string(),
                    )
                })?;
                let client = build_client(bearer_token.expose_secret(), Some(&account_id))?;
                OpenAiCredentials::OAuth(Arc::new(Mutex::new(OAuthSession {
                    auth_path,
                    access: bearer_token,
                    refresh,
                    expires,
                    account_id,
                    client,
                })))
            }
        };

        Ok(Self {
            credentials,
            backend,
            auth_mode,
        })
    }
}

impl OAuthSession {
    fn client(&self) -> ClientWithMiddleware {
        self.client.clone()
    }

    async fn refresh_if_needed(&mut self) -> Result<(), ProviderError> {
        let now_ms = openai_oauth::current_time_ms().map_err(|err| {
            ProviderError::Credential(format!("OpenAI OAuth refresh failed: {err}"))
        })?;
        if self.expires > now_ms.saturating_add(openai_oauth::REFRESH_WINDOW_MS) {
            return Ok(());
        }

        self.refresh_with(now_ms).await
    }

    async fn force_refresh(&mut self) -> Result<(), ProviderError> {
        let now_ms = openai_oauth::current_time_ms().map_err(|err| {
            ProviderError::Credential(format!("OpenAI OAuth refresh failed: {err}"))
        })?;
        self.refresh_with(now_ms).await
    }

    async fn refresh_with(&mut self, now_ms: u64) -> Result<(), ProviderError> {
        self.refresh_with_tokens(now_ms, |refresh_token| {
            let refresh_token = refresh_token.to_string();
            async move { openai_oauth::refresh_access_token(&refresh_token).await }
        })
        .await
    }

    async fn refresh_with_tokens<F, Fut>(
        &mut self,
        now_ms: u64,
        refresh_tokens: F,
    ) -> Result<(), ProviderError>
    where
        F: FnOnce(&str) -> Fut,
        Fut: std::future::Future<
                Output = Result<openai_oauth::RefreshTokenResponse, crate::auth::AuthError>,
            >,
    {
        let refreshed = openai_oauth::refresh_oauth_record(
            &self.auth_path,
            self.access.clone(),
            self.refresh.clone(),
            self.expires,
            Some(self.account_id.clone()),
            now_ms,
            refresh_tokens,
        )
        .await
        .map_err(|err| ProviderError::Credential(format!("OpenAI OAuth refresh failed: {err}")))?;

        self.client = build_client(
            refreshed.access.expose_secret(),
            Some(&refreshed.account_id),
        )?;
        self.access = refreshed.access;
        self.refresh = refreshed.refresh;
        self.expires = refreshed.expires;
        self.account_id = refreshed.account_id;
        Ok(())
    }
}

fn build_client(
    bearer_token: &str,
    account_id: Option<&str>,
) -> Result<ClientWithMiddleware, ProviderError> {
    let mut headers = HeaderMap::new();
    let mut auth = HeaderValue::from_str(&format!("Bearer {bearer_token}"))
        .map_err(|err| ProviderError::Credential(format!("invalid bearer token header: {err}")))?;
    auth.set_sensitive(true);
    headers.insert(AUTHORIZATION, auth);

    if let Some(account_id) = account_id {
        let value = HeaderValue::from_str(account_id).map_err(|err| {
            ProviderError::Configuration(format!("invalid ChatGPT account id header: {err}"))
        })?;
        headers.insert(HeaderName::from_static("chatgpt-account-id"), value);
    }

    let http_client = reqwest::Client::builder()
        .default_headers(headers)
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_TIMEOUT)
        .build()
        .map_err(|err| {
            ProviderError::Internal(format!("failed to build OpenAI HTTP client: {err}"))
        })?;

    Ok(ClientBuilder::new(http_client)
        .with(TracingMiddleware::default())
        .with(DiagnosticsMiddleware)
        .build())
}

fn collect_safe_headers(headers: &HeaderMap) -> BTreeMap<String, String> {
    SAFE_RESPONSE_HEADERS
        .iter()
        .filter_map(|name| {
            headers
                .get(*name)
                .and_then(|value| value.to_str().ok())
                .map(|value| ((*name).to_string(), value.to_string()))
        })
        .collect()
}

fn request_headers_for_backend(
    backend: OpenAiBackend,
    session_id: Uuid,
) -> Result<HeaderMap, ProviderError> {
    let mut headers = HeaderMap::new();

    if backend != OpenAiBackend::ChatGptCodex {
        return Ok(headers);
    }

    headers.insert(
        HeaderName::from_static("originator"),
        HeaderValue::from_static("miso"),
    );
    headers.insert(
        USER_AGENT,
        HeaderValue::from_str(&format!(
            "miso/{} ({}; {})",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH,
        ))
        .map_err(|err| {
            ProviderError::Configuration(format!("invalid Codex user agent header: {err}"))
        })?,
    );
    headers.insert(
        HeaderName::from_static("session-id"),
        HeaderValue::from_str(&session_id.to_string()).map_err(|err| {
            ProviderError::Configuration(format!("invalid Codex session id header: {err}"))
        })?,
    );

    Ok(headers)
}

fn normalize_model(model: &str) -> String {
    model.strip_prefix("openai/").unwrap_or(model).to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct ResponsesRequest {
    model: String,
    input: Vec<ResponsesInputMessage>,
    stream: bool,
    store: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    instructions: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning: Option<ResponsesReasoning>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct ResponsesReasoning {
    effort: ResponsesReasoningEffort,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum ResponsesReasoningEffort {
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct ResponsesInputMessage {
    #[serde(rename = "type")]
    kind: &'static str,
    role: String,
    content: Vec<ResponsesContentPart>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ResponsesContentPart {
    InputText { text: String },
    OutputText { text: String },
}

fn build_request(
    log: &[Entry],
    queue: &[UserMessage],
    settings: &CallSettings,
    backend: OpenAiBackend,
) -> ResponsesRequest {
    // Keep provider-specific request builders separate for now; once richer
    // content types or another provider need the same mapping, extract it.
    let mut input: Vec<ResponsesInputMessage> = log
        .iter()
        .filter(|entry| entry.status != EntryStatus::Streaming)
        .filter_map(entry_to_message)
        .collect();

    for msg in queue {
        input.push(ResponsesInputMessage {
            kind: "message",
            role: "user".to_string(),
            content: vec![ResponsesContentPart::InputText {
                text: msg.content.clone(),
            }],
        });
    }

    let reasoning = settings.reasoning_effort.map(|effort| ResponsesReasoning {
        effort: match effort {
            Effort::Low => ResponsesReasoningEffort::Low,
            Effort::Medium => ResponsesReasoningEffort::Medium,
            Effort::High => ResponsesReasoningEffort::High,
        },
    });

    ResponsesRequest {
        model: normalize_model(&settings.model),
        input,
        stream: true,
        store: false,
        instructions: (backend == OpenAiBackend::ChatGptCodex)
            .then(|| CODEX_DEFAULT_INSTRUCTIONS.to_string()),
        reasoning,
    }
}

fn entry_to_message(entry: &Entry) -> Option<ResponsesInputMessage> {
    match (&entry.role, &entry.content) {
        (Role::User, EntryContent::Text(text)) => Some(ResponsesInputMessage {
            kind: "message",
            role: "user".to_string(),
            content: vec![ResponsesContentPart::InputText { text: text.clone() }],
        }),
        (Role::Assistant, EntryContent::Text(text)) => Some(ResponsesInputMessage {
            kind: "message",
            role: "assistant".to_string(),
            content: vec![ResponsesContentPart::OutputText { text: text.clone() }],
        }),
        (Role::Tool, _) => None,
    }
}

#[derive(Default)]
struct SseDecoder {
    buffer: Vec<u8>,
}

impl SseDecoder {
    fn push(&mut self, chunk: &[u8]) -> Result<Vec<SseMessage>, ProviderError> {
        if self.buffer.len().saturating_add(chunk.len()) > MAX_SSE_BUFFER_BYTES {
            return Err(ProviderError::Parse(format!(
                "OpenAI Responses SSE frame exceeded {MAX_SSE_BUFFER_BYTES} byte buffer limit"
            )));
        }
        self.buffer.extend_from_slice(chunk);
        let mut messages = Vec::new();

        while let Some((idx, delimiter_len)) = find_frame_boundary(&self.buffer) {
            let frame = self.buffer.drain(..idx).collect::<Vec<u8>>();
            self.buffer.drain(..delimiter_len);
            let frame = std::str::from_utf8(&frame).map_err(|err| {
                ProviderError::Parse(format!("invalid OpenAI Responses SSE frame: {err}"))
            })?;
            if let Some(message) = parse_sse_message(frame) {
                messages.push(message);
            }
        }

        Ok(messages)
    }

    fn has_buffered_data(&self) -> bool {
        !self.buffer.is_empty()
    }
}

fn find_frame_boundary(buffer: &[u8]) -> Option<(usize, usize)> {
    let mut idx = 0;
    while idx < buffer.len() {
        match buffer[idx] {
            b'\n' if buffer.get(idx + 1) == Some(&b'\n') => return Some((idx, 2)),
            b'\r' if buffer.get(idx + 1) == Some(&b'\r') => return Some((idx, 2)),
            b'\r'
                if buffer.get(idx + 1) == Some(&b'\n')
                    && buffer.get(idx + 2) == Some(&b'\r')
                    && buffer.get(idx + 3) == Some(&b'\n') =>
            {
                return Some((idx, 4));
            }
            _ => idx += 1,
        }
    }

    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SseMessage {
    event: Option<String>,
    data: String,
}

fn parse_sse_message(frame: &str) -> Option<SseMessage> {
    let mut event = None;
    let mut data_lines = Vec::new();

    for line in frame.lines() {
        if line.is_empty() || line.starts_with(':') {
            continue;
        }
        if let Some(value) = line.strip_prefix("event:") {
            event = Some(value.trim_start().to_string());
            continue;
        }
        if let Some(value) = line.strip_prefix("data:") {
            data_lines.push(value.trim_start().to_string());
        }
    }

    if data_lines.is_empty() {
        return None;
    }

    Some(SseMessage {
        event,
        data: data_lines.join("\n"),
    })
}

fn parse_response_event(data: &str) -> Result<Option<ProviderEvent>, ProviderError> {
    let payload: Value = serde_json::from_str(data)
        .map_err(|err| ProviderError::Parse(format!("invalid OpenAI Responses event: {err}")))?;

    let Some(kind) = payload.get("type").and_then(Value::as_str) else {
        return Err(ProviderError::Parse(
            "OpenAI Responses event missing type".to_string(),
        ));
    };

    match kind {
        "response.output_text.delta" => Ok(payload
            .get("delta")
            .and_then(Value::as_str)
            .map(|delta| ProviderEvent::TextDelta(delta.to_string()))),
        "response.completed" => Ok(Some(ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        })),
        "response.failed" => {
            let message = payload
                .pointer("/response/error/message")
                .and_then(Value::as_str)
                .or_else(|| payload.pointer("/error/message").and_then(Value::as_str))
                .unwrap_or("OpenAI Responses request failed")
                .to_string();
            let error_code = payload
                .pointer("/response/error/code")
                .and_then(Value::as_str)
                .or_else(|| payload.pointer("/error/code").and_then(Value::as_str))
                .map(str::to_string);

            Ok(Some(ProviderEvent::Error(ProviderError::Api {
                message,
                status_code: None,
                error_code,
            })))
        }
        "response.incomplete" => {
            let reason = payload
                .pointer("/response/incomplete_details/reason")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            match reason {
                "max_output_tokens" | "max_tokens" => Ok(Some(ProviderEvent::Done {
                    stop_reason: StopReason::Length,
                })),
                _ => Ok(Some(ProviderEvent::Error(ProviderError::Api {
                    message: format!("OpenAI Responses request incomplete: {reason}"),
                    status_code: None,
                    error_code: None,
                }))),
            }
        }
        _ => Ok(None),
    }
}

fn extract_error_message_and_code(body: &str) -> (Option<String>, Option<String>) {
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return (None, None);
    };

    let message = value
        .pointer("/error/message")
        .and_then(Value::as_str)
        .or_else(|| value.pointer("/message").and_then(Value::as_str))
        .or_else(|| value.pointer("/detail").and_then(Value::as_str))
        .or_else(|| value.pointer("/error").and_then(Value::as_str))
        .map(str::trim)
        .filter(|message| !message.is_empty())
        .map(str::to_string);
    let error_code = value
        .pointer("/error/code")
        .and_then(Value::as_str)
        .or_else(|| value.pointer("/code").and_then(Value::as_str))
        .map(str::to_string);

    (message, error_code)
}

fn error_body_preview(body: &str) -> Option<String> {
    let compact = body.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.is_empty() {
        return None;
    }

    const MAX_BODY_PREVIEW_CHARS: usize = 240;
    let mut chars = compact.chars();
    let preview: String = chars.by_ref().take(MAX_BODY_PREVIEW_CHARS).collect();
    let truncated = chars.next().is_some();

    Some(if truncated {
        format!("{preview}...")
    } else {
        preview
    })
}

fn non_success_error(status: StatusCode, headers: &HeaderMap, body: &str) -> ProviderError {
    let (body_message, error_code) = extract_error_message_and_code(body);
    let body_preview = error_body_preview(body);

    tracing::warn!(
        status = %status,
        safe_headers = ?collect_safe_headers(headers),
        body_preview = body_preview.as_deref().unwrap_or(""),
        "OpenAI Responses request failed"
    );

    let message = match body_message.or_else(|| body_preview.clone()) {
        Some(detail) => format!("OpenAI Responses request failed: {status} {detail}"),
        None => format!("OpenAI Responses request failed: {status}"),
    };

    ProviderError::Api {
        message,
        status_code: Some(status.as_u16()),
        error_code,
    }
}

fn request_error(error: reqwest_middleware::Error) -> ProviderError {
    ProviderError::Network {
        message: error.to_string(),
        retryable: false,
    }
}

async fn read_error_body_capped(mut response: Response, max_bytes: usize) -> String {
    let mut body = Vec::new();

    while body.len() < max_bytes {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                let remaining = max_bytes - body.len();
                let take = remaining.min(chunk.len());
                body.extend_from_slice(&chunk[..take]);
                if take < chunk.len() {
                    break;
                }
            }
            Ok(None) => break,
            Err(err) => {
                tracing::debug!(error = %err, "failed reading capped OpenAI error body");
                break;
            }
        }
    }

    String::from_utf8_lossy(&body).into_owned()
}

async fn send_request(
    client: &ClientWithMiddleware,
    backend: OpenAiBackend,
    session_id: Uuid,
    request: &ResponsesRequest,
) -> Result<Response, ProviderError> {
    let backend_headers = request_headers_for_backend(backend, session_id)?;
    let mut request_builder = client
        .post(backend.responses_url())
        .header(ACCEPT, "text/event-stream")
        .header(CONTENT_TYPE, "application/json")
        .json(request);

    for (name, value) in &backend_headers {
        request_builder = request_builder.header(name, value);
    }

    request_builder.send().await.map_err(request_error)
}

fn stream_end_error(decoder: &SseDecoder) -> ProviderError {
    if decoder.has_buffered_data() {
        ProviderError::Parse("OpenAI Responses stream ended with incomplete SSE frame".to_string())
    } else {
        ProviderError::Network {
            message: "OpenAI Responses stream ended before terminal event".to_string(),
            retryable: false,
        }
    }
}

fn process_sse_messages(
    decoder: &mut SseDecoder,
    chunk: &[u8],
) -> Result<Vec<ProviderEvent>, ProviderError> {
    let mut events = Vec::new();
    for message in decoder.push(chunk)? {
        if message.data == "[DONE]" {
            events.push(ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            });
            continue;
        }

        match parse_response_event(&message.data) {
            Ok(Some(event)) => {
                if matches!(event, ProviderEvent::Error(_)) {
                    return Ok(vec![event]);
                }
                events.push(event);
            }
            Ok(None) => {
                tracing::trace!(
                    event_type = message.event.as_deref().unwrap_or("message"),
                    "ignoring OpenAI Responses event"
                );
            }
            Err(err) => {
                // Malformed upstream frames abort the stream immediately.
                // Preserving earlier same-chunk deltas is deferred until we
                // see a real provider emit mixed valid/invalid frames.
                tracing::warn!(
                    event_type = message.event.as_deref().unwrap_or("message"),
                    error = %err,
                    "failed to parse OpenAI Responses event"
                );
                return Err(err);
            }
        }
    }

    Ok(events)
}

impl Provider for OpenAiProvider {
    fn stream(
        &self,
        session_id: Uuid,
        log: &[Entry],
        settings: &CallSettings,
    ) -> impl std::future::Future<Output = Pin<Box<dyn Stream<Item = ProviderEvent> + Send>>> + Send
    {
        let request = build_request(log, &[], settings, self.backend);
        let credentials = self.credentials.clone();
        let backend = self.backend;
        let auth_mode = self.auth_mode;

        async move {
            let model = request.model.clone();
            tracing::info!(
                provider = "openai",
                endpoint = "responses",
                backend = backend.label(),
                auth_mode = auth_mode.label(),
                model = %model,
                "starting OpenAI Responses request"
            );

            let response = match credentials {
                OpenAiCredentials::ApiKey(client) => {
                    match send_request(&client, backend, session_id, &request).await {
                        Ok(response) => response,
                        Err(err) => {
                            return Box::pin(futures::stream::iter(vec![ProviderEvent::Error(err)]))
                                as Pin<Box<dyn Stream<Item = ProviderEvent> + Send>>;
                        }
                    }
                }
                OpenAiCredentials::OAuth(session) => {
                    // The agent loop currently drives one active provider
                    // stream at a time, so we only serialize refresh state.
                    // If provider usage becomes concurrent, revisit this 401
                    // retry path before widening the mutex scope.
                    let first_client = {
                        let mut session = session.lock().await;
                        if let Err(err) = session.refresh_if_needed().await {
                            return Box::pin(futures::stream::iter(vec![ProviderEvent::Error(err)]))
                                as Pin<Box<dyn Stream<Item = ProviderEvent> + Send>>;
                        }
                        session.client()
                    };

                    let first_response =
                        match send_request(&first_client, backend, session_id, &request).await {
                            Ok(response) => response,
                            Err(err) => {
                                return Box::pin(futures::stream::iter(vec![ProviderEvent::Error(
                                    err,
                                )]))
                                    as Pin<Box<dyn Stream<Item = ProviderEvent> + Send>>;
                            }
                        };

                    if first_response.status() != StatusCode::UNAUTHORIZED {
                        first_response
                    } else {
                        let retry_client = {
                            let mut session = session.lock().await;
                            if let Err(err) = session.force_refresh().await {
                                return Box::pin(futures::stream::iter(vec![ProviderEvent::Error(
                                    err,
                                )]))
                                    as Pin<Box<dyn Stream<Item = ProviderEvent> + Send>>;
                            }
                            session.client()
                        };

                        match send_request(&retry_client, backend, session_id, &request).await {
                            Ok(response) => response,
                            Err(err) => {
                                return Box::pin(futures::stream::iter(vec![ProviderEvent::Error(
                                    err,
                                )]))
                                    as Pin<Box<dyn Stream<Item = ProviderEvent> + Send>>;
                            }
                        }
                    }
                }
            };

            if !response.status().is_success() {
                let status = response.status();
                let headers = response.headers().clone();
                let body = read_error_body_capped(response, MAX_ERROR_BODY_BYTES).await;
                return Box::pin(futures::stream::iter(vec![ProviderEvent::Error(
                    non_success_error(status, &headers, &body),
                )])) as Pin<Box<dyn Stream<Item = ProviderEvent> + Send>>;
            }

            let stream = stream! {
                let mut decoder = SseDecoder::default();
                let mut bytes_stream = response.bytes_stream();

                while let Some(chunk) = bytes_stream.next().await {
                    match chunk {
                        Ok(chunk) => {
                            match process_sse_messages(&mut decoder, &chunk) {
                                Ok(events) => {
                                    for event in events {
                                        if matches!(event, ProviderEvent::Done { .. }) {
                                            yield event;
                                            return;
                                        }
                                        if matches!(event, ProviderEvent::Error(_)) {
                                            yield event;
                                            return;
                                        }
                                        yield event;
                                    }
                                }
                                Err(err) => {
                                    yield ProviderEvent::Error(err);
                                    return;
                                }
                            }
                        }
                        Err(err) => {
                            yield ProviderEvent::Error(ProviderError::Network {
                                message: err.to_string(),
                                retryable: false,
                            });
                            return;
                        }
                    }
                }

                yield ProviderEvent::Error(stream_end_error(&decoder));
            };

            Box::pin(stream) as Pin<Box<dyn Stream<Item = ProviderEvent> + Send>>
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::types::{Entry, EntryContent, EntryStatus, Role};
    use base64::Engine;
    use std::io;

    fn secret(value: &str) -> SecretValue {
        SecretValue::from(value)
    }

    fn collect_stream_events(chunks: Vec<Result<Vec<u8>, io::Error>>) -> Vec<ProviderEvent> {
        let mut decoder = SseDecoder::default();
        let mut events = Vec::new();
        let mut saw_terminal = false;

        for chunk in chunks {
            match chunk {
                Ok(chunk) => match process_sse_messages(&mut decoder, &chunk) {
                    Ok(decoded) => {
                        for event in decoded {
                            if matches!(event, ProviderEvent::Done { .. })
                                || matches!(event, ProviderEvent::Error(_))
                            {
                                saw_terminal = true;
                            }
                            events.push(event);
                        }
                    }
                    Err(err) => {
                        events.push(ProviderEvent::Error(err));
                        saw_terminal = true;
                    }
                },
                Err(err) => {
                    events.push(ProviderEvent::Error(ProviderError::Network {
                        message: err.to_string(),
                        retryable: false,
                    }));
                    saw_terminal = true;
                }
            }
        }

        if !saw_terminal {
            events.push(ProviderEvent::Error(stream_end_error(&decoder)));
        }

        events
    }

    #[test]
    fn provider_build_request_converts_entries() {
        let log = vec![
            Entry::new_user("hello"),
            Entry {
                id: uuid::Uuid::new_v4(),
                role: Role::Assistant,
                content: EntryContent::Text("hi".to_string()),
                status: EntryStatus::Finalized,
            },
        ];
        let settings = CallSettings::default();
        let request = build_request(&log, &[], &settings, OpenAiBackend::PublicApi);

        assert_eq!(request.input.len(), 2);
        assert_eq!(request.model, "gpt-4o-mini");
        assert!(request.stream);
        assert!(!request.store);
        assert_eq!(
            request.input[0].content,
            vec![ResponsesContentPart::InputText {
                text: "hello".to_string()
            }]
        );
        assert_eq!(
            request.input[1].content,
            vec![ResponsesContentPart::OutputText {
                text: "hi".to_string()
            }]
        );
    }

    #[test]
    fn provider_build_request_includes_explicit_reasoning_effort() {
        let settings = CallSettings {
            model: "o3-mini".to_string(),
            reasoning_effort: Some(Effort::High),
        };
        let request = build_request(&[], &[], &settings, OpenAiBackend::PublicApi);

        assert_eq!(
            request.reasoning,
            Some(ResponsesReasoning {
                effort: ResponsesReasoningEffort::High
            })
        );
    }

    #[test]
    fn empty_openai_credentials_fail_during_provider_construction() {
        let err = OpenAiProvider::for_api_key(SecretValue::from(String::new())).unwrap_err();

        assert_eq!(err.to_string(), "OpenAI credentials must not be empty");
    }

    #[tokio::test]
    async fn oauth_session_refresh_updates_credentials_before_requests() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");
        let initial_client = build_client("old-access", Some("acct-1")).unwrap();
        let mut session = OAuthSession {
            auth_path: path,
            access: secret("old-access"),
            refresh: secret("old-refresh"),
            expires: 1_000,
            account_id: "acct-1".to_string(),
            client: initial_client,
        };

        session
            .refresh_with_tokens(1_000, |_refresh| async {
                Ok(openai_oauth::RefreshTokenResponse {
                    id_token: Some({
                        let header = base64::engine::general_purpose::URL_SAFE_NO_PAD
                            .encode(r#"{"alg":"none"}"#);
                        let body = base64::engine::general_purpose::URL_SAFE_NO_PAD
                            .encode(r#"{"chatgpt_account_id":"acct-2"}"#);
                        format!("{header}.{body}.sig")
                    }),
                    access_token: "new-access".to_string(),
                    refresh_token: Some("new-refresh".to_string()),
                    expires_in: Some(3600),
                })
            })
            .await
            .unwrap();

        assert_eq!(session.access.expose_secret(), "new-access");
        assert_eq!(session.refresh.expose_secret(), "new-refresh");
        assert_eq!(session.expires, 3_601_000);
        assert_eq!(session.account_id, "acct-1");
    }

    #[tokio::test]
    async fn oauth_session_refresh_if_needed_skips_when_token_is_fresh() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");
        let initial_client = build_client("fresh-access", Some("acct-1")).unwrap();
        let mut session = OAuthSession {
            auth_path: path,
            access: secret("fresh-access"),
            refresh: secret("fresh-refresh"),
            expires: u64::MAX,
            account_id: "acct-1".to_string(),
            client: initial_client,
        };

        session.refresh_if_needed().await.unwrap();

        assert_eq!(session.access.expose_secret(), "fresh-access");
        assert_eq!(session.refresh.expose_secret(), "fresh-refresh");
        assert_eq!(session.account_id, "acct-1");
    }

    #[test]
    fn openai_prefixed_models_are_normalized_only_for_openai() {
        let request = build_request(
            &[],
            &[],
            &CallSettings {
                model: "openai/gpt-5.5".to_string(),
                reasoning_effort: None,
            },
            OpenAiBackend::PublicApi,
        );

        assert_eq!(request.model, "gpt-5.5");
    }

    #[test]
    fn non_prefixed_openai_models_pass_through_unchanged() {
        let request = build_request(
            &[],
            &[],
            &CallSettings {
                model: "gpt-5.5".to_string(),
                reasoning_effort: None,
            },
            OpenAiBackend::PublicApi,
        );

        assert_eq!(request.model, "gpt-5.5");
    }

    #[test]
    fn openai_api_key_targets_public_responses_url() {
        assert_eq!(
            OpenAiBackend::PublicApi.responses_url(),
            "https://api.openai.com/v1/responses"
        );
    }

    #[test]
    fn openai_oauth_targets_codex_responses_url() {
        assert_eq!(
            OpenAiBackend::ChatGptCodex.responses_url(),
            "https://chatgpt.com/backend-api/codex/responses"
        );
    }

    #[test]
    fn codex_requests_include_default_instructions() {
        let request = build_request(
            &[],
            &[],
            &CallSettings::default(),
            OpenAiBackend::ChatGptCodex,
        );

        assert_eq!(
            request.instructions,
            Some(CODEX_DEFAULT_INSTRUCTIONS.to_string())
        );
    }

    #[test]
    fn public_api_requests_omit_default_instructions() {
        let request = build_request(&[], &[], &CallSettings::default(), OpenAiBackend::PublicApi);

        assert_eq!(request.instructions, None);
    }

    #[test]
    fn public_api_backend_adds_no_codex_headers() {
        let headers =
            request_headers_for_backend(OpenAiBackend::PublicApi, Uuid::new_v4()).unwrap();

        assert!(headers.is_empty());
    }

    #[test]
    fn codex_backend_adds_agent_session_headers() {
        let session_id = Uuid::new_v4();
        let headers = request_headers_for_backend(OpenAiBackend::ChatGptCodex, session_id).unwrap();

        assert_eq!(
            headers
                .get("originator")
                .and_then(|value| value.to_str().ok()),
            Some("miso")
        );
        assert_eq!(
            headers
                .get("session-id")
                .and_then(|value| value.to_str().ok()),
            Some(session_id.to_string().as_str())
        );
        assert!(headers.contains_key(USER_AGENT));
    }

    #[test]
    fn parse_sse_message_reads_event_and_data_lines() {
        let message =
            parse_sse_message("event: response\ndata: {\"type\":\"response.completed\"}\n")
                .unwrap();

        assert_eq!(message.event.as_deref(), Some("response"));
        assert_eq!(message.data, "{\"type\":\"response.completed\"}");
    }

    #[test]
    fn parse_sse_message_ignores_event_only_frames() {
        assert!(parse_sse_message("event: ping\n\n").is_none());
    }

    #[test]
    fn sse_decoder_handles_chunked_messages() {
        let mut decoder = SseDecoder::default();
        assert!(
            decoder
                .push(b"data: {\"type\":\"response.output_text.delta\",")
                .unwrap()
                .is_empty()
        );
        let messages = decoder.push(b"\"delta\":\"hi\"}\n\n").unwrap();

        assert_eq!(messages.len(), 1);
        assert_eq!(
            messages[0].data,
            "{\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}"
        );
    }

    #[test]
    fn sse_decoder_rejects_frames_larger_than_buffer_cap() {
        let mut decoder = SseDecoder::default();
        let err = decoder
            .push(&vec![b'x'; MAX_SSE_BUFFER_BYTES + 1])
            .unwrap_err();

        assert_eq!(
            err,
            ProviderError::Parse(format!(
                "OpenAI Responses SSE frame exceeded {MAX_SSE_BUFFER_BYTES} byte buffer limit"
            ))
        );
    }

    #[test]
    fn sse_decoder_preserves_split_utf8_across_chunks() {
        let mut decoder = SseDecoder::default();
        let mut first = b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"".to_vec();
        first.extend_from_slice(&[0xF0, 0x9F]);
        assert!(decoder.push(&first).unwrap().is_empty());

        let second = vec![0x98, 0x80, b'"', b'}', b'\n', b'\n'];
        let messages = decoder.push(&second).unwrap();

        assert_eq!(messages.len(), 1);
        let event = parse_response_event(&messages[0].data).unwrap();
        assert_eq!(event, Some(ProviderEvent::TextDelta("😀".to_string())));
    }

    #[test]
    fn sse_decoder_reports_incomplete_utf8_frame_at_eof() {
        let mut decoder = SseDecoder::default();
        let mut bytes = b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"".to_vec();
        bytes.extend_from_slice(&[0xF0, 0x9F]);
        bytes.extend_from_slice(b"\n\n");

        let err = decoder.push(&bytes).unwrap_err();

        assert!(matches!(err, ProviderError::Parse(_)));
    }

    #[test]
    fn eof_before_terminal_event_returns_provider_error() {
        let events = collect_stream_events(vec![Ok(
            b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n".to_vec(),
        )]);

        assert_eq!(
            events,
            vec![
                ProviderEvent::TextDelta("hi".to_string()),
                ProviderEvent::Error(ProviderError::Network {
                    message: "OpenAI Responses stream ended before terminal event".to_string(),
                    retryable: false,
                }),
            ]
        );
    }

    #[test]
    fn response_failed_event_is_terminal_even_if_done_frame_follows() {
        let events = collect_stream_events(vec![Ok(
            b"data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"message\":\"denied\",\"code\":\"nope\"}}}\n\ndata: [DONE]\n\n"
                .to_vec(),
        )]);

        assert_eq!(
            events,
            vec![ProviderEvent::Error(ProviderError::Api {
                message: "denied".to_string(),
                status_code: None,
                error_code: Some("nope".to_string()),
            })]
        );
    }

    #[test]
    fn parse_response_event_maps_text_delta() {
        let event =
            parse_response_event(r#"{"type":"response.output_text.delta","delta":"hello"}"#)
                .unwrap();

        assert_eq!(event, Some(ProviderEvent::TextDelta("hello".to_string())));
    }

    #[test]
    fn parse_response_event_maps_completed() {
        let event =
            parse_response_event(r#"{"type":"response.completed","response":{"id":"resp_1"}}"#)
                .unwrap();

        assert_eq!(
            event,
            Some(ProviderEvent::Done {
                stop_reason: StopReason::EndTurn
            })
        );
    }

    #[test]
    fn parse_response_event_maps_failed() {
        let event = parse_response_event(
            r#"{"type":"response.failed","response":{"error":{"message":"denied","code":"nope"}}}"#,
        )
        .unwrap();

        assert_eq!(
            event,
            Some(ProviderEvent::Error(ProviderError::Api {
                message: "denied".to_string(),
                status_code: None,
                error_code: Some("nope".to_string()),
            }))
        );
    }

    #[test]
    fn parse_response_event_maps_max_output_truncation_to_length_stop() {
        let event = parse_response_event(
            r#"{"type":"response.incomplete","response":{"incomplete_details":{"reason":"max_output_tokens"}}}"#,
        )
        .unwrap();

        assert_eq!(
            event,
            Some(ProviderEvent::Done {
                stop_reason: StopReason::Length,
            })
        );
    }

    #[test]
    fn same_chunk_delta_and_incomplete_preserves_partial_output() {
        let events = collect_stream_events(vec![Ok(
            b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\ndata: {\"type\":\"response.incomplete\",\"response\":{\"incomplete_details\":{\"reason\":\"max_output_tokens\"}}}\n\n"
                .to_vec(),
        )]);

        assert_eq!(
            events,
            vec![
                ProviderEvent::TextDelta("hi".to_string()),
                ProviderEvent::Done {
                    stop_reason: StopReason::Length,
                },
            ]
        );
    }

    #[test]
    fn parse_response_event_returns_parse_error_for_invalid_json() {
        let err = parse_response_event("not-json").unwrap_err();
        assert!(matches!(err, ProviderError::Parse(_)));
    }

    #[test]
    fn non_success_error_includes_status_and_code() {
        let headers = HeaderMap::new();
        let err = non_success_error(
            StatusCode::TOO_MANY_REQUESTS,
            &headers,
            r#"{"error":{"message":"rate limited","code":"too_many_requests"}}"#,
        );

        assert_eq!(
            err,
            ProviderError::Api {
                message: "OpenAI Responses request failed: 429 Too Many Requests rate limited"
                    .to_string(),
                status_code: Some(429),
                error_code: Some("too_many_requests".to_string()),
            }
        );
    }

    #[test]
    fn non_success_error_reads_top_level_message_shape() {
        let headers = HeaderMap::new();
        let err = non_success_error(
            StatusCode::BAD_REQUEST,
            &headers,
            r#"{"message":"bad payload","code":"bad_request"}"#,
        );

        assert_eq!(
            err,
            ProviderError::Api {
                message: "OpenAI Responses request failed: 400 Bad Request bad payload".to_string(),
                status_code: Some(400),
                error_code: Some("bad_request".to_string()),
            }
        );
    }

    #[test]
    fn non_success_error_falls_back_to_plain_text_body_preview() {
        let headers = HeaderMap::new();
        let err = non_success_error(
            StatusCode::BAD_REQUEST,
            &headers,
            "plain upstream failure body",
        );

        assert_eq!(
            err,
            ProviderError::Api {
                message:
                    "OpenAI Responses request failed: 400 Bad Request plain upstream failure body"
                        .to_string(),
                status_code: Some(400),
                error_code: None,
            }
        );
    }

    #[tokio::test]
    async fn oauth_provider_requires_account_id_for_construction() {
        let err = OpenAiProvider::new(
            secret("access"),
            OpenAiBackend::ChatGptCodex,
            OpenAiAuthMode::OAuth,
            Some(secret("refresh")),
            Some(1_000),
            None,
            Some(std::path::PathBuf::from("auth.json")),
        )
        .unwrap_err();

        assert_eq!(
            err.to_string(),
            "OpenAI OAuth credentials missing chatgpt_account_id; run 'miso auth openai'"
        );
    }
}
