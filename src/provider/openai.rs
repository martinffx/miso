use crate::agent::projection::PromptProjection;
#[cfg(test)]
use crate::agent::projection::PromptTurn;
use crate::agent::types::CallSettings;
use crate::auth::SecretValue;
use crate::auth::openai_oauth;
#[cfg(test)]
use crate::prompt::SystemContext;
use crate::provider::responses_client::{self, ResponsesBackendPolicy, ResponsesClient};
use crate::provider::trait_def::Provider;
use crate::provider::types::{ProviderError, ProviderEvent};
use async_stream::stream;
use futures::{Stream, StreamExt};
use http::Extensions;
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderName, HeaderValue, USER_AGENT};
use reqwest::{Request, Response, StatusCode};
use reqwest_middleware::{ClientBuilder, ClientWithMiddleware, Middleware, Next};
use reqwest_tracing::TracingMiddleware;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use uuid::Uuid;

const OPENAI_API_RESPONSES_URL: &str = "https://api.openai.com/v1/responses";
const OPENAI_CODEX_RESPONSES_URL: &str = "https://chatgpt.com/backend-api/codex/responses";
const CODEX_DEFAULT_INSTRUCTIONS: &str = "You are a helpful assistant.";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const READ_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_ERROR_BODY_BYTES: usize = responses_client::MAX_ERROR_BODY_BYTES;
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
    fn label(self) -> &'static str {
        match self {
            Self::PublicApi => "api",
            Self::ChatGptCodex => "chatgpt_codex",
        }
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
    responses_client: ResponsesClient,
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
    generation: u64,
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

    #[cfg(test)]
    pub(crate) fn for_api_key_at(
        api_key: SecretValue,
        endpoint: String,
    ) -> Result<Self, ProviderError> {
        let mut provider = Self::for_api_key(api_key)?;
        let mut policy = responses_policy(OpenAiBackend::PublicApi);
        policy.responses_url = Box::leak(endpoint.into_boxed_str());
        provider.responses_client = ResponsesClient::new(policy);
        Ok(provider)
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
                    generation: 0,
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
            responses_client: ResponsesClient::new(responses_policy(backend)),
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

    async fn refresh_if_current(&mut self, generation: u64) -> Result<(), ProviderError> {
        let now_ms = openai_oauth::current_time_ms().map_err(|err| {
            ProviderError::Credential(format!("OpenAI OAuth refresh failed: {err}"))
        })?;
        self.refresh_if_current_with(generation, now_ms, |refresh_token| {
            let refresh_token = refresh_token.to_string();
            async move { openai_oauth::refresh_access_token(&refresh_token).await }
        })
        .await
    }

    async fn refresh_if_current_with<F, Fut>(
        &mut self,
        generation: u64,
        now_ms: u64,
        refresh_tokens: F,
    ) -> Result<(), ProviderError>
    where
        F: FnOnce(&str) -> Fut,
        Fut: std::future::Future<
                Output = Result<openai_oauth::RefreshTokenResponse, crate::auth::AuthError>,
            >,
    {
        if self.generation != generation {
            return Ok(());
        }
        self.refresh_with_tokens(now_ms, refresh_tokens).await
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
        self.generation += 1;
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

fn normalize_model(model: &str) -> String {
    model.strip_prefix("openai/").unwrap_or(model).to_string()
}

type SseDecoder = responses_client::SseDecoder;

fn no_default_instructions() -> Option<String> {
    None
}

fn codex_default_instructions() -> Option<String> {
    Some(CODEX_DEFAULT_INSTRUCTIONS.to_string())
}

fn public_api_request_headers(_session_id: Uuid) -> Result<HeaderMap, ProviderError> {
    Ok(HeaderMap::new())
}

fn codex_request_headers(session_id: Uuid) -> Result<HeaderMap, ProviderError> {
    let mut headers = HeaderMap::new();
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

fn responses_policy(backend: OpenAiBackend) -> ResponsesBackendPolicy {
    match backend {
        OpenAiBackend::PublicApi => ResponsesBackendPolicy {
            provider_label: "OpenAI",
            backend_label: backend.label(),
            responses_url: OPENAI_API_RESPONSES_URL,
            normalize_model,
            default_instructions: no_default_instructions,
            request_headers: public_api_request_headers,
            auto_reasoning_continuity: true,
        },
        OpenAiBackend::ChatGptCodex => ResponsesBackendPolicy {
            provider_label: "OpenAI",
            backend_label: backend.label(),
            responses_url: OPENAI_CODEX_RESPONSES_URL,
            normalize_model,
            default_instructions: codex_default_instructions,
            request_headers: codex_request_headers,
            auto_reasoning_continuity: true,
        },
    }
}

#[cfg(test)]
fn build_request(
    prompt: &[PromptTurn],
    settings: &CallSettings,
    backend: OpenAiBackend,
) -> responses_client::ResponsesRequest {
    let projection = PromptProjection::new(SystemContext::from_prompt_body(""), prompt.to_vec())
        .with_tool_definitions(
            crate::agent::projection::test_registry()
                .definitions()
                .cloned()
                .collect(),
        );
    responses_client::build_request(&projection, settings, responses_policy(backend))
}

#[cfg(test)]
fn build_request_with_system_context(
    system_context: &str,
    prompt: &[PromptTurn],
    settings: &CallSettings,
    backend: OpenAiBackend,
) -> responses_client::ResponsesRequest {
    let projection = PromptProjection::new(
        SystemContext::from_prompt_body(system_context),
        prompt.to_vec(),
    )
    .with_tool_definitions(
        crate::agent::projection::test_registry()
            .definitions()
            .cloned()
            .collect(),
    );
    responses_client::build_request(&projection, settings, responses_policy(backend))
}

#[cfg(test)]
fn request_headers_for_backend(
    backend: OpenAiBackend,
    session_id: Uuid,
) -> Result<HeaderMap, ProviderError> {
    match backend {
        OpenAiBackend::PublicApi => public_api_request_headers(session_id),
        OpenAiBackend::ChatGptCodex => codex_request_headers(session_id),
    }
}

#[cfg(test)]
fn parse_sse_message(frame: &str) -> Option<responses_client::SseMessage> {
    responses_client::parse_sse_message(frame)
}

#[cfg(test)]
fn parse_response_event(data: &str) -> Result<Option<ProviderEvent>, ProviderError> {
    responses_client::parse_response_event("OpenAI", data)
}

#[cfg(test)]
fn non_success_error_for_backend(
    backend: OpenAiBackend,
    status: StatusCode,
    headers: &HeaderMap,
    body: &str,
) -> ProviderError {
    responses_client::non_success_error(responses_policy(backend), status, headers, body)
}

#[cfg(test)]
fn non_success_error(status: StatusCode, headers: &HeaderMap, body: &str) -> ProviderError {
    non_success_error_for_backend(OpenAiBackend::PublicApi, status, headers, body)
}

async fn read_error_body_capped(response: Response, max_bytes: usize) -> String {
    responses_client::read_error_body_capped(response, max_bytes).await
}

#[cfg(test)]
fn stream_end_error_for_backend(backend: OpenAiBackend, decoder: &SseDecoder) -> ProviderError {
    responses_client::stream_end_error(responses_policy(backend), decoder)
}

#[cfg(test)]
fn stream_end_error(decoder: &SseDecoder) -> ProviderError {
    stream_end_error_for_backend(OpenAiBackend::PublicApi, decoder)
}

#[cfg(test)]
fn process_sse_messages_for_backend(
    backend: OpenAiBackend,
    decoder: &mut SseDecoder,
    chunk: &[u8],
) -> Result<Vec<ProviderEvent>, ProviderError> {
    responses_client::process_sse_messages(decoder, chunk, responses_policy(backend))
}

#[cfg(test)]
fn process_sse_messages(
    decoder: &mut SseDecoder,
    chunk: &[u8],
) -> Result<Vec<ProviderEvent>, ProviderError> {
    process_sse_messages_for_backend(OpenAiBackend::PublicApi, decoder, chunk)
}

impl Provider for OpenAiProvider {
    fn stream(
        &self,
        session_id: Uuid,
        projection: &PromptProjection,
        settings: &CallSettings,
    ) -> impl std::future::Future<Output = Pin<Box<dyn Stream<Item = ProviderEvent> + Send>>> + Send
    {
        let request = self.responses_client.build_request(projection, settings);
        let credentials = self.credentials.clone();
        let auth_mode = self.auth_mode;
        let responses_client = self.responses_client.clone();

        async move {
            let model = request.model.clone();
            tracing::info!(
                provider = "openai",
                endpoint = "responses",
                backend = responses_client.backend_label(),
                auth_mode = auth_mode.label(),
                model = %model,
                "starting OpenAI Responses request"
            );

            let response = match credentials {
                OpenAiCredentials::ApiKey(client) => {
                    match responses_client
                        .send_request(&client, session_id, &request)
                        .await
                    {
                        Ok(response) => response,
                        Err(err) => {
                            return Box::pin(futures::stream::iter(vec![ProviderEvent::Error(err)]))
                                as Pin<Box<dyn Stream<Item = ProviderEvent> + Send>>;
                        }
                    }
                }
                OpenAiCredentials::OAuth(session) => {
                    let (first_client, generation) = {
                        let mut session = session.lock().await;
                        if let Err(err) = session.refresh_if_needed().await {
                            return Box::pin(futures::stream::iter(vec![ProviderEvent::Error(err)]))
                                as Pin<Box<dyn Stream<Item = ProviderEvent> + Send>>;
                        }
                        (session.client(), session.generation)
                    };

                    let first_response = match responses_client
                        .send_request(&first_client, session_id, &request)
                        .await
                    {
                        Ok(response) => response,
                        Err(err) => {
                            return Box::pin(futures::stream::iter(vec![ProviderEvent::Error(err)]))
                                as Pin<Box<dyn Stream<Item = ProviderEvent> + Send>>;
                        }
                    };

                    if first_response.status() != StatusCode::UNAUTHORIZED {
                        first_response
                    } else {
                        let retry_client = {
                            let mut session = session.lock().await;
                            if let Err(err) = session.refresh_if_current(generation).await {
                                return Box::pin(futures::stream::iter(vec![ProviderEvent::Error(
                                    err,
                                )]))
                                    as Pin<Box<dyn Stream<Item = ProviderEvent> + Send>>;
                            }
                            session.client()
                        };

                        match responses_client
                            .send_request(&retry_client, session_id, &request)
                            .await
                        {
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
                    responses_client.non_success_error(status, &headers, &body),
                )])) as Pin<Box<dyn Stream<Item = ProviderEvent> + Send>>;
            }

            let stream = stream! {
                let mut decoder = SseDecoder::default();
                let mut bytes_stream = response.bytes_stream();

                while let Some(chunk) = bytes_stream.next().await {
                    match chunk {
                        Ok(chunk) => {
                            match responses_client.process_sse_messages(&mut decoder, &chunk) {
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

                yield ProviderEvent::Error(responses_client.stream_end_error(&decoder));
            };

            Box::pin(stream) as Pin<Box<dyn Stream<Item = ProviderEvent> + Send>>
        }
    }
}

#[cfg(test)]
mod tests;
