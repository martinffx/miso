//! Reasoning from a provider reaches the Session through the summary path.
use super::harness::{ChannelProvider, LoopHarness};
use super::provider_switch_tests::{model, submit};
use super::*;
use miso_core::provider::types::{ProviderEvent, ProviderReasoningItem, StopReason};
use miso_core::types::{Item, TurnStatus};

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
    let (streams_tx, mut streams) = mpsc::unbounded_channel();
    let (unused_tx, _unused_rx) = mpsc::unbounded_channel();
    let mut harness = LoopHarness::root_on_model(
        model("gateway/vendor/model"),
        ChannelProvider(streams_tx),
        Arc::new(ChannelProvider(unused_tx)),
    );
    submit(&harness, "hello");

    let stream = streams.recv().await.expect("a provider call starts");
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
        stream.send(event).unwrap();
    }
    drop(stream);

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
            Item::External(_) | Item::Response(_) | Item::Tool(_) => None,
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
