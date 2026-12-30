use crate::auth::SecretValue;
use crate::responses_client::{ResponsesBackendPolicy, ResponsesClient};
use futures::Stream;
use miso_core::projection::PromptProjection;
#[cfg(test)]
use miso_core::prompt::SystemContext;
use miso_core::provider::trait_def::Provider;
use miso_core::provider::types::{
    CallPurpose, CallScope, DecisionAnswers, DecisionRequest, ModelEndpoint, ProviderError,
    ProviderEvent,
};
use miso_core::types::CallSettings;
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
        Self::build(api_key, OPENROUTER_RESPONSES_URL.to_string(), false)
    }

    /// A provider for a `[openrouter] url` override: model calls post to `responses_url` and the
    /// HTTP client does not follow redirects. Decisions and the model lookup keep OpenRouter's
    /// own address.
    pub fn with_url_override(
        api_key: SecretValue,
        responses_url: impl Into<String>,
    ) -> Result<Self, ProviderError> {
        Self::build(api_key, responses_url.into(), true)
    }

    fn build(
        api_key: SecretValue,
        responses_url: String,
        no_redirects: bool,
    ) -> Result<Self, ProviderError> {
        if api_key.expose_secret().trim().is_empty() {
            return Err(ProviderError::Credential(
                "OpenRouter credentials must not be empty".to_string(),
            ));
        }

        Ok(Self {
            client: build_client(api_key.expose_secret(), no_redirects)?,
            responses_client: responses_client_at(responses_url),
            base_url: OPENROUTER_BASE_URL.to_string(),
            endpoints: Mutex::new(HashMap::new()),
        })
    }

    #[cfg(test)]
    pub(crate) fn with_base_url(mut self, base_url: &str) -> Self {
        self.base_url = base_url.trim_end_matches('/').to_string();
        self
    }
}

fn build_client(_api_key: &str, no_redirects: bool) -> Result<ClientWithMiddleware, ProviderError> {
    let mut headers = HeaderMap::new();
    let mut auth = HeaderValue::from_str(&format!("Bearer {_api_key}")).map_err(|err| {
        ProviderError::Credential(format!("invalid OpenRouter bearer token header: {err}"))
    })?;
    auth.set_sensitive(true);
    headers.insert(AUTHORIZATION, auth);

    let mut builder = reqwest::Client::builder()
        .default_headers(headers)
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_TIMEOUT);
    if no_redirects {
        builder = builder.redirect(reqwest::redirect::Policy::none());
    }
    let http_client = builder.build().map_err(|err| {
        ProviderError::Internal(format!("failed to build OpenRouter HTTP client: {err}"))
    })?;

    Ok(ClientBuilder::new(http_client)
        .with(TracingMiddleware::default())
        .build())
}

/// Turns off the prompt compression OpenRouter applies by default to models with a small context,
/// which drops text from the middle. A review that does not fit must fail and go to the user, not
/// rule on what is left.
fn uncompressed() -> serde_json::Map<String, serde_json::Value> {
    serde_json::Map::from_iter([(
        "plugins".to_string(),
        serde_json::json!([{"id": "context-compression", "enabled": false}]),
    )])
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

#[cfg(test)]
fn responses_policy() -> ResponsesBackendPolicy {
    responses_policy_at(OPENROUTER_RESPONSES_URL.to_string())
}

fn responses_policy_at(responses_url: String) -> ResponsesBackendPolicy {
    ResponsesBackendPolicy {
        provider_label: "OpenRouter".to_string(),
        backend_label: "openrouter".to_string(),
        responses_url,
        normalize_model: passthrough_model,
        default_instructions: no_default_instructions,
        request_headers: no_request_headers,
        auto_reasoning_continuity: false,
        model_not_found: None,
    }
}

#[cfg(test)]
fn responses_client() -> ResponsesClient {
    ResponsesClient::new(responses_policy())
}

fn responses_client_at(responses_url: String) -> ResponsesClient {
    ResponsesClient::new(responses_policy_at(responses_url))
}

impl Provider for OpenRouterProvider {
    async fn stream(
        &self,
        scope: &CallScope,
        projection: &PromptProjection,
        settings: &CallSettings,
    ) -> Pin<Box<dyn Stream<Item = ProviderEvent> + Send>> {
        let client = match scope.purpose {
            CallPurpose::Conversation => self.responses_client.clone(),
            CallPurpose::Review => self
                .responses_client
                .clone()
                .with_extra_body(uncompressed()),
        };
        client
            .stream(&self.client, scope.session_id, projection, settings)
            .await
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
    use crate::responses_client;
    use crate::responses_client::{ResponsesContentPart, SseDecoder};
    use miso_core::projection::{PromptProjection, PromptTurn};
    use miso_core::provider::types::StopReason;

    /// The `plugins` a call for `purpose` sends.
    async fn sent_plugins(purpose: CallPurpose) -> Option<serde_json::Value> {
        use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        let provider =
            OpenRouterProvider::with_url_override(SecretValue::from("sk-test"), server.uri())
                .unwrap();
        let scope = CallScope {
            session_id: Uuid::nil(),
            workspace_root: "/work".into(),
            env: miso_core::project::ClientEnv::default(),
            purpose,
        };
        let prompt = PromptProjection::new(SystemContext::from_prompt_body(""), Vec::new());
        let _ = provider
            .stream(&scope, &prompt, &CallSettings::default())
            .await;
        let requests = server.received_requests().await.unwrap();
        let body: serde_json::Value = requests[0].body_json().unwrap();
        body.get("plugins").cloned()
    }

    #[tokio::test]
    async fn only_a_review_refuses_to_be_shortened() {
        assert_eq!(
            sent_plugins(CallPurpose::Review).await,
            Some(serde_json::json!([{"id": "context-compression", "enabled": false}]))
        );
        assert_eq!(sent_plugins(CallPurpose::Conversation).await, None);
    }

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

    #[tokio::test]
    async fn built_in_openrouter_without_override_follows_redirects() {
        use miso_core::provider::types::{Answer, ChoiceQuestion};
        use std::collections::BTreeMap;
        use wiremock::matchers::{method, path as wire_path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let origin = MockServer::start().await;
        let target = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "answers": {"ruling": {
                    "type": "choice",
                    "choice": "approve",
                    "probabilities": {"approve": 1.0}
                }}
            })))
            .expect(1)
            .mount(&target)
            .await;
        let target_uri = target.uri();
        Mock::given(method("POST"))
            .and(wire_path("/api/alpha/decisions"))
            .respond_with(ResponseTemplate::new(307).insert_header("location", target_uri.as_str()))
            .expect(1)
            .mount(&origin)
            .await;
        let provider = OpenRouterProvider::new(SecretValue::from("sk-test"))
            .unwrap()
            .with_base_url(&origin.uri());
        let request = DecisionRequest {
            state: "Command: ls".to_string(),
            questions: BTreeMap::from([(
                "ruling".to_string(),
                ChoiceQuestion {
                    instructions: "Decide.".to_string(),
                    criteria: BTreeMap::from([
                        ("approve".to_string(), "safe".to_string()),
                        ("deny".to_string(), "unsafe".to_string()),
                    ]),
                },
            )]),
        };

        let answers = provider
            .decide("typesafe/jev-1.14", &request)
            .await
            .unwrap();

        assert!(matches!(
            answers.get("ruling"),
            Some(Answer::Choice { choice, .. }) if choice == "approve"
        ));
        assert_eq!(target.received_requests().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn an_overridden_responses_url_keeps_openrouter_decisions_and_lookup_address() {
        use miso_core::provider::types::{Answer, ChoiceQuestion};
        use std::collections::BTreeMap;
        use wiremock::matchers::{method, path as wire_path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let override_server = MockServer::start().await;
        let openrouter = MockServer::start().await;
        Mock::given(method("GET"))
            .and(wire_path("/api/v1/model/typesafe/jev-1.14"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "architecture": {"output_modalities": ["decisions"]},
                "endpoints": ["/api/alpha/decisions"],
            })))
            .expect(1)
            .mount(&openrouter)
            .await;
        Mock::given(method("POST"))
            .and(wire_path("/api/alpha/decisions"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "answers": {"ruling": {
                    "type": "choice",
                    "choice": "approve",
                    "probabilities": {"approve": 1.0}
                }}
            })))
            .expect(1)
            .mount(&openrouter)
            .await;
        let provider = OpenRouterProvider::with_url_override(
            SecretValue::from("sk-test"),
            format!("{}/responses", override_server.uri()),
        )
        .unwrap()
        .with_base_url(&openrouter.uri());

        let endpoint = provider.model_endpoint("typesafe/jev-1.14").await;
        let request = DecisionRequest {
            state: "Command: ls".to_string(),
            questions: BTreeMap::from([(
                "ruling".to_string(),
                ChoiceQuestion {
                    instructions: "Decide.".to_string(),
                    criteria: BTreeMap::from([
                        ("approve".to_string(), "safe".to_string()),
                        ("deny".to_string(), "unsafe".to_string()),
                    ]),
                },
            )]),
        };
        let answers = provider
            .decide("typesafe/jev-1.14", &request)
            .await
            .unwrap();

        assert_eq!(endpoint, ModelEndpoint::Decisions);
        assert!(matches!(
            answers.get("ruling"),
            Some(Answer::Choice { choice, .. }) if choice == "approve"
        ));
        assert!(
            override_server
                .received_requests()
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(openrouter.received_requests().await.unwrap().len(), 2);
    }

    #[test]
    fn openrouter_model_ids_pass_through_unchanged() {
        let client = responses_client();
        let projection = PromptProjection::new(SystemContext::from_prompt_body(""), Vec::new())
            .with_tool_definitions(crate::test_tools());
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
                refusal: None,
            })]
        );
    }
}
