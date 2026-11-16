use super::*;
use crate::agent::agent_loop::prompt_decisions::Ruling;
use crate::agent::protocol::Decision;
use crate::agent::protocol::DecisionRejection;
use crate::agent::types::ApprovalNote;

#[test]
fn a_denial_tells_the_model_the_users_note_when_there_is_one() {
    let note = ApprovalNote::parse("too risky").unwrap();
    assert_eq!(
        Ruling::denial_message(Some(&note)),
        "denied by user: too risky"
    );
    assert_eq!(Ruling::denial_message(None), "denied by user");
}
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
    harness.send(Command::ToolApproval {
        tool_item_id: shell_id,
        decision: Decision::Approve { note: None },
    });
    let session = harness
        .session_until(|session| rejection_of(session, session.id(), shell_id).is_some())
        .await;
    assert_eq!(
        rejection_of(&session, session.id(), shell_id),
        Some(DecisionRejection::NotWaiting)
    );
    assert!(session.live().error().is_none());
}

#[tokio::test]
async fn the_next_submission_prunes_prompt_failures_left_by_a_refused_decision() {
    let shell = Arc::new(HoldTool::new("shell").approval(shell_approval()));
    let (calls_tx, mut calls) = mpsc::unbounded_channel();
    let mut harness = LoopHarness::root(
        ChannelProvider(calls_tx),
        Arc::new(inert_provider()),
        vec![shell.clone() as Arc<dyn crate::tool::Tool>],
    );
    let (_call, shell_id) = open_stream_awaiting_shell_approval(&mut harness, &mut calls).await;
    harness.send(Command::ToolApproval {
        tool_item_id: shell_id,
        decision: Decision::Approve { note: None },
    });
    harness
        .session_until(|session| !session.live().prompt_failures().is_empty())
        .await;

    harness.send(Command::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "/help".into(),
    });
    let session = harness
        .session_until(|session| session.live().prompt_failures().is_empty())
        .await;
    assert!(session.live().error().is_none());
}
