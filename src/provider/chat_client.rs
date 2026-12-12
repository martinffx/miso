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
use crate::provider::http_errors;
use crate::provider::types::{ProviderError, ProviderEvent};
use futures::{Stream, StreamExt};
use reqwest::header::{ACCEPT, CONTENT_TYPE};
use reqwest_middleware::ClientWithMiddleware;
use std::pin::Pin;
use uuid::Uuid;

pub(crate) use events::ChatStreamDecoder;
pub(crate) use request::build_request;

/// One Backend's Chat Completions URL plus the labels used in logs and error text.
// T9 constructs this from `CloudflareProvider`; until then only tests reach it.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Clone, Debug)]
pub(crate) struct ChatClient {
    provider_label: &'static str,
    backend_label: &'static str,
    url: String,
}

#[cfg_attr(not(test), allow(dead_code))] // T9, see above.
impl ChatClient {
    pub(crate) fn new(
        provider_label: &'static str,
        backend_label: &'static str,
        url: String,
    ) -> Self {
        Self {
            provider_label,
            backend_label,
            url,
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
        _session_id: Uuid,
        projection: &PromptProjection,
        settings: &CallSettings,
    ) -> Pin<Box<dyn Stream<Item = ProviderEvent> + Send>> {
        let request = build_request(projection, settings);

        tracing::info!(
            provider = self.provider_label.to_lowercase(),
            endpoint = "chat_completions",
            backend = self.backend_label,
            model = %settings.model.model(),
            "starting {} Chat Completions request",
            self.provider_label
        );

        let response = match client
            .post(&self.url)
            .header(ACCEPT, "text/event-stream")
            .header(CONTENT_TYPE, "application/json")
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
                    self.provider_label,
                    self.backend_label,
                    "Chat Completions",
                    status,
                    &headers,
                    &body,
                ),
            )]));
        }

        Box::pin(async_stream::stream! {
            let mut decoder = ChatStreamDecoder::default();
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
