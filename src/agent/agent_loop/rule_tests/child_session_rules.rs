use super::*;
use crate::agent::protocol::Decision;
use crate::agent::protocol::DecisionRejection;

// --- T16: "don't ask again" from a child's approval ---------------------------------------------

#[tokio::test]
async fn child_add_rules_persist_to_root_record_not_child() {
    let (mut harness, permissions, child) = root_with_running_child().await;

    // The unscoped add the UI sends when "don't ask again" is chosen on the child's approval.
    harness.send(Command::AddSessionShellRules(vec![rule("make *")]));
    harness.session_until(snapshot_with_rules(1)).await;

    assert!(permits(&permissions, &["make", "all"]));
    let root_record = harness.record(harness.id).await;
    assert_eq!(root_record.shell_rules().iter().count(), 1);
    harness.flush().await;
    let child_record = harness
        .store
        .read_child(harness.root, child)
        .unwrap()
        .session;
    assert!(
        child_record.shell_rules().is_empty(),
        "a delegated record never carries rules"
    );
    child_record.assert_round_trips_for_test();

    harness.send(Command::Shutdown);
    harness.run_ended().await.unwrap();
}

#[tokio::test]
async fn child_approval_still_routes_after_rules_added() {
    let (mut harness, _permissions, child) = root_with_running_child().await;
    harness.send(Command::AddSessionShellRules(vec![rule("make *")]));
    harness.session_until(snapshot_with_rules(1)).await;

    // The ordinary owner-scoped approval still reaches the child. This child has no paused
    // call, so it answers with its own error, which proves the command was delivered to it.
    let call = uuid::Uuid::new_v4();
    harness.send(Command::SessionCommand {
        session_id: child,
        command: Box::new(Command::ToolApproval {
            tool_item_id: call,
            decision: Decision::Approve { note: None },
        }),
    });
    harness
        .session_until(|session| {
            child_rejection_of(session, child, call) == Some(DecisionRejection::NotWaiting)
        })
        .await;

    harness.send(Command::Shutdown);
    harness.run_ended().await.unwrap();
}

#[tokio::test]
async fn a_decision_for_an_unknown_child_is_rejected_under_the_childs_session_id() {
    let (mut harness, _permissions, _child) = root_with_running_child().await;
    let unknown_child = uuid::Uuid::new_v4();
    let call = uuid::Uuid::new_v4();
    harness.send(Command::SessionCommand {
        session_id: unknown_child,
        command: Box::new(Command::ToolApproval {
            tool_item_id: call,
            decision: Decision::Deny { note: None },
        }),
    });
    let session = harness
        .session_until(|session| rejection_of(session, unknown_child, call).is_some())
        .await;
    assert_eq!(
        rejection_of(&session, unknown_child, call),
        Some(DecisionRejection::NotWaiting)
    );

    harness.send(Command::Shutdown);
    harness.run_ended().await.unwrap();
}
