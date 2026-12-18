//! Reasoning from a Chat Completions provider reaches the Session through the summary path, and
//! the next Chat request carries none of it.
use super::harness::{ChannelProvider, LoopHarness};
use super::provider_switch_tests::{model, submit};
use super::*;
use crate::agent::projection::{PromptProjection, PromptTurn};
use crate::agent::types::{Item, TurnStatus};
use crate::provider::chat_client::ChatStreamDecoder;
use crate::provider::types::ProviderEvent;
use serde_json::json;
use std::pin::Pin;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

struct ChatCall {
    request: serde_json::Value,
    has_reasoning_turn: bool,
}

/// Scripts one reasoning answer followed by a plain one, building each Chat Completions request
/// from the projection the loop hands it.
struct ChatReasoningProvider {
    calls: Arc<Mutex<Vec<ChatCall>>>,
    next: AtomicUsize,
}

impl ChatReasoningProvider {
    fn new() -> (Self, Arc<Mutex<Vec<ChatCall>>>) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        (
            Self {
                calls: calls.clone(),
                next: AtomicUsize::new(0),
            },
            calls,
        )
    }
}

impl Provider for ChatReasoningProvider {
    async fn stream(
        &self,
        _: &crate::provider::types::CallScope,
        projection: &PromptProjection,
        settings: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        let request = serde_json::to_value(crate::provider::chat_client::build_request(
            projection, settings,
        ))
        .unwrap();
        let has_reasoning_turn = projection
            .turns()
            .iter()
            .any(|turn| matches!(turn, PromptTurn::Reasoning { .. }));
        self.calls.lock().unwrap().push(ChatCall {
            request,
            has_reasoning_turn,
        });
        let stream = if self.next.fetch_add(1, Ordering::SeqCst) == 0 {
            [
                delta(json!({"reasoning_content": "weighing the options"})),
                delta(json!({"content": "first answer"})),
                finish("stop"),
            ]
            .concat()
        } else {
            [delta(json!({"content": "second answer"})), finish("stop")].concat()
        };
        let mut decoder = ChatStreamDecoder::default();
        let mut events = decoder.push_bytes(stream.as_bytes());
        events.extend(decoder.finish());
        Box::pin(futures::stream::iter(events))
    }
}

fn delta(delta: serde_json::Value) -> String {
    chunk(delta, serde_json::Value::Null)
}

fn finish(reason: &str) -> String {
    chunk(json!({}), json!(reason))
}

fn chunk(delta: serde_json::Value, finish_reason: serde_json::Value) -> String {
    let chunk = json!({"choices": [{"index": 0, "delta": delta, "finish_reason": finish_reason}]});
    format!("data: {chunk}\n\n")
}

fn unused_provider() -> Arc<ChannelProvider> {
    let (tx, _rx) = mpsc::unbounded_channel();
    Arc::new(ChannelProvider(tx))
}

fn harness(provider: ChatReasoningProvider) -> LoopHarness {
    LoopHarness::root_with_models(
        model("gateway/vendor/model"),
        ModelCatalog::empty(),
        provider,
        unused_provider(),
    )
}

async fn wait_finalized(harness: &mut LoopHarness, turns: usize, response: &str) -> Session {
    harness
        .session_until(|session| {
            session.turns().len() == turns
                && session.turns().back().is_some_and(|turn| {
                    turn.as_assistant().is_some_and(|assistant| {
                        assistant.status() == TurnStatus::Finalized
                            && assistant.response_text() == response
                    })
                })
        })
        .await
}

#[tokio::test]
async fn chat_reasoning_summary_is_saved_and_tagged_with_its_provider() {
    let (provider, _calls) = ChatReasoningProvider::new();
    let mut harness = harness(provider);
    submit(&harness, "hello");
    let session = wait_finalized(&mut harness, 2, "first answer").await;

    let assistant = session
        .turns()
        .iter()
        .find_map(|turn| turn.as_assistant())
        .expect("assistant turn");
    let reasoning = assistant
        .items()
        .iter()
        .find_map(|item| match &**item {
            Item::Reasoning(reasoning) => Some(reasoning),
            Item::Response(_) | Item::Tool(_) => None,
        })
        .expect("the reasoning summary is saved");

    assert_eq!(reasoning.text(), "weighing the options");
    assert_eq!(
        reasoning
            .provider_profile()
            .map(|provider| provider.as_str()),
        Some("gateway")
    );
}

#[tokio::test]
async fn the_next_chat_request_carries_no_reasoning() {
    let (provider, calls) = ChatReasoningProvider::new();
    let mut harness = harness(provider);
    submit(&harness, "first");
    wait_finalized(&mut harness, 2, "first answer").await;
    submit(&harness, "second");
    wait_finalized(&mut harness, 4, "second answer").await;

    let calls = calls.lock().unwrap();
    assert_eq!(calls.len(), 2);
    let second = &calls[1];
    assert!(
        second.has_reasoning_turn,
        "the saved reasoning item is part of the projection"
    );
    assert!(
        !second.request.to_string().contains("weighing the options"),
        "the Chat request drops reasoning turns: {}",
        second.request
    );
}
