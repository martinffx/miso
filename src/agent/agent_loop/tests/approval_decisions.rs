use super::*;
use crate::agent::protocol::Decision;
use crate::agent::types::event::Rejection;

#[tokio::test]
async fn a_decision_while_the_response_streams_is_rejected_as_not_waiting() {
    let shell = Arc::new(HoldTool::new("shell").approval(shell_approval()));
    let (calls_tx, mut calls) = mpsc::unbounded_channel();
    let mut harness = LoopHarness::root(
        ChannelProvider(calls_tx),
        Arc::new(inert_provider()),
        vec![shell.clone() as Arc<dyn crate::tool::Tool>],
    );
    let (_call, shell_id) = open_stream_awaiting_shell_approval(&mut harness, &mut calls).await;

    // The response has not finished, so the gate cannot be decided yet.
    let reply = harness.request(Action::ToolApproval {
        tool_item_id: shell_id,
        decision: Decision::Approve { note: None },
    });
    assert_eq!(rejection_of(reply).await, Some(Rejection::NotWaiting));
    assert!(harness.view().observe().live().error().is_none());
}
