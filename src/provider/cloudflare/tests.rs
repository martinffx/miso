use super::*;
use crate::agent::projection::PromptTurn;
use crate::prompt::SystemContext;
use futures::StreamExt;
use uuid::Uuid;
use wiremock::matchers::method;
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
    let id = format!("cloudflare/{model}").parse().unwrap();
    provider(server)
        .stream(&scope(), &projection(), &CallSettings::with_model(id))
        .await
        .collect()
        .await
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
fn every_responses_model_is_in_the_catalog() {
    for model in RESPONSES_MODELS {
        assert!(
            crate::config::models_for_provider(crate::config::CLOUDFLARE_PROVIDER)
                .iter()
                .any(|id| id.model() == *model),
            "{model} missing from the Cloudflare catalog"
        );
    }
}
