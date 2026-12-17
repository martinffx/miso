//! Auto Approval never reviews an Unsandboxed Request: it stays a plain Manual gate for the user.
use super::auto_approval::{
    AutoFixture, FixtureOptions, ScriptedCallProvider, gated_shell_request, ruling_action,
    send_done, within,
};
use super::harness::HoldTool;
use super::*;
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
    shell.offer.clear();
    shell.justification = Some(Box::new("needs the network".to_owned().try_into().unwrap()));
    request
}

/// A fixture with a decision model that approves every call it is asked about, and one response
/// holding an Unsandboxed Request (`shell`) and an ordinary gated call (`fetch`).
async fn fixture_with_both_calls(
    options: FixtureOptions,
) -> (AutoFixture, Arc<ScriptedCallProvider>, Arc<HoldTool>) {
    let decisions = Arc::new(ScriptedCallProvider::scripted(vec![ruling_action(
        r#"{"ruling":"approve"}"#,
    )]));
    let shell = HoldTool::new("shell").approval(unsandboxed_request("cat Cargo.toml"));
    let fetch = Arc::new(HoldTool::new("fetch").approval(gated_shell_request("cargo test")));
    let mut fx = AutoFixture::start(
        options,
        Arc::clone(&decisions),
        vec![
            Arc::new(shell) as Arc<dyn Tool>,
            Arc::clone(&fetch) as Arc<dyn Tool>,
        ],
    );
    fx.send(Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "go".into(),
    });
    let call = fx.next_main_call().await;
    for (item, name, command) in [
        ("fc1", "shell", "cat Cargo.toml"),
        ("fc2", "fetch", "cargo test"),
    ] {
        call.send(ProviderEvent::ToolCallStarted {
            item_id: item.into(),
            call_id: format!("call_{item}"),
            name: name.into(),
        })
        .unwrap();
        call.send(ProviderEvent::ToolCallArgumentsDone {
            item_id: item.into(),
            arguments: json!({ "command": command }).to_string(),
        })
        .unwrap();
    }
    send_done(&call);
    (fx, decisions, fetch)
}

fn assert_only_the_ordinary_call_was_reviewed(session: &Session, decisions: &ScriptedCallProvider) {
    let unsandboxed = provider_tool(session, "shell").unwrap();
    assert_eq!(unsandboxed.status(), ToolItemStatus::AwaitingApproval);
    assert_eq!(unsandboxed.review(), Some(&GateReview::Manual));
    assert_ne!(
        provider_tool(session, "fetch").unwrap().status(),
        ToolItemStatus::AwaitingApproval
    );
    assert_eq!(decisions.projections().len(), 1);
}

#[tokio::test]
async fn auto_approval_reviews_the_ordinary_call_and_never_the_unsandboxed_request() {
    let (mut fx, decisions, fetch) = fixture_with_both_calls(FixtureOptions::default()).await;

    // The ordinary call is reviewed and approved in the same pass that could have reviewed both.
    let session = fx
        .session_until(|s| {
            provider_tool(s, "fetch")
                .is_some_and(|t| t.status() != ToolItemStatus::AwaitingApproval)
        })
        .await;
    assert_only_the_ordinary_call_was_reviewed(&session, &decisions);
    finish(fx, &session, &fetch).await;
}

#[tokio::test]
async fn turning_auto_approval_on_never_reviews_a_waiting_unsandboxed_request() {
    let (mut fx, decisions, fetch) = fixture_with_both_calls(FixtureOptions {
        initial_auto: false,
        saved_auto: false,
        ..FixtureOptions::default()
    })
    .await;
    fx.session_until(|s| s.awaiting_approvals().len() == 2)
        .await;

    let reply = fx.request(Action::SetAutoApproval(true));
    assert!(matches!(
        within("enable auto approval reply", reply).await.unwrap(),
        Reply::Accepted { .. }
    ));
    let session = fx
        .session_until(|s| {
            provider_tool(s, "fetch")
                .is_some_and(|t| t.status() != ToolItemStatus::AwaitingApproval)
        })
        .await;
    assert_only_the_ordinary_call_was_reviewed(&session, &decisions);
    finish(fx, &session, &fetch).await;
}

/// The user denies the Unsandboxed Request and the ordinary call completes, so the loop can end.
async fn finish(mut fx: AutoFixture, session: &Session, fetch: &HoldTool) {
    let id = provider_tool(session, "shell").unwrap().id();
    let reply = fx.request(Action::ToolApproval {
        tool_item_id: id,
        decision: Decision::Deny { note: None },
    });
    assert!(matches!(
        within("user decision reply", reply).await.unwrap(),
        Reply::Accepted { .. }
    ));
    within("ordinary call entered its tool", fetch.entered.notified()).await;
    fetch.release.notify_one();
    let continuation = fx.next_main_call().await;
    send_done(&continuation);
    fx.shutdown().await;
}
