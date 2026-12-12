use super::*;
use crate::agent::projection::PromptTurn;
use crate::prompt::SystemContext;
use crate::provider::types::StopReason;
use futures::StreamExt;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const PREFIX: &str = "/client/v4/accounts/acct/ai/v1";

fn provider(server: &MockServer) -> CloudflareProvider {
    CloudflareProvider::with_base_url(
        SecretValue::from("cf-token"),
        &format!("{}{PREFIX}", server.uri()),
    )
    .unwrap()
}

fn projection() -> PromptProjection {
    PromptProjection::new(
        SystemContext::from_prompt_body(""),
        vec![PromptTurn::User {
            content: "hi".to_string(),
        }],
    )
}

fn scope() -> CallScope {
    CallScope {
        session_id: Uuid::nil(),
        workspace_root: std::path::PathBuf::from("/work"),
        env: crate::project::ClientEnv::default(),
        purpose: crate::provider::types::CallPurpose::Conversation,
    }
}

async fn collect(server: &MockServer, model: &str) -> Vec<ProviderEvent> {
    // `ProviderKind` has no Cloudflare variant yet, so any known prefix carries the model name;
    // routing reads only `model()`.
    let id = format!("openrouter/{model}").parse().unwrap();
    provider(server)
        .stream(&scope(), &projection(), &CallSettings::with_model(id))
        .await
        .collect()
        .await
}

const CHAT_OK: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\n\
                       data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n";
const RESPONSES_OK: &str = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n\
                            data: {\"type\":\"response.completed\",\"response\":{}}\n\n";

async fn mount(server: &MockServer, route: &str, response: ResponseTemplate) {
    Mock::given(method("POST"))
        .and(path(format!("{PREFIX}/{route}")))
        .and(header("authorization", "Bearer cf-token"))
        .respond_with(response)
        .expect(1)
        .mount(server)
        .await;
}

#[tokio::test]
async fn responses_model_posts_to_responses_with_bearer_and_no_gateway_header() {
    let server = MockServer::start().await;
    mount(
        &server,
        "responses",
        ResponseTemplate::new(200).set_body_string(RESPONSES_OK),
    )
    .await;

    let events = collect(&server, "openai/gpt-6-luna").await;

    assert_eq!(
        events.last(),
        Some(&ProviderEvent::Done {
            stop_reason: StopReason::EndTurn
        })
    );
    assert!(events.contains(&ProviderEvent::TextDelta("hi".into())));
    let requests = server.received_requests().await.unwrap();
    assert!(requests[0].headers.get("cf-aig-gateway-id").is_none());
}

#[tokio::test]
async fn other_and_unknown_models_post_to_chat_completions() {
    for model in ["moonshotai/kimi-k3", "someone/unknown-model"] {
        let server = MockServer::start().await;
        mount(
            &server,
            "chat/completions",
            ResponseTemplate::new(200).set_body_string(CHAT_OK),
        )
        .await;

        assert_eq!(
            collect(&server, model).await,
            vec![
                ProviderEvent::TextDelta("hello".into()),
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn
                },
            ],
            "{model}"
        );
        let requests = server.received_requests().await.unwrap();
        assert!(requests[0].headers.get("cf-aig-gateway-id").is_none());
    }
}

#[tokio::test]
async fn chat_body_carries_model_and_messages() {
    let server = MockServer::start().await;
    mount(
        &server,
        "chat/completions",
        ResponseTemplate::new(200).set_body_string(CHAT_OK),
    )
    .await;

    collect(&server, "moonshotai/kimi-k3").await;

    let body: serde_json::Value =
        serde_json::from_slice(&server.received_requests().await.unwrap()[0].body).unwrap();
    assert_eq!(body["model"], "moonshotai/kimi-k3");
    assert!(body["messages"].is_array());
}

#[tokio::test]
async fn responses_model_failures_become_error_events() {
    let server = MockServer::start().await;
    mount(&server, "responses", ResponseTemplate::new(500)).await;
    let events = collect(&server, "z-ai/glm-5.3").await;
    assert!(matches!(
        events.as_slice(),
        [ProviderEvent::Error(ProviderError::Api { .. })]
    ));

    let server = MockServer::start().await;
    mount(
        &server,
        "responses",
        ResponseTemplate::new(200).set_body_string(
            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n",
        ),
    )
    .await;
    let events = collect(&server, "z-ai/glm-5.3").await;
    assert!(matches!(events.last(), Some(ProviderEvent::Error(_))));
}

#[tokio::test]
async fn unauthorized_replies_gain_the_token_hint_on_both_endpoints() {
    for model in ["openai/gpt-6-luna", "moonshotai/kimi-k3"] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(401).set_body_string("nope"))
            .mount(&server)
            .await;

        let events = collect(&server, model).await;

        let [
            ProviderEvent::Error(ProviderError::Api {
                message,
                status_code: Some(401),
                ..
            }),
        ] = events.as_slice()
        else {
            panic!("{model}: expected one 401 Api error, got {events:?}");
        };
        assert!(message.contains(UNAUTHORIZED_HINT), "{model}: {message}");
        assert!(message.contains("Workers AI > Read"));
    }
}

#[tokio::test]
async fn server_errors_do_not_gain_the_token_hint() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
        .mount(&server)
        .await;

    let events = collect(&server, "moonshotai/kimi-k3").await;

    let [ProviderEvent::Error(ProviderError::Api { message, .. })] = events.as_slice() else {
        panic!("expected one Api error, got {events:?}");
    };
    assert!(!message.contains(UNAUTHORIZED_HINT));
}

#[test]
fn empty_token_is_a_credential_error() {
    for token in ["", "   "] {
        let err = CloudflareProvider::with_base_url(SecretValue::from(token), "https://x/v1")
            .unwrap_err();
        assert!(matches!(err, ProviderError::Credential(_)));
    }
}

#[test]
fn every_responses_model_is_in_the_catalog() {
    for model in RESPONSES_MODELS {
        assert!(
            crate::config::cloudflare::MODELS.contains(model),
            "{model} missing from the Cloudflare catalog"
        );
    }
}
