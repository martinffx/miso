use super::*;
use crate::agent::protocol::Decision;
use crate::provider::types::StopReason;

/// Drives a response whose tool calls overflow the per-turn limit, after `first` started.
fn overflow(call: &mpsc::UnboundedSender<ProviderEvent>) {
    let limit = crate::config::ToolLimits::default().calls_per_turn.get();
    for n in 0..limit {
        call.send(ProviderEvent::ToolCallStarted {
            item_id: format!("extra-{n}"),
            call_id: format!("extra-call-{n}"),
            name: "extra".into(),
        })
        .unwrap();
    }
    call.send(ProviderEvent::Done {
        stop_reason: StopReason::EndTurn,
    })
    .unwrap();
}

async fn assert_still_running(harness: &LoopHarness) {
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(!harness.view().observe().last_turn_interrupted());
}

#[tokio::test]
async fn an_overflowing_response_is_interrupted_once_its_running_tool_settles() {
    let hold = Arc::new(HoldTool::new("hold"));
    let (calls_tx, mut calls) = mpsc::unbounded_channel();
    let mut harness = LoopHarness::root(
        ChannelProvider(calls_tx),
        Arc::new(inert_provider()),
        vec![hold.clone() as Arc<dyn crate::tool::Tool>],
    );
    harness.send(Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "go".into(),
    });
    let call = calls.recv().await.unwrap();
    call.send(ProviderEvent::ToolCallStarted {
        item_id: "hold-item".into(),
        call_id: "hold-call".into(),
        name: "hold".into(),
    })
    .unwrap();
    call.send(ProviderEvent::ToolCallArgumentsDone {
        item_id: "hold-item".into(),
        arguments: "{}".into(),
    })
    .unwrap();
    hold.entered.notified().await;
    overflow(&call);

    assert_still_running(&harness).await;
    hold.release.notify_one();
    let session = harness
        .session_until(|session| session.last_turn_interrupted())
        .await;
    assert!(!session.has_open_tool_item());
}

#[tokio::test]
async fn an_overflowing_response_is_interrupted_once_its_waiting_call_is_decided() {
    let shell = Arc::new(HoldTool::new("shell").approval(shell_approval()));
    let (calls_tx, mut calls) = mpsc::unbounded_channel();
    let mut harness = LoopHarness::root(
        ChannelProvider(calls_tx),
        Arc::new(inert_provider()),
        vec![shell.clone() as Arc<dyn crate::tool::Tool>],
    );
    let (call, shell_id) = open_stream_awaiting_shell_approval(&mut harness, &mut calls).await;
    overflow(&call);

    assert_still_running(&harness).await;
    harness.send(Action::ToolApproval {
        tool_item_id: shell_id,
        decision: Decision::Deny { note: None },
    });
    let session = harness
        .session_until(|session| session.last_turn_interrupted())
        .await;
    assert!(!session.has_open_tool_item());
}
