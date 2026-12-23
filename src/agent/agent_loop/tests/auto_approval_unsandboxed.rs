//! Auto Approval reviews an Unsandboxed Request like any other call; an escalation reaches the
//! user.
use super::auto_approval::{
    AutoFixture, FixtureOptions, ScriptedCallProvider, gated_shell_request, ruling_action,
    send_done, within,
};
use super::harness::HoldTool;
use super::*;
use crate::agent::projection::PromptTurn;
use crate::agent::protocol::{Decision, Reply};
use crate::agent::types::{GateReview, ToolItemStatus};
use crate::provider::types::ProviderEvent;
use crate::tool::{ApprovalRequest, ApprovalSubject, Tool};
use serde_json::json;

fn unsandboxed_request(command: &str) -> ApprovalRequest {
    let mut request = gated_shell_request(command);
    let ApprovalSubject::Shell(shell) = &mut request.subject else {
        panic!("a shell request");
    };
    shell.justification = Some(Box::new("needs the network".to_owned().try_into().unwrap()));
    request
}

/// A fixture whose decision model gives `ruling`, and one response holding an Unsandboxed
/// Request.
async fn fixture_with_request(
    options: FixtureOptions,
    ruling: &str,
) -> (AutoFixture, Arc<ScriptedCallProvider>, Arc<HoldTool>) {
    let decisions = Arc::new(ScriptedCallProvider::scripted(vec![ruling_action(ruling)]));
    let shell = Arc::new(HoldTool::new("shell").approval(unsandboxed_request("cat Cargo.toml")));
    let mut fx = AutoFixture::start(
        options,
        Arc::clone(&decisions),
        vec![Arc::clone(&shell) as Arc<dyn Tool>],
    );
    fx.send(Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "go".into(),
    });
    let call = fx.next_main_call().await;
    call.send(ProviderEvent::ToolCallStarted {
        item_id: "fc1".into(),
        call_id: "call_fc1".into(),
        name: "shell".into(),
    })
    .unwrap();
    call.send(ProviderEvent::ToolCallArgumentsDone {
        item_id: "fc1".into(),
        arguments: json!({ "command": "cat Cargo.toml" }).to_string(),
    })
    .unwrap();
    send_done(&call);
    (fx, decisions, shell)
}

fn assert_the_reviewer_was_told(decisions: &ScriptedCallProvider) {
    let projections = decisions.projections();
    assert_eq!(projections.len(), 1);
    let [PromptTurn::User { content }] = projections[0].turns() else {
        panic!("one user turn");
    };
    assert!(content.contains("full machine access"), "{content}");
    assert!(content.contains("\"needs the network\""), "{content}");
}

/// The approved call runs, and the loop can end.
async fn finish(mut fx: AutoFixture, shell: &HoldTool) {
    within("the call entered its tool", shell.entered.notified()).await;
    shell.release.notify_one();
    let continuation = fx.next_main_call().await;
    send_done(&continuation);
    fx.shutdown().await;
}

#[tokio::test]
async fn auto_approval_reviews_an_unsandboxed_request() {
    let (mut fx, decisions, shell) =
        fixture_with_request(FixtureOptions::default(), r#"{"ruling":"approve"}"#).await;

    fx.session_until(|s| {
        provider_tool(s, "shell").is_some_and(|t| t.status() != ToolItemStatus::AwaitingApproval)
    })
    .await;
    assert_the_reviewer_was_told(&decisions);
    finish(fx, &shell).await;
}

#[tokio::test]
async fn turning_auto_approval_on_reviews_a_waiting_unsandboxed_request() {
    let (mut fx, decisions, shell) = fixture_with_request(
        FixtureOptions {
            initial_auto: false,
            saved_auto: false,
            ..FixtureOptions::default()
        },
        r#"{"ruling":"approve"}"#,
    )
    .await;
    fx.session_until(|s| s.awaiting_approvals().len() == 1)
        .await;

    let reply = fx.request(Action::SetAutoApproval(true));
    assert!(matches!(
        within("enable auto approval reply", reply).await.unwrap(),
        Reply::Accepted { .. }
    ));
    fx.session_until(|s| {
        provider_tool(s, "shell").is_some_and(|t| t.status() != ToolItemStatus::AwaitingApproval)
    })
    .await;
    assert_the_reviewer_was_told(&decisions);
    finish(fx, &shell).await;
}

#[tokio::test]
async fn an_escalated_unsandboxed_request_waits_for_the_user() {
    let (mut fx, _decisions, shell) = fixture_with_request(
        FixtureOptions::default(),
        r#"{"ruling":"escalate","reason":"unsure"}"#,
    )
    .await;
    let session = fx
        .session_until(|s| {
            provider_tool(s, "shell")
                .is_some_and(|t| matches!(t.review(), Some(GateReview::Escalated(_))))
        })
        .await;
    let call = provider_tool(&session, "shell").unwrap();
    assert_eq!(call.status(), ToolItemStatus::AwaitingApproval);

    let reply = fx.request(Action::ToolApproval {
        tool_item_id: call.id(),
        decision: Decision::Approve { note: None },
    });
    assert!(matches!(
        within("user decision reply", reply).await.unwrap(),
        Reply::Accepted { .. }
    ));
    finish(fx, &shell).await;
}
