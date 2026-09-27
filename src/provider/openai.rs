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
mod tests {
    use super::*;
    use crate::agent::projection::PromptTurn;
    use crate::agent::types::Effort;
    use crate::provider::types::StopReason;
    use base64::Engine;
    use std::io;

    #[test]
    fn file_reference_snapshots_serialize_through_both_openai_policies() {
        for backend in [OpenAiBackend::PublicApi, OpenAiBackend::ChatGptCodex] {
            responses_client::assert_file_reference_serialization(responses_policy(backend));
        }
    }

    fn secret(value: &str) -> SecretValue {
        SecretValue::from(value)
    }

    fn input_message(
        item: &responses_client::ResponsesInputItem,
    ) -> &responses_client::ResponsesInputMessage {
        let responses_client::ResponsesInputItem::Message(message) = item else {
            panic!("expected message input item");
        };
        message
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
    fn provider_build_request_maps_prompt_turns() {
        let prompt = vec![
            PromptTurn::User {
                content: "hello".to_string(),
            },
            PromptTurn::Assistant {
                content: "hi".to_string(),
            },
        ];
        let settings = CallSettings::default();
        let request = build_request(&prompt, &settings, OpenAiBackend::PublicApi);

        assert_eq!(request.input.len(), 3);
        assert_eq!(request.model, "gpt-4o-mini");
        assert!(request.stream);
        assert!(!request.store);
        assert_eq!(
            input_message(&request.input[0]).content,
            vec![responses_client::ResponsesContentPart::InputText {
                text: "hello".to_string()
            }]
        );
        assert_eq!(
            input_message(&request.input[1]).content,
            vec![responses_client::ResponsesContentPart::OutputText {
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
        let request = build_request(&[], &settings, OpenAiBackend::PublicApi);

        assert_eq!(
            request.reasoning,
            Some(responses_client::ResponsesReasoning {
                effort: Some(responses_client::ResponsesReasoningEffort::High),
                summary: Some("auto")
            })
        );
        assert_eq!(request.include, vec!["reasoning.encrypted_content"]);
    }

    #[test]
    fn empty_openai_credentials_fail_during_provider_construction() {
        let err = OpenAiProvider::for_api_key(SecretValue::from(String::new())).unwrap_err();

        assert_eq!(err.to_string(), "OpenAI credentials must not be empty");
    }

    #[tokio::test]
    async fn stale_unauthorized_streams_reuse_new_credentials_and_retry_only_once() {
        use wiremock::{Mock, MockServer, ResponseTemplate, matchers::header};
        for retry_status in [200, 401] {
            let server = MockServer::start().await;
            let (started, mut requests) = tokio::sync::mpsc::unbounded_channel();
            Mock::given(header("authorization", "Bearer access"))
                .respond_with(move |_: &wiremock::Request| {
                    started.send(()).unwrap();
                    ResponseTemplate::new(401).set_delay(Duration::from_millis(200))
                })
                .expect(2)
                .mount(&server)
                .await;
            Mock::given(header("authorization", "Bearer new"))
                .respond_with(
                    ResponseTemplate::new(retry_status).set_body_string(
                        "data: {\"type\":\"response.completed\",\"response\":{}}\n\n",
                    ),
                )
                .expect(2)
                .mount(&server)
                .await;
            let dir = tempfile::tempdir().unwrap();
            let mut provider = OpenAiProvider::for_oauth(
                secret("access"),
                secret("refresh"),
                u64::MAX,
                "acct".into(),
                dir.path().join("auth.json"),
            )
            .unwrap();
            let mut policy = responses_policy(OpenAiBackend::ChatGptCodex);
            policy.responses_url = Box::leak(server.uri().into_boxed_str());
            provider.responses_client = ResponsesClient::new(policy);
            let OpenAiCredentials::OAuth(session) = &provider.credentials else {
                panic!("expected OAuth")
            };
            let projection = PromptProjection::new(SystemContext::from_prompt_body(""), vec![]);
            let settings = CallSettings::default();
            let refresh = async {
                // Both HTTP requests must progress before either receives a response.
                requests.recv().await.unwrap();
                requests.recv().await.unwrap();
                let mut state = session.lock().await;
                state
                    .refresh_with_tokens(openai_oauth::current_time_ms().unwrap(), |_| async {
                        Ok(openai_oauth::RefreshTokenResponse {
                            access_token: "new".into(),
                            refresh_token: Some("rotated".into()),
                            expires_in: Some(3600),
                            id_token: None,
                        })
                    })
                    .await
                    .unwrap();
            };
            let (mut first, mut second, ()) = tokio::time::timeout(Duration::from_secs(5), async {
                tokio::join!(
                    provider.stream(Uuid::new_v4(), &projection, &settings),
                    provider.stream(Uuid::new_v4(), &projection, &settings),
                    refresh
                )
            })
            .await
            .expect("provider calls must remain concurrent");
            assert!(
                session.try_lock().is_ok(),
                "returned streams must not hold the refresh mutex"
            );
            for events in [&mut first, &mut second] {
                if retry_status == 200 {
                    assert!(matches!(
                        events.next().await,
                        Some(ProviderEvent::Done { .. })
                    ));
                } else {
                    assert!(matches!(
                        events.next().await,
                        Some(ProviderEvent::Error(ProviderError::Api {
                            status_code: Some(401),
                            ..
                        }))
                    ));
                }
                assert!(events.next().await.is_none());
            }
            assert_eq!(session.lock().await.generation, 1);
            server.verify().await;
        }
    }

    #[tokio::test]
    async fn concurrent_unauthorized_requests_refresh_each_generation_only_once() {
        let dir = tempfile::tempdir().unwrap();
        let provider = OpenAiProvider::for_oauth(
            secret("access"),
            secret("refresh"),
            u64::MAX,
            "acct".into(),
            dir.path().join("auth.json"),
        )
        .unwrap();
        let OpenAiCredentials::OAuth(session) = provider.credentials else {
            panic!("expected OAuth")
        };
        let refreshes = std::sync::atomic::AtomicUsize::new(0);
        let retry = || async {
            session
                .lock()
                .await
                .refresh_if_current_with(0, 1_000, |_| async {
                    refreshes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    tokio::task::yield_now().await;
                    Ok(openai_oauth::RefreshTokenResponse {
                        access_token: "new".into(),
                        refresh_token: Some("rotated".into()),
                        expires_in: Some(3600),
                        id_token: None,
                    })
                })
                .await
                .unwrap();
        };
        tokio::join!(retry(), retry(), retry());
        assert_eq!(refreshes.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(session.lock().await.generation, 1);
    }

    #[tokio::test]
    async fn oauth_session_refresh_updates_credentials_before_requests() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("auth.json");
        let initial_client = build_client("old-access", Some("acct-1")).unwrap();
        let mut session = OAuthSession {
            generation: 0,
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
            generation: 0,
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
            OPENAI_API_RESPONSES_URL,
            "https://api.openai.com/v1/responses"
        );
    }

    #[test]
    fn openai_oauth_targets_codex_responses_url() {
        assert_eq!(
            OPENAI_CODEX_RESPONSES_URL,
            "https://chatgpt.com/backend-api/codex/responses"
        );
    }

    #[test]
    fn codex_requests_include_default_instructions_before_system_context() {
        let request = build_request_with_system_context(
            "mode instructions",
            &[],
            &CallSettings::default(),
            OpenAiBackend::ChatGptCodex,
        );

        assert_eq!(
            request.instructions,
            Some(format!("{CODEX_DEFAULT_INSTRUCTIONS}\n\nmode instructions"))
        );
    }

    #[test]
    fn public_api_requests_use_system_context_as_instructions() {
        let request = build_request_with_system_context(
            "mode instructions",
            &[],
            &CallSettings::default(),
            OpenAiBackend::PublicApi,
        );

        assert_eq!(request.instructions, Some("mode instructions".to_string()));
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
            .push(&vec![b'x'; responses_client::MAX_SSE_BUFFER_BYTES + 1])
            .unwrap_err();

        assert_eq!(
            err,
            ProviderError::Parse(format!(
                "OpenAI Responses SSE frame exceeded {} byte buffer limit",
                responses_client::MAX_SSE_BUFFER_BYTES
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
                message:
                    "OpenAI Responses request failed: 429 Too Many Requests [too_many_requests]"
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
                message: "OpenAI Responses request failed: 400 Bad Request [bad_request]"
                    .to_string(),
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
                message: "OpenAI Responses request failed: 400 Bad Request".to_string(),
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
