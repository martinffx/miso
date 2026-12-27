//! A provider switch in the real root loop, between providers the factory builds.

use crate::agent::agent_loop::harness::turns::{inert_child, model, run_turn, switch_to};
use crate::agent::agent_loop::harness::{HoldTool, LoopHarness};
use crate::agent::fake_providers::FakeProviders;
use crate::agent::protocol::AgentError;
use crate::config::ProviderId;
use crate::tool::Tool;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

#[tokio::test]
async fn a_mid_session_switch_from_responses_to_a_configured_chat_profile_preserves_history_and_tool_calls()
 {
    use crate::auth::SecretValue;
    use crate::config::{Endpoint, ProviderDefinition};
    use crate::provider::factory::{ActiveProvider, build_provider_from_definition};
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let responses = MockServer::start().await;
    let chat = MockServer::start().await;
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    Mock::given(method("POST"))
        .respond_with(move |_request: &wiremock::Request| {
            let events = if counter.fetch_add(1, Ordering::SeqCst) == 0 {
                vec![
                    serde_json::json!({"type":"response.output_item.added","item":{
                        "type":"function_call","id":"call-1","call_id":"call-1","name":"echo"
                    }}),
                    serde_json::json!({"type":"response.output_item.done","item":{
                        "type":"function_call","id":"call-1","call_id":"call-1","name":"echo",
                        "arguments":"{}"
                    }}),
                    serde_json::json!({"type":"response.completed"}),
                ]
            } else {
                vec![
                    serde_json::json!({"type":"response.output_text.delta","delta":"done"}),
                    serde_json::json!({"type":"response.completed"}),
                ]
            };
            let body = events
                .into_iter()
                .map(|event| format!("data: {event}\n\n"))
                .collect::<String>();
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(body)
        })
        .mount(&responses)
        .await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(header("authorization", "Bearer chat-token"))
        .respond_with(
            ResponseTemplate::new(200)
                .insert_header("content-type", "text/event-stream")
                .set_body_string(
                    "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n\
                     data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                ),
        )
        .expect(1)
        .mount(&chat)
        .await;

    let responses_provider = Arc::new(
        build_provider_from_definition(
            &ProviderDefinition::configured(
                format!("{}/v1", responses.uri()),
                Endpoint::Responses,
                "RESP_TOKEN",
            ),
            SecretValue::from("resp-token"),
            "responses",
            "responses",
        )
        .unwrap(),
    );
    let chat_provider = Arc::new(
        build_provider_from_definition(
            &ProviderDefinition::configured(
                format!("{}/v1", chat.uri()),
                Endpoint::chat_completions(),
                "CHAT_TOKEN",
            ),
            SecretValue::from("chat-token"),
            "chat",
            "chat",
        )
        .unwrap(),
    );
    let switch = FakeProviders::<Arc<ActiveProvider>>::switch(
        {
            let chat = chat_provider.clone();
            move |provider: ProviderId| {
                let chat = chat.clone();
                Box::pin(async move {
                    if provider.as_str() == "chat" {
                        Ok(chat)
                    } else {
                        Err(AgentError::Other(format!("unexpected provider {provider}")))
                    }
                })
            }
        },
        Vec::new,
    );
    let hold = HoldTool::new("echo").output("echo-output");
    hold.release.notify_one();
    let mut harness = LoopHarness::root_with_switch(
        switch,
        responses_provider,
        inert_child(),
        vec![Arc::new(hold) as Arc<dyn Tool>],
    );
    run_turn(&mut harness, "hello").await;

    switch_to(&mut harness, model("chat/chat-model")).await;
    run_turn(&mut harness, "next").await;

    let requests = chat.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    let body: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap();
    let messages = serde_json::to_string(&body["messages"]).unwrap();
    assert!(messages.contains("hello"), "{messages}");
    assert!(messages.contains("echo"), "{messages}");
    assert!(messages.contains("echo-output"), "{messages}");
    assert!(messages.contains("next"), "{messages}");
}
