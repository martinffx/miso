use crate::agent::projection::PromptProjection;
use crate::agent::types::CallSettings;
use crate::auth::SecretValue;
#[cfg(test)]
use crate::prompt::SystemContext;
use crate::provider::http_errors;
use crate::provider::responses_client::{ResponsesBackendPolicy, ResponsesClient, SseDecoder};
use crate::provider::trait_def::Provider;
use crate::provider::types::{
    CallScope, DecisionAnswers, DecisionRequest, ModelEndpoint, ProviderError, ProviderEvent,
};
use futures::{Stream, StreamExt};
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderValue};
use reqwest_middleware::{ClientBuilder, ClientWithMiddleware};
use reqwest_tracing::TracingMiddleware;
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::Mutex;
use std::time::Duration;
use uuid::Uuid;

mod decisions;

const OPENROUTER_BASE_URL: &str = "https://openrouter.ai";
const OPENROUTER_RESPONSES_URL: &str = "https://openrouter.ai/api/v1/responses";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const READ_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Debug)]
pub struct OpenRouterProvider {
    client: ClientWithMiddleware,
    responses_client: ResponsesClient,
    base_url: String,
    /// Endpoint family per model slug, filled by successful lookups only.
    endpoints: Mutex<HashMap<String, ModelEndpoint>>,
}

impl OpenRouterProvider {
    pub fn new(api_key: SecretValue) -> Result<Self, ProviderError> {
        if api_key.expose_secret().trim().is_empty() {
            return Err(ProviderError::Credential(
                "OpenRouter credentials must not be empty".to_string(),
            ));
        }

        Ok(Self {
            client: build_client(api_key.expose_secret())?,
            responses_client: responses_client(),
            base_url: OPENROUTER_BASE_URL.to_string(),
            endpoints: Mutex::new(HashMap::new()),
        })
    }

    #[cfg(test)]
    fn with_base_url(mut self, base_url: &str) -> Self {
        self.base_url = base_url.trim_end_matches('/').to_string();
        self
    }
}

fn build_client(_api_key: &str) -> Result<ClientWithMiddleware, ProviderError> {
    let mut headers = HeaderMap::new();
    let mut auth = HeaderValue::from_str(&format!("Bearer {_api_key}")).map_err(|err| {
        ProviderError::Credential(format!("invalid OpenRouter bearer token header: {err}"))
    })?;
    auth.set_sensitive(true);
    headers.insert(AUTHORIZATION, auth);

    let http_client = reqwest::Client::builder()
        .default_headers(headers)
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_TIMEOUT)
        .build()
        .map_err(|err| {
            ProviderError::Internal(format!("failed to build OpenRouter HTTP client: {err}"))
        })?;

    Ok(ClientBuilder::new(http_client)
        .with(TracingMiddleware::default())
        .build())
}

fn passthrough_model(model: &str) -> String {
    model.to_string()
}

fn no_default_instructions() -> Option<String> {
    None
}

fn no_request_headers(_session_id: Uuid) -> Result<HeaderMap, ProviderError> {
    Ok(HeaderMap::new())
}

fn responses_policy() -> ResponsesBackendPolicy {
    ResponsesBackendPolicy {
        provider_label: "OpenRouter",
        backend_label: "openrouter",
        responses_url: OPENROUTER_RESPONSES_URL.to_string(),
        normalize_model: passthrough_model,
        default_instructions: no_default_instructions,
        request_headers: no_request_headers,
        auto_reasoning_continuity: false,
        model_not_found: None,
    }
}

fn responses_client() -> ResponsesClient {
    ResponsesClient::new(responses_policy())
}

impl Provider for OpenRouterProvider {
    async fn stream(
        &self,
        scope: &CallScope,
        projection: &PromptProjection,
        settings: &CallSettings,
    ) -> Pin<Box<dyn Stream<Item = ProviderEvent> + Send>> {
        let session_id = scope.session_id;
        let client = self.client.clone();
        let responses_client = self.responses_client.clone();
        let request = responses_client.build_request(projection, settings);

        let model = request.model.clone();
        tracing::info!(
            provider = "openrouter",
            endpoint = "responses",
            backend = responses_client.backend_label(),
            model = %model,
            "starting OpenRouter Responses request"
        );

        let response = match responses_client
            .send_request(&client, session_id, &request)
            .await
        {
            Ok(response) => response,
            Err(err) => {
                return Box::pin(futures::stream::iter(vec![ProviderEvent::Error(err)]));
            }
        };

        if !response.status().is_success() {
            let status = response.status();
            let headers = response.headers().clone();
            let body =
                http_errors::read_error_body_capped(response, http_errors::MAX_ERROR_BODY_BYTES)
                    .await;
            return Box::pin(futures::stream::iter(vec![ProviderEvent::Error(
                responses_client.non_success_error(status, &headers, &body),
            )]));
        }

        Box::pin(async_stream::stream! {
            let mut decoder = SseDecoder::default();
            let mut bytes_stream = response.bytes_stream();

            while let Some(chunk) = bytes_stream.next().await {
                match chunk {
                    Ok(chunk) => match responses_client.process_sse_messages(&mut decoder, &chunk) {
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
                    },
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
        })
    }

    async fn model_endpoint(&self, model: &str) -> ModelEndpoint {
        self.lookup_endpoint(model).await
    }

    async fn decide(
        &self,
        model: &str,
        request: &DecisionRequest,
    ) -> Result<DecisionAnswers, ProviderError> {
        self.post_decision(model, request).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::projection::{PromptProjection, PromptTurn};
    use crate::provider::responses_client;
    use crate::provider::responses_client::ResponsesContentPart;
    use crate::provider::types::StopReason;

    #[test]
    fn file_reference_snapshots_serialize_through_openrouter_policy() {
        responses_client::assert_file_reference_serialization(&responses_policy());
    }

    fn input_message(
        item: &responses_client::ResponsesInputItem,
    ) -> &responses_client::ResponsesInputMessage {
        let responses_client::ResponsesInputItem::Message(message) = item else {
            panic!("expected message input item");
        };
        message
    }

    #[test]
    fn openrouter_provider_targets_openrouter_responses_url() {
        assert_eq!(responses_policy().responses_url, OPENROUTER_RESPONSES_URL);
    }

    #[test]
    fn openrouter_model_ids_pass_through_unchanged() {
        let client = responses_client();
        let projection = PromptProjection::new(SystemContext::from_prompt_body(""), Vec::new())
            .with_tool_definitions(
                crate::agent::projection::test_registry()
                    .definitions()
                    .cloned()
                    .collect(),
            );
        let request = client.build_request(
            &projection,
            &CallSettings {
                model: "openrouter/moonshotai/kimi-k2.6".parse().unwrap(),
                reasoning_effort: None,
            },
        );
        let prefixed_request = client.build_request(
            &projection,
            &CallSettings {
                model: "openrouter/openai/gpt-5.5".parse().unwrap(),
                reasoning_effort: None,
            },
        );

        assert_eq!(request.model, "moonshotai/kimi-k2.6");
        assert_eq!(prefixed_request.model, "openai/gpt-5.5");
    }

    #[test]
    fn openrouter_provider_fails_on_missing_credentials_before_first_request() {
        let err = OpenRouterProvider::new(SecretValue::from(String::new())).unwrap_err();

        assert_eq!(err.to_string(), "OpenRouter credentials must not be empty");
    }

    #[test]
    fn openrouter_request_builder_maps_prompt_turns() {
        let client = responses_client();
        let projection = PromptProjection::new(
            SystemContext::from_prompt_body("mode instructions"),
            vec![
                PromptTurn::User {
                    content: "hello".to_string(),
                },
                PromptTurn::Assistant {
                    content: "hi".to_string(),
                },
            ],
        );
        let request = client.build_request(&projection, &CallSettings::default());

        assert_eq!(request.input.len(), 3);
        assert_eq!(request.instructions, Some("mode instructions".to_string()));
        assert_eq!(
            input_message(&request.input[0]).content,
            vec![ResponsesContentPart::InputText {
                text: "hello".to_string(),
            }]
        );
        assert_eq!(
            input_message(&request.input[1]).content,
            vec![ResponsesContentPart::OutputText {
                text: "hi".to_string(),
            }]
        );
    }

    #[test]
    fn openrouter_stream_events_are_normalized() {
        let client = responses_client();
        let mut decoder = SseDecoder::default();
        let events = client
            .process_sse_messages(
                &mut decoder,
                b"data: {\"type\":\"response.content_part.delta\",\"delta\":{\"text\":\"hi\"}}\n\ndata: {\"type\":\"response.done\",\"response\":{\"id\":\"resp_1\",\"status\":\"completed\"}}\n\n",
            )
            .unwrap();

        assert_eq!(
            events,
            vec![
                ProviderEvent::TextDelta("hi".to_string()),
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]
        );
    }

    #[test]
    fn openrouter_done_incomplete_maps_to_length_stop() {
        let client = responses_client();
        let mut decoder = SseDecoder::default();
        let events = client
            .process_sse_messages(
                &mut decoder,
                b"data: {\"type\":\"response.done\",\"response\":{\"status\":\"incomplete\",\"incomplete_details\":{\"reason\":\"max_output_tokens\"}}}\n\ndata: [DONE]\n\n",
            )
            .unwrap();

        assert_eq!(
            events,
            vec![ProviderEvent::Done {
                stop_reason: StopReason::Length,
            }]
        );
    }

    #[test]
    fn openrouter_done_failed_surfaces_error_before_done_sentinel() {
        let client = responses_client();
        let mut decoder = SseDecoder::default();
        let events = client
            .process_sse_messages(
                &mut decoder,
                b"data: {\"type\":\"response.done\",\"response\":{\"status\":\"failed\",\"error\":{\"message\":\"denied\",\"code\":\"policy\"}}}\n\ndata: [DONE]\n\n",
            )
            .unwrap();

        assert_eq!(
            events,
            vec![ProviderEvent::Error(ProviderError::Api {
                message: "denied".to_string(),
                status_code: None,
                error_code: Some("policy".to_string()),
            })]
        );
    }
}
