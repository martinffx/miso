use crate::agent::projection::{PromptProjection, PromptTurn};
use crate::agent::types::CallSettings;
use crate::prompt::SystemContext;
use crate::provider::chat_client::ChatClient;
use crate::provider::types::{ProviderError, ProviderEvent, StopReason};
use futures::StreamExt;
use uuid::Uuid;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn projection() -> PromptProjection {
    PromptProjection::new(
        SystemContext::from_prompt_body(""),
        vec![PromptTurn::User {
            content: "hi".to_string(),
        }],
    )
}

async fn collect(server: &MockServer) -> Vec<ProviderEvent> {
    let client = ChatClient::new(
        "Cloudflare",
        "cloudflare",
        format!("{}/chat/completions", server.uri()),
    );
    let http = reqwest_middleware::ClientBuilder::new(reqwest::Client::new()).build();
    client
        .stream(&http, Uuid::nil(), &projection(), &CallSettings::default())
        .await
        .collect()
        .await
}

#[tokio::test]
async fn streams_text_then_done_over_http() {
    let server = MockServer::start().await;
    let body = "data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\n\
                data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n";
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .and(header("accept", "text/event-stream"))
        .respond_with(ResponseTemplate::new(200).set_body_string(body))
        .expect(1)
        .mount(&server)
        .await;

    assert_eq!(
        collect(&server).await,
        vec![
            ProviderEvent::TextDelta("hello".into()),
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn
            },
        ]
    );
}

#[tokio::test]
async fn non_success_reply_is_one_error_event() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(500).set_body_string("boom"))
        .mount(&server)
        .await;

    let events = collect(&server).await;
    assert_eq!(events.len(), 1);
    assert!(matches!(
        &events[0],
        ProviderEvent::Error(ProviderError::Api { .. } | ProviderError::Network { .. })
    ));
}
