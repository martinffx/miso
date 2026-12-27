//! Yolo Mode beside Auto Approval (ADR-0017, decision 7): what it refuses is never reviewed, what
//! it leaves waiting is, and turning it on clears a call under review.
use super::auto_approval::{
    AutoFixture, FixtureOptions, ScriptedCallProvider, channel_decision, gated_shell_request,
    root_rules, ruling_action, within,
};
use super::harness::HoldTool;
use super::*;
use miso_core::shell_permissions::ShellPermissions;
use miso_core::tool::Tool;
use miso_core::types::ToolItemStatus;

fn real_shell(workspace: &std::path::Path, permissions: ShellPermissions) -> Arc<dyn Tool> {
    Arc::new(miso_tools::ShellTool::with_permissions(
        workspace.to_path_buf(),
        "/bin/sh".into(),
        miso_core::project::ClientEnv::capture(),
        &ToolLimits::default(),
        permissions,
    ))
}

/// The outcome of `command` run by the production shell tool with Yolo Mode and Auto Approval on,
/// where the Decision Model denies whatever it is asked, and how often it was asked.
async fn denied_when_asked(command: &str) -> (miso_core::types::ToolItem, usize) {
    let workspace = tempfile::tempdir().unwrap();
    let (permissions, rules) = root_rules(workspace.path());
    let decisions = Arc::new(ScriptedCallProvider::scripted(vec![ruling_action(
        r#"{"ruling":"deny","reason":"no"}"#,
    )]));
    let mut fx = AutoFixture::start(
        FixtureOptions {
            rules,
            ..FixtureOptions::default()
        },
        Arc::clone(&decisions),
        vec![real_shell(workspace.path(), permissions)],
    );
    let on = fx.request(Action::SetYolo(true));
    within("yolo mode on", on).await.unwrap();
    fx.submit_shell("go", "fc1", command, true).await;
    let session = fx
        .session_until(|s| {
            provider_tool(s, "shell").is_some_and(|t| {
                matches!(t.status(), ToolItemStatus::Failed | ToolItemStatus::Denied)
            })
        })
        .await;
    let call = provider_tool(&session, "shell").unwrap().clone();
    fx.shutdown().await;
    (call, decisions.projections().len())
}

#[tokio::test]
async fn a_call_yolo_mode_refuses_never_reaches_the_decision_model() {
    let (call, asked) = denied_when_asked("echo $(date)").await;

    assert_eq!(call.status(), ToolItemStatus::Failed);
    assert_eq!(
        call.result().and_then(|result| result.code()),
        Some("yolo_refused")
    );
    assert_eq!(asked, 0);
}

#[tokio::test]
async fn a_program_outside_the_workspace_is_reviewed_in_yolo_mode() {
    let (call, asked) = denied_when_asked("../other/deploy.sh").await;

    assert_eq!(call.status(), ToolItemStatus::Denied);
    assert_eq!(asked, 1);
}

#[tokio::test]
async fn turning_yolo_mode_on_during_a_review_approves_the_call_and_drops_the_late_ruling() {
    let workspace = tempfile::tempdir().unwrap();
    let hold = Arc::new(HoldTool::new("shell").approval(gated_shell_request("cargo build")));
    let (decisions, mut reviews) = channel_decision();
    let mut fx = AutoFixture::start(
        FixtureOptions {
            rules: root_rules(workspace.path()).1,
            ..FixtureOptions::default()
        },
        decisions,
        vec![hold.clone() as Arc<dyn Tool>],
    );
    fx.submit_shell("build", "fc1", "cargo build", true).await;
    let review = within("the review call", reviews.recv()).await.unwrap();
    fx.session_until(|s| provider_tool(s, "shell").is_some_and(|t| t.is_reviewing()))
        .await;

    fx.send(Action::SetYolo(true));
    within("the call runs", hold.entered.notified()).await;
    // The review may already be gone, so a ruling that cannot be sent is as late as one that can.
    let _ = review.send(ProviderEvent::TextDelta(
        r#"{"ruling":"deny","reason":"late"}"#.into(),
    ));
    let _ = review.send(ProviderEvent::Done {
        stop_reason: miso_core::provider::types::StopReason::EndTurn,
    });
    hold.release.notify_one();

    let session = fx
        .session_until(|s| {
            provider_tool(s, "shell").is_some_and(|t| t.status() == ToolItemStatus::Completed)
        })
        .await;
    assert!(session.live().error().is_none());
    fx.finish_and_assert_log("\"Auto\"").await;
    fx.shutdown().await;
}
