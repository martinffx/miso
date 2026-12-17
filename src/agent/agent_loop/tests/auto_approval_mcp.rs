//! Auto Approval rules on a waiting MCP call as it does on a Shell Call.
use super::auto_approval::{
    AutoFixture, FixtureOptions, ScriptedCallProvider, ruling_action, send_done, within,
};
use super::harness::HoldTool;
use super::*;
use crate::agent::types::{GateReview, ReviewReason, ToolItemStatus};
use crate::provider::types::ProviderEvent;
use crate::tool::{ApprovalRequest, ApprovalSubject, McpApproval, Tool};
use serde_json::{Value, json};

const TOOL: &str = "mcp__docs__search";

fn arguments() -> Value {
    // Longer than the bound on the other text a review carries.
    json!({ "query": "q".repeat(crate::agent::auto_approval::MAX_TEXT_CHARS * 2) })
}

fn mcp_request() -> ApprovalRequest {
    ApprovalRequest {
        title: "docs/search".into(),
        details: json!({}),
        subject: ApprovalSubject::Mcp(Box::new(McpApproval {
            server: "docs".to_owned().try_into().unwrap(),
            tool: "search".into(),
            arguments: arguments(),
        })),
    }
}

/// A fixture whose decision model answers `ruling`, and the held MCP tool it will rule on.
fn fixture(ruling: &str) -> (AutoFixture, Arc<ScriptedCallProvider>, Arc<HoldTool>) {
    let decisions = Arc::new(ScriptedCallProvider::scripted(vec![ruling_action(ruling)]));
    let hold = Arc::new(HoldTool::new(TOOL).approval(mcp_request()));
    let fx = AutoFixture::start(
        FixtureOptions::default(),
        Arc::clone(&decisions),
        vec![Arc::clone(&hold) as Arc<dyn Tool>],
    );
    (fx, decisions, hold)
}

/// The model asks for the MCP call in a response that has not ended yet.
async fn call_the_tool(fx: &mut AutoFixture) -> tokio::sync::mpsc::UnboundedSender<ProviderEvent> {
    fx.send(Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "look it up".into(),
    });
    let call = fx.next_main_call().await;
    call.send(ProviderEvent::ToolCallStarted {
        item_id: "fc1".into(),
        call_id: "call_fc1".into(),
        name: TOOL.into(),
    })
    .unwrap();
    call.send(ProviderEvent::ToolCallArgumentsDone {
        item_id: "fc1".into(),
        arguments: arguments().to_string(),
    })
    .unwrap();
    send_done(&call);
    call
}

#[tokio::test]
async fn approve_runs_the_mcp_call_and_the_reviewer_saw_every_argument() {
    let (mut fx, decisions, hold) = fixture(r#"{"ruling":"approve"}"#);

    call_the_tool(&mut fx).await;
    within("approved call entered its tool", hold.entered.notified()).await;
    hold.release.notify_one();
    send_done(&fx.next_main_call().await);
    let done = fx
        .session_until(|s| {
            provider_tool(s, TOOL).is_some_and(|t| t.status() == ToolItemStatus::Completed)
        })
        .await;

    let recorded = fx.record(done.id()).await;
    let logged = serde_json::to_string(provider_tool(&recorded, TOOL).unwrap()).unwrap();
    assert!(logged.contains("\"Model\""), "{logged}");
    let reviews = decisions.projections();
    assert_eq!(reviews.len(), 1);
    let sent = format!("{:?}", reviews[0].turns());
    assert!(sent.contains(&"q".repeat(crate::agent::auto_approval::MAX_TEXT_CHARS * 2)));
    fx.shutdown().await;
}

#[tokio::test]
async fn deny_settles_the_mcp_call_and_the_model_reads_the_reason() {
    let (mut fx, _decisions, hold) = fixture(r#"{"ruling":"deny","reason":"writes to prod"}"#);

    call_the_tool(&mut fx).await;
    send_done(&fx.next_main_call().await);
    let denied = fx
        .session_until(|s| {
            provider_tool(s, TOOL).is_some_and(|t| t.status() == ToolItemStatus::Denied)
        })
        .await;

    assert_eq!(
        provider_tool(&denied, TOOL).unwrap().output(),
        Some("denied by decision model: writes to prod")
    );
    assert_eq!(hold.executions(), 1);
    fx.shutdown().await;
}

#[tokio::test]
async fn escalate_returns_the_mcp_call_to_the_prompt_with_the_reason() {
    let (mut fx, _decisions, _hold) = fixture(r#"{"ruling":"escalate","reason":"sends data out"}"#);

    call_the_tool(&mut fx).await;
    let escalated = fx
        .session_until(|s| !s.awaiting_approvals().is_empty())
        .await;

    let call = escalated.awaiting_approvals()[0];
    assert_eq!(
        call.review(),
        Some(&GateReview::Escalated(
            ReviewReason::parse("sends data out").unwrap()
        ))
    );
    assert!(matches!(
        call.approval().unwrap().subject,
        ApprovalSubject::Mcp(_)
    ));
    fx.shutdown().await;
}
