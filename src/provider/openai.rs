use crate::agent::projection::PromptProjection;
#[cfg(test)]
use crate::agent::projection::PromptTurn;
use crate::agent::types::CallSettings;
use crate::auth::OAuthCredentials;
use crate::auth::SecretValue;
use crate::auth::openai_oauth;
#[cfg(test)]
use crate::prompt::SystemContext;
use crate::provider::http_errors;
use crate::provider::responses_client::{self, ResponsesBackendPolicy, ResponsesClient};
use crate::provider::trait_def::Provider;
use crate::provider::types::{CallScope, ProviderError, ProviderEvent};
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
/// Which models a ChatGPT login may use depends on its plan. `gpt-6-luna` works on Go, where the
/// larger models are refused (checked 2026-12-19).
const CHATGPT_MODEL_NOT_FOUND: &str =
    "Your ChatGPT login cannot use this model; pick another with /model, such as gpt-6-luna";
const CODEX_DEFAULT_INSTRUCTIONS: &str = "You are a helpful assistant.";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const READ_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_ERROR_BODY_BYTES: usize = http_errors::MAX_ERROR_BODY_BYTES;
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
    responses_client: ResponsesClient,
}

impl std::fmt::Debug for OpenAiProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OpenAiProvider")
            .field("backend", &self.backend)
            .field("auth_mode", &self.credentials.label())
            .finish_non_exhaustive()
    }
}

#[derive(Clone)]
enum OpenAiCredentials {
    ApiKey(ClientWithMiddleware),
    OAuth(Arc<Mutex<OAuthSession>>),
}

impl OpenAiCredentials {
    fn label(&self) -> &'static str {
        match self {
            Self::ApiKey(_) => "api_key",
            Self::OAuth(_) => "oauth",
        }
    }
}

/// The OAuth-only fields, bundled so they arrive already valid (parsed once by
/// `OAuthCredentials::try_new` in `auth.rs`).
struct OAuthProviderContext {
    credentials: OAuthCredentials,
    auth_path: PathBuf,
}

/// How `OpenAiProvider::new` authenticates: each variant carries exactly the
/// data that mode needs, so mismatched combinations cannot be constructed.
enum OpenAiAuthInput {
    ApiKey {
        api_key: SecretValue,
        no_redirects: bool,
    },
    OAuth(OAuthProviderContext),
}

struct OAuthSession {
    generation: u64,
    auth_path: PathBuf,
    credentials: OAuthCredentials,
    client: ClientWithMiddleware,
}

impl OpenAiProvider {
    pub fn for_api_key(api_key: SecretValue) -> Result<Self, ProviderError> {
        Self::build_api_key(api_key, OPENAI_API_RESPONSES_URL.into(), false)
    }

    /// API-key provider posting to `responses_url` instead of the public API address.
    #[cfg(test)]
    pub(crate) fn for_api_key_at(
        api_key: SecretValue,
        responses_url: impl Into<String>,
    ) -> Result<Self, ProviderError> {
        Self::build_api_key(api_key, responses_url.into(), false)
    }

    /// API-key provider for an `[openai] url` override: posts to `responses_url` and does not
    /// follow redirects.
    pub(crate) fn for_api_key_with_url_override(
        api_key: SecretValue,
        responses_url: impl Into<String>,
    ) -> Result<Self, ProviderError> {
        Self::build_api_key(api_key, responses_url.into(), true)
    }

    fn build_api_key(
        api_key: SecretValue,
        responses_url: String,
        no_redirects: bool,
    ) -> Result<Self, ProviderError> {
        Self::new(
            OpenAiAuthInput::ApiKey {
                api_key,
                no_redirects,
            },
            OpenAiBackend::PublicApi,
            responses_url,
        )
    }

    pub fn for_oauth(
        credentials: OAuthCredentials,
        auth_path: PathBuf,
    ) -> Result<Self, ProviderError> {
        Self::new(
            OpenAiAuthInput::OAuth(OAuthProviderContext {
                credentials,
                auth_path,
            }),
            OpenAiBackend::ChatGptCodex,
            OPENAI_CODEX_RESPONSES_URL.to_string(),
        )
    }

    fn new(
        auth: OpenAiAuthInput,
        backend: OpenAiBackend,
        responses_url: String,
    ) -> Result<Self, ProviderError> {
        let bearer_token = match &auth {
            OpenAiAuthInput::ApiKey { api_key, .. } => api_key,
            OpenAiAuthInput::OAuth(ctx) => &ctx.credentials.access,
        };
        if bearer_token.expose_secret().trim().is_empty() {
            return Err(ProviderError::Credential(
                "OpenAI credentials must not be empty".to_string(),
            ));
        }

        let credentials = match auth {
            OpenAiAuthInput::ApiKey {
                api_key,
                no_redirects,
            } => OpenAiCredentials::ApiKey(build_client(
                api_key.expose_secret(),
                None,
                no_redirects,
            )?),
            OpenAiAuthInput::OAuth(OAuthProviderContext {
                credentials,
                auth_path,
            }) => {
                let client = build_client(
                    credentials.access.expose_secret(),
                    Some(&credentials.account_id),
                    false,
                )?;
                OpenAiCredentials::OAuth(Arc::new(Mutex::new(OAuthSession {
                    generation: 0,
                    auth_path,
                    credentials,
                    client,
                })))
            }
        };

        Ok(Self {
            credentials,
            backend,
            responses_client: ResponsesClient::new(responses_policy_at(backend, responses_url)),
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
        if !self.credentials.needs_refresh(now_ms) {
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
            self.credentials.refresh.clone(),
            self.credentials.account_id.clone(),
            now_ms,
            refresh_tokens,
        )
        .await
        .map_err(|err| ProviderError::Credential(format!("OpenAI OAuth refresh failed: {err}")))?;

        self.client = build_client(
            refreshed.access.expose_secret(),
            Some(&refreshed.account_id),
            false,
        )?;
        self.credentials = refreshed;
        self.generation += 1;
        Ok(())
    }
}

fn build_client(
    bearer_token: &str,
    account_id: Option<&str>,
    no_redirects: bool,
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

    let mut builder = reqwest::Client::builder()
        .default_headers(headers)
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_TIMEOUT);
    if no_redirects {
        builder = builder.redirect(reqwest::redirect::Policy::none());
    }
    let http_client = builder.build().map_err(|err| {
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

#[cfg(test)]
fn responses_policy(backend: OpenAiBackend) -> ResponsesBackendPolicy {
    responses_policy_at(backend, OPENAI_API_RESPONSES_URL.to_string())
}

fn responses_policy_at(
    backend: OpenAiBackend,
    public_responses_url: String,
) -> ResponsesBackendPolicy {
    match backend {
        OpenAiBackend::PublicApi => ResponsesBackendPolicy {
            provider_label: "OpenAI".to_string(),
            backend_label: backend.label().to_string(),
            responses_url: public_responses_url,
            normalize_model,
            default_instructions: no_default_instructions,
            request_headers: public_api_request_headers,
            auto_reasoning_continuity: true,
            model_not_found: None,
        },
        OpenAiBackend::ChatGptCodex => ResponsesBackendPolicy {
            provider_label: "OpenAI".to_string(),
            backend_label: backend.label().to_string(),
            responses_url: OPENAI_CODEX_RESPONSES_URL.to_string(),
            normalize_model,
            default_instructions: codex_default_instructions,
            request_headers: codex_request_headers,
            auto_reasoning_continuity: true,
            model_not_found: Some(CHATGPT_MODEL_NOT_FOUND),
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
    responses_client::build_request(&projection, settings, &responses_policy(backend))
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
    responses_client::build_request(&projection, settings, &responses_policy(backend))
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
    responses_client::parse_response_event("OpenAI", data).map(|(event, _)| event)
}

#[cfg(test)]
fn non_success_error_for_backend(
    backend: OpenAiBackend,
    status: StatusCode,
    headers: &HeaderMap,
    body: &str,
) -> ProviderError {
    responses_client::non_success_error(&responses_policy(backend), status, headers, body)
}

#[cfg(test)]
fn non_success_error(status: StatusCode, headers: &HeaderMap, body: &str) -> ProviderError {
    non_success_error_for_backend(OpenAiBackend::PublicApi, status, headers, body)
}

async fn read_error_body_capped(response: Response, max_bytes: usize) -> String {
    http_errors::read_error_body_capped(response, max_bytes).await
}

#[cfg(test)]
fn stream_end_error_for_backend(backend: OpenAiBackend, decoder: &SseDecoder) -> ProviderError {
    responses_client::stream_end_error(&responses_policy(backend), decoder)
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
    responses_client::process_sse_messages(decoder, chunk, &responses_policy(backend))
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
        scope: &CallScope,
        projection: &PromptProjection,
        settings: &CallSettings,
    ) -> impl std::future::Future<Output = Pin<Box<dyn Stream<Item = ProviderEvent> + Send>>> + Send
    {
        let session_id = scope.session_id;
        let request = self.responses_client.build_request(projection, settings);
        let credentials = self.credentials.clone();
        let auth_mode = self.credentials.label();
        let responses_client = self.responses_client.clone();

        async move {
            let model = request.model.clone();
            tracing::info!(
                provider = "openai",
                endpoint = "responses",
                backend = responses_client.backend_label(),
                auth_mode,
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
