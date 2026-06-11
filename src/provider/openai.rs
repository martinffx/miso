use crate::agent::types::{
    CallSettings, Effort, Entry, EntryContent, EntryStatus, Role, UserMessage,
};
use crate::provider::trait_def::Provider;
use crate::provider::types::{ProviderError, ProviderEvent, StopReason};
use async_stream::stream;
use futures::{Stream, StreamExt};
use http::Extensions;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use reqwest::{Request, Response, StatusCode};
use reqwest_middleware::{ClientBuilder, ClientWithMiddleware, Middleware, Next};
use reqwest_tracing::TracingMiddleware;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::pin::Pin;

const OPENAI_API_BASE: &str = "https://api.openai.com/v1";
const OPENAI_CODEX_BASE: &str = "https://chatgpt.com/backend-api/codex";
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
const MAX_LOGGED_BODY_LEN: usize = 4096;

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
            tracing::warn!(
                http_method = %method,
                url = %url,
                status = %response.status(),
                safe_headers = ?collect_safe_headers(response.headers()),
                "provider response returned non-success status"
            );
        }

        result
    }
}

#[derive(Debug)]
pub struct OpenAiProvider {
    client: ClientWithMiddleware,
    backend: OpenAiBackend,
    auth_mode: OpenAiAuthMode,
}

impl OpenAiProvider {
    pub fn for_api_key(api_key: String) -> Result<Self, ProviderError> {
        Self::new(
            api_key,
            OpenAiBackend::PublicApi,
            OpenAiAuthMode::ApiKey,
            None,
        )
    }

    pub fn for_oauth(
        access_token: String,
        account_id: Option<String>,
    ) -> Result<Self, ProviderError> {
        Self::new(
            access_token,
            OpenAiBackend::ChatGptCodex,
            OpenAiAuthMode::OAuth,
            account_id,
        )
    }

    fn new(
        bearer_token: String,
        backend: OpenAiBackend,
        auth_mode: OpenAiAuthMode,
        account_id: Option<String>,
    ) -> Result<Self, ProviderError> {
        if bearer_token.trim().is_empty() {
            return Err(ProviderError::Credential(
                "OpenAI credentials must not be empty".to_string(),
            ));
        }

        let client = build_client(&bearer_token, account_id.as_deref())?;
        Ok(Self {
            client,
            backend,
            auth_mode,
        })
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct ResponsesRequest {
    model: String,
    input: Vec<ResponsesInputMessage>,
    stream: bool,
    store: bool,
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
) -> ResponsesRequest {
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
        self.buffer.extend_from_slice(chunk);
        let mut messages = Vec::new();

        while let Some((idx, delimiter_len)) = find_frame_boundary(&self.buffer) {
            let frame = self.buffer.drain(..idx).collect::<Vec<u8>>();
            self.buffer.drain(..delimiter_len);
            let frame = std::str::from_utf8(&frame).map_err(|err| {
                ProviderError::Parse(format!("invalid OpenAI Responses SSE frame: {err}"))
            })?;
            if let Some(message) = parse_sse_message(&frame) {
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

    if data_lines.is_empty() && event.is_none() {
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
            Ok(Some(ProviderEvent::Error(ProviderError::Api {
                message: format!("OpenAI Responses request incomplete: {reason}"),
                status_code: None,
                error_code: None,
            })))
        }
        _ => Ok(None),
    }
}

#[derive(Debug, Deserialize)]
struct OpenAiErrorEnvelope {
    error: OpenAiErrorBody,
}

#[derive(Debug, Deserialize)]
struct OpenAiErrorBody {
    #[serde(default)]
    message: String,
    #[serde(default)]
    code: Option<String>,
}

fn non_success_error(status: StatusCode, headers: &HeaderMap, body: &str) -> ProviderError {
    let parsed = serde_json::from_str::<OpenAiErrorEnvelope>(body).ok();
    let body_message = parsed.as_ref().and_then(|error| {
        let message = error.error.message.trim();
        (!message.is_empty()).then(|| message.to_string())
    });
    let error_code = parsed.as_ref().and_then(|error| error.error.code.clone());

    tracing::warn!(
        status = %status,
        safe_headers = ?collect_safe_headers(headers),
        body = %truncate_for_log(body),
        "OpenAI Responses request failed"
    );

    let message = match body_message {
        Some(body_message) => {
            format!("OpenAI Responses request failed: {status} {body_message}")
        }
        None => format!("OpenAI Responses request failed: {status}"),
    };

    ProviderError::Api {
        message,
        status_code: Some(status.as_u16()),
        error_code,
    }
}

fn truncate_for_log(body: &str) -> String {
    let mut truncated = body.chars().take(MAX_LOGGED_BODY_LEN).collect::<String>();
    if body.chars().count() > MAX_LOGGED_BODY_LEN {
        truncated.push_str("...[truncated]");
    }
    truncated
}

fn request_error(error: reqwest_middleware::Error) -> ProviderError {
    ProviderError::Network {
        message: error.to_string(),
        retryable: false,
    }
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
            Ok(Some(event)) => events.push(event),
            Ok(None) => {
                tracing::trace!(
                    event_type = message.event.as_deref().unwrap_or("message"),
                    data = %truncate_for_log(&message.data),
                    "ignoring OpenAI Responses event"
                );
            }
            Err(err) => {
                tracing::warn!(
                    event_type = message.event.as_deref().unwrap_or("message"),
                    data = %truncate_for_log(&message.data),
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
        log: &[Entry],
        settings: &CallSettings,
    ) -> impl std::future::Future<Output = Pin<Box<dyn Stream<Item = ProviderEvent> + Send>>> + Send
    {
        let request = build_request(log, &[], settings);
        let client = self.client.clone();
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

            let response = match client
                .post(backend.responses_url())
                .header(ACCEPT, "text/event-stream")
                .header(CONTENT_TYPE, "application/json")
                .json(&request)
                .send()
                .await
            {
                Ok(response) => response,
                Err(err) => {
                    return Box::pin(futures::stream::iter(vec![ProviderEvent::Error(
                        request_error(err),
                    )]))
                        as Pin<Box<dyn Stream<Item = ProviderEvent> + Send>>;
                }
            };

            if !response.status().is_success() {
                let status = response.status();
                let headers = response.headers().clone();
                let body = response.text().await.unwrap_or_default();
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
    use std::io;

    fn collect_stream_events(chunks: Vec<Result<Vec<u8>, io::Error>>) -> Vec<ProviderEvent> {
        let mut decoder = SseDecoder::default();
        let mut events = Vec::new();
        let mut saw_terminal = false;

        for chunk in chunks {
            match chunk {
                Ok(chunk) => match process_sse_messages(&mut decoder, &chunk) {
                    Ok(decoded) => {
                        for event in decoded {
                            if matches!(event, ProviderEvent::Done { .. }) {
                                saw_terminal = true;
                            }
                            events.push(event);
                        }
                    }
                    Err(err) => {
                        events.push(ProviderEvent::Error(err));
                        return events;
                    }
                },
                Err(err) => {
                    events.push(ProviderEvent::Error(ProviderError::Network {
                        message: err.to_string(),
                        retryable: false,
                    }));
                    return events;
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
        let request = build_request(&log, &[], &settings);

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
        let request = build_request(&[], &[], &settings);

        assert_eq!(
            request.reasoning,
            Some(ResponsesReasoning {
                effort: ResponsesReasoningEffort::High
            })
        );
    }

    #[test]
    fn empty_openai_credentials_fail_during_provider_construction() {
        let err = OpenAiProvider::for_api_key(String::new()).unwrap_err();

        assert_eq!(err.to_string(), "OpenAI credentials must not be empty");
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
    fn parse_sse_message_reads_event_and_data_lines() {
        let message =
            parse_sse_message("event: response\ndata: {\"type\":\"response.completed\"}\n")
                .unwrap();

        assert_eq!(message.event.as_deref(), Some("response"));
        assert_eq!(message.data, "{\"type\":\"response.completed\"}");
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
}
