use super::harness::RootOptions;
use super::*;
use crate::agent::protocol::Decision;
use crate::agent::types::TurnStatus;
use crate::provider::types::StopReason;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::Notify;

/// Like `ChannelProvider`, but every call after the first announces itself and then stays
/// starting until the test opens it.
struct SlowContinuationProvider {
    calls: mpsc::UnboundedSender<mpsc::UnboundedSender<ProviderEvent>>,
    started: AtomicBool,
    open: Arc<Notify>,
}

impl Provider for SlowContinuationProvider {
    async fn stream(
        &self,
        _: &crate::provider::types::CallScope,
        _: &crate::agent::projection::PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        let (tx, rx) = mpsc::unbounded_channel();
        let _ = self.calls.send(tx);
        if self.started.swap(true, Ordering::SeqCst) {
            self.open.notified().await;
        }
        Box::pin(futures::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|event| (event, rx))
        }))
    }
}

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

/// Drives a response whose tool calls overflow the per-turn limit, after `first` started.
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
        vec![hold.clone() as Arc<dyn crate::tool::Tool>],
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
        vec![shell.clone() as Arc<dyn crate::tool::Tool>],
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
async fn a_command_ending_while_the_next_call_starts_does_not_interrupt_the_turn() {
    let hold = Arc::new(HoldTool::new("hold"));
    let shell = Arc::new(HoldTool::new("shell"));
    let (calls_tx, mut calls) = mpsc::unbounded_channel();
    let open = Arc::new(Notify::new());
    let mut harness = LoopHarness::root_with_options(
        SlowContinuationProvider {
            calls: calls_tx,
            started: AtomicBool::new(false),
            open: open.clone(),
        },
        Arc::new(inert_provider()),
        vec![
            hold.clone() as Arc<dyn crate::tool::Tool>,
            shell.clone() as Arc<dyn crate::tool::Tool>,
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
    let continuation = tokio::time::timeout(Duration::from_secs(3), calls.recv())
        .await
        .expect("the continuation was requested")
        .unwrap();
    shell.release.notify_one();
    let session = harness
        .session_until(|session| {
            session
                .turns()
                .iter()
                .filter_map(|turn| turn.as_user())
                .flat_map(|user| user.tool_items().iter())
                .any(|tool| tool.status() == ToolItemStatus::Completed)
        })
        .await;
    assert!(!session.last_turn_interrupted());

    open.notify_one();
    continuation
        .send(ProviderEvent::TextDelta("done".into()))
        .unwrap();
    continuation
        .send(ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        })
        .unwrap();
    harness
        .session_until(|session| {
            session
                .turns()
                .iter()
                .filter_map(|turn| turn.as_assistant())
                .any(|turn| {
                    turn.status() == TurnStatus::Finalized && turn.response_text() == "done"
                })
        })
        .await;
    // The loop goes on: it now asks the model to answer the command.
    tokio::time::timeout(Duration::from_secs(3), calls.recv())
        .await
        .expect("the command's output is answered")
        .unwrap();
}
