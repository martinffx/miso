//! Reasoning from a provider reaches the Session through the summary path.
use super::harness::{ChannelProvider, LoopHarness};
use super::provider_switch_tests::{model, submit};
use super::*;
use crate::agent::types::{Item, TurnStatus};
use crate::provider::types::{ProviderEvent, ProviderReasoningItem, StopReason};

fn unused_provider() -> Arc<ChannelProvider> {
    let (tx, _rx) = mpsc::unbounded_channel();
    Arc::new(ChannelProvider(tx))
}

fn harness() -> (
    LoopHarness,
    mpsc::UnboundedReceiver<mpsc::UnboundedSender<ProviderEvent>>,
) {
    let (streams_tx, streams) = mpsc::unbounded_channel();
    let harness = LoopHarness::root_with_models(
        model("gateway/vendor/model"),
        ModelCatalog::empty(),
        ChannelProvider(streams_tx),
        unused_provider(),
    );
    (harness, streams)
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
async fn reasoning_summary_is_saved_and_tagged_with_its_provider() {
    let (mut harness, mut streams) = harness();
    submit(&harness, "hello");

    let writer = streams.recv().await.expect("a provider call starts");
    for event in [
        ProviderEvent::ReasoningStarted {
            provider_id: Some("rs_1".into()),
        },
        ProviderEvent::ReasoningSummaryDelta {
            provider_id: Some("rs_1".into()),
            delta: "weighing the options".into(),
        },
        ProviderEvent::ReasoningDone(ProviderReasoningItem {
            provider_id: Some("rs_1".into()),
            summaries: vec!["weighing the options".into()],
            content: Vec::new(),
            encrypted_content: None,
        }),
        ProviderEvent::TextDelta("first answer".into()),
        ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        },
    ] {
        writer.send(event).unwrap();
    }
    drop(writer);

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
