//! Chat Completions client. Endpoint-generic: nothing here is specific to one Backend.
//!
//! - [`request`]: builds the outbound `ChatRequest` from a `PromptProjection`.
//! - [`events`]: decodes the `chat.completion.chunk` SSE stream into `ProviderEvent`s.
//!
//! [`ChatClient`] posts the request and drives the decoder over the response body.

mod events;
mod request;

use crate::agent::projection::PromptProjection;
use crate::agent::types::CallSettings;
use crate::config::ProviderDefinition;
use crate::provider::http_errors;
use crate::provider::types::{ProviderError, ProviderEvent};
use futures::{Stream, StreamExt};
use reqwest::header::{ACCEPT, CONTENT_TYPE, HeaderName, HeaderValue};
use reqwest_middleware::ClientWithMiddleware;
use serde_json::{Map, Value};
use std::pin::Pin;
use uuid::Uuid;

pub(crate) use events::ChatStreamDecoder;
pub(crate) use request::{CHAT_OWNED_BODY_FIELDS, build_request};

/// The response field a Chat Completions provider carries reasoning text in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReasoningField {
    Reasoning,
    ReasoningContent,
}

impl std::str::FromStr for ReasoningField {
    type Err = String;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw {
            "reasoning" => Ok(Self::Reasoning),
            "reasoning_content" => Ok(Self::ReasoningContent),
            other => Err(format!(
                "expected \"reasoning\" or \"reasoning_content\", got '{other}'"
            )),
        }
    }
}

/// One Backend's Chat Completions URL plus the labels used in logs and error text.
#[derive(Clone, Debug)]
pub(crate) struct ChatClient {
    provider_label: String,
    backend_label: String,
    url: String,
    extra_headers: Vec<(HeaderName, HeaderValue)>,
    extra_body: Map<String, Value>,
    reasoning_field: Option<ReasoningField>,
    stream_usage: bool,
}

impl ChatClient {
    pub(crate) fn new(
        provider_label: &str,
        backend_label: &str,
        url: String,
        extra_headers: Vec<(HeaderName, HeaderValue)>,
        extra_body: Map<String, Value>,
        reasoning_field: Option<ReasoningField>,
        stream_usage: bool,
    ) -> Self {
        Self {
            provider_label: provider_label.to_string(),
            backend_label: backend_label.to_string(),
            url,
            extra_headers,
            extra_body,
            reasoning_field,
            stream_usage,
        }
    }

    /// Sends `projection` to the backend and returns its normalized stream.
    ///
    /// Send failures and non-2xx replies become a one-event stream of
    /// `ProviderEvent::Error`; a successful reply is decoded until `Done` or
    /// `Error`, and a body that ends first yields the decoder's end-of-stream error.
    pub(crate) async fn stream(
        &self,
        client: &ClientWithMiddleware,
        session_id: Uuid,
        projection: &PromptProjection,
        settings: &CallSettings,
    ) -> Pin<Box<dyn Stream<Item = ProviderEvent> + Send>> {
        let mut request = build_request(projection, settings);
        request.set_stream_usage(self.stream_usage);
        request.extra_body = self.extra_body.clone();
        let mut headers =
            ProviderDefinition::resolve_extra_headers(&self.extra_headers, session_id);
        // Miso's own headers are set after the extra headers and win over them.
        headers.insert(ACCEPT, HeaderValue::from_static("text/event-stream"));
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));

        tracing::info!(
            provider = self.provider_label.to_lowercase(),
            endpoint = "chat_completions",
            backend = self.backend_label.as_str(),
            model = %settings.model.model(),
            "starting {} Chat Completions request",
            self.provider_label.as_str()
        );

        let response = match client
            .post(&self.url)
            .headers(headers)
            .json(&request)
            .send()
            .await
        {
            Ok(response) => response,
            Err(err) => {
                return Box::pin(futures::stream::iter(vec![ProviderEvent::Error(
                    http_errors::request_error(err),
                )]));
            }
        };

        if !response.status().is_success() {
            let status = response.status();
            let headers = response.headers().clone();
            let body =
                http_errors::read_error_body_capped(response, http_errors::MAX_ERROR_BODY_BYTES)
                    .await;
            return Box::pin(futures::stream::iter(vec![ProviderEvent::Error(
                http_errors::non_success_error(
                    self.provider_label.as_str(),
                    self.backend_label.as_str(),
                    "Chat Completions",
                    None,
                    status,
                    &headers,
                    &body,
                ),
            )]));
        }

        let reasoning_field = self.reasoning_field;
        Box::pin(async_stream::stream! {
            let mut decoder = ChatStreamDecoder::new(reasoning_field);
            let mut bytes_stream = response.bytes_stream();

            while let Some(chunk) = bytes_stream.next().await {
                match chunk {
                    Ok(chunk) => {
                        for event in decoder.push_bytes(&chunk) {
                            let last = matches!(
                                event,
                                ProviderEvent::Done { .. } | ProviderEvent::Error(_)
                            );
                            yield event;
                            if last {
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

            if let Some(event) = decoder.finish() {
                yield event;
            }
        })
    }
}

#[cfg(test)]
mod tests;
