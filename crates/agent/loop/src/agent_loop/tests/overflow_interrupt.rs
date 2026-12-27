use super::harness::RootOptions;
use super::*;
use miso_core::protocol::Decision;
use miso_core::provider::types::StopReason;
use miso_core::types::TurnStatus;
use std::time::Duration;

/// A small limit, so a response overflows it at once.
const CALLS_PER_TURN: usize = 4;

fn few_calls() -> RootOptions {
    RootOptions {
        limits: ToolLimits {
            calls_per_turn: std::num::NonZeroUsize::new(CALLS_PER_TURN).unwrap(),
            ..ToolLimits::default()
        },
        ..RootOptions::default()
    }
}

/// Starts `CALLS_PER_TURN` more tool calls and ends the response, which overflows the per-turn
/// limit because the caller has already started one.
fn overflow(call: &mpsc::UnboundedSender<ProviderEvent>) {
    for n in 0..CALLS_PER_TURN {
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

/// Waits for the response to end: a decision sent while it is still streaming is refused.
async fn assert_still_running(harness: &mut LoopHarness) {
    let session = harness
        .session_until(|session| {
            let turn = session
                .turns()
                .iter()
                .rev()
                .find_map(|turn| turn.as_assistant());
            turn.is_some_and(|turn| turn.status() == TurnStatus::AwaitingToolResponse)
        })
        .await;
    assert!(!session.last_turn_interrupted());
}

#[tokio::test]
async fn an_overflowing_response_is_interrupted_once_its_running_tool_settles() {
    let hold = Arc::new(HoldTool::new("hold"));
    let (calls_tx, mut calls) = mpsc::unbounded_channel();
    let mut harness = LoopHarness::root_with_options(
        ChannelProvider(calls_tx),
        Arc::new(inert_provider()),
        vec![hold.clone() as Arc<dyn miso_core::tool::Tool>],
        few_calls(),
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

    assert_still_running(&mut harness).await;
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
    let mut harness = LoopHarness::root_with_options(
        ChannelProvider(calls_tx),
        Arc::new(inert_provider()),
        vec![shell.clone() as Arc<dyn miso_core::tool::Tool>],
        few_calls(),
    );
    let (call, shell_id) = open_stream_awaiting_shell_approval(&mut harness, &mut calls).await;
    overflow(&call);

    assert_still_running(&mut harness).await;
    harness.send(Action::ToolApproval {
        tool_item_id: shell_id,
        decision: Decision::Deny { note: None },
    });
    let session = harness
        .session_until(|session| session.last_turn_interrupted())
        .await;
    assert!(!session.has_open_tool_item());
}

#[tokio::test]
async fn an_overflowing_response_is_interrupted_while_a_command_still_runs() {
    let hold = Arc::new(HoldTool::new("hold"));
    let shell = Arc::new(HoldTool::new("shell"));
    let (calls_tx, mut calls) = mpsc::unbounded_channel();
    let mut harness = LoopHarness::root_with_options(
        ChannelProvider(calls_tx),
        Arc::new(inert_provider()),
        vec![
            hold.clone() as Arc<dyn miso_core::tool::Tool>,
            shell.clone() as Arc<dyn miso_core::tool::Tool>,
        ],
        few_calls(),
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
    assert_still_running(&mut harness).await;

    harness.send(Action::SubmitShell {
        submission_id: uuid::Uuid::new_v4(),
        command: "sleep".into(),
    });
    shell.entered.notified().await;
    hold.release.notify_one();

    harness
        .session_until(|session| session.last_turn_interrupted())
        .await;
    assert!(calls.try_recv().is_err(), "the turn made no further call");

    // The command goes on, and its output is answered.
    shell.release.notify_one();
    tokio::time::timeout(Duration::from_secs(3), calls.recv())
        .await
        .expect("the command's output is answered")
        .unwrap();
}
