use super::auto_approval::{
    AutoFixture, DecisionAction, FixtureOptions, ScriptedCallProvider, channel_decision,
    done_event, gated_shell_request, model_id, ruling_action, send_done, stall_decision, within,
};
use super::harness::{ChannelProvider, HoldTool};
use super::*;
use crate::agent::protocol::{Decision, Reply};
use crate::agent::types::event::Rejection;
use crate::agent::types::{GateReview, ReviewReason};
use crate::provider::types::ProviderEvent;
use crate::tool::Tool;
use std::time::Duration;
use uuid::Uuid;

#[tokio::test]
async fn accepted_set_auto_approval_saves_auto_approval_and_a_refused_one_writes_nothing() {
    let mut fx = AutoFixture::start(
        FixtureOptions {
            initial_auto: false,
            saved_auto: false,
            ..FixtureOptions::default()
        },
        Arc::new(ScriptedCallProvider::scripted(vec![])),
        vec![],
    );
    let path = fx.config_owner.follow().current().path.to_path_buf();
    let reply = fx.request(Action::SetAutoApproval(true));
    assert!(matches!(
        within("enable auto approval reply", reply).await.unwrap(),
        Reply::Accepted { .. }
    ));
    fx.session_until(|s| {
        s.live()
            .config()
            .is_some_and(|config| config.saved.auto_approval)
    })
    .await;
    let file = std::fs::read_to_string(&path).unwrap();
    assert!(file.contains("auto_approval = true"), "{file}");
    fx.shutdown().await;

    let mut refused = AutoFixture::start(
        FixtureOptions {
            initial_auto: false,
            saved_auto: false,
            decision_model: None,
            ..FixtureOptions::default()
        },
        Arc::new(ScriptedCallProvider::scripted(vec![])),
        vec![],
    );
    let path = refused.config_owner.follow().current().path.to_path_buf();
    let before = std::fs::read_to_string(&path).unwrap();
    let reply = refused.request(Action::SetAutoApproval(true));
    assert!(matches!(
        within("refused auto approval reply", reply).await.unwrap(),
        Reply::Rejected {
            reason: Rejection::AutoApprovalUnavailable(_)
        }
    ));
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        before,
        "a refused toggle must write nothing"
    );
    refused.shutdown().await;
}

#[tokio::test]
async fn set_auto_approval_true_reviews_manual_call_and_leaves_escalated_call_escalated() {
    let hold = Arc::new(HoldTool::new("shell").approval(gated_shell_request("cargo test")));
    let (rev_tx, mut rev_calls) = mpsc::unbounded_channel();
    let decision_provider = Arc::new(ScriptedCallProvider::scripted(vec![
        DecisionAction::Channel(rev_tx),
        ruling_action(r#"{"ruling":"escalate","reason":"needs human"}"#),
    ]));
    let mut fx = AutoFixture::start(
        FixtureOptions {
            initial_auto: false,
            saved_auto: false,
            ..FixtureOptions::default()
        },
        Arc::clone(&decision_provider),
        vec![hold.clone() as Arc<dyn Tool>],
    );

    fx.submit_shell("run tests", "fc1", "cargo test", true)
        .await;
    let manual = fx
        .session_until(|s| !s.awaiting_approvals().is_empty())
        .await;
    assert_eq!(manual.awaiting_approvals().len(), 1);
    assert_eq!(
        manual.awaiting_approvals()[0].review(),
        Some(&GateReview::Manual)
    );

    let reply = fx.request(Action::SetAutoApproval(true));
    assert!(matches!(
        within("enable auto approval reply", reply).await.unwrap(),
        Reply::Accepted { .. }
    ));

    let review_stream = within("review call", rev_calls.recv()).await.unwrap();
    let reviewing = fx
        .session_until(|s| {
            s.auto_approval() && provider_tool(s, "shell").is_some_and(|t| t.is_reviewing())
        })
        .await;
    assert!(fx.auto_handle.is_enabled());
    assert!(reviewing.awaiting_approvals().is_empty());

    review_stream
        .send(ProviderEvent::TextDelta(r#"{"ruling":"approve"}"#.into()))
        .unwrap();
    send_done(&review_stream);

    within("approved call entered tool", hold.entered.notified()).await;
    hold.release.notify_one();
    let cont1 = fx.next_main_call().await;
    send_done(&cont1);
    fx.session_until(|s| !s.has_active_assistant_turn()).await;

    fx.submit_shell("push branch", "fc2", "git push", true)
        .await;
    let escalated = fx
        .session_until(|s| !s.awaiting_approvals().is_empty())
        .await;
    let escalated_reason = ReviewReason::parse("needs human").unwrap();
    assert_eq!(
        escalated.awaiting_approvals()[0].review(),
        Some(&GateReview::Escalated(escalated_reason.clone()))
    );

    let disable_reply = fx.request(Action::SetAutoApproval(false));
    assert!(matches!(
        within("disable auto approval reply", disable_reply)
            .await
            .unwrap(),
        Reply::Accepted { .. }
    ));
    fx.session_until(|s| !s.auto_approval()).await;

    let reenable_reply = fx.request(Action::SetAutoApproval(true));
    assert!(matches!(
        within("reenable auto approval reply", reenable_reply)
            .await
            .unwrap(),
        Reply::Accepted { .. }
    ));
    let after_reenable = fx.session_until(|s| s.auto_approval()).await;
    assert_eq!(after_reenable.awaiting_approvals().len(), 1);
    assert_eq!(
        after_reenable.awaiting_approvals()[0].review(),
        Some(&GateReview::Escalated(escalated_reason))
    );
    assert_eq!(decision_provider.projections().len(), 2);

    fx.shutdown().await;
}

#[tokio::test]
async fn set_auto_approval_false_escalates_reviewing_aborts_task_and_drops_late_ruling() {
    let hold = Arc::new(HoldTool::new("shell").approval(gated_shell_request("cargo test")));
    let (decision_provider, entered_rx, drop_rx) = stall_decision();
    let mut fx = AutoFixture::start(
        FixtureOptions::default(),
        decision_provider,
        vec![hold as Arc<dyn Tool>],
    );

    fx.submit_shell("run", "fc1", "cargo test", true).await;
    within("review entered", entered_rx).await.unwrap();
    fx.session_until(|s| provider_tool(s, "shell").is_some_and(|t| t.is_reviewing()))
        .await;

    let reply = fx.request(Action::SetAutoApproval(false));
    assert!(matches!(
        within("disable auto approval reply", reply).await.unwrap(),
        Reply::Accepted { .. }
    ));

    within("review aborted on SetAutoApproval(false)", drop_rx)
        .await
        .unwrap();
    let escalated = fx
        .session_until(|s| !s.auto_approval() && !s.awaiting_approvals().is_empty())
        .await;
    assert!(!fx.auto_handle.is_enabled());
    assert_eq!(
        escalated.awaiting_approvals()[0].review(),
        Some(&GateReview::Escalated(
            ReviewReason::parse("auto approval turned off").unwrap()
        ))
    );
    assert!(escalated.live().error().is_none());
    fx.shutdown().await;

    let hold = Arc::new(HoldTool::new("shell").approval(gated_shell_request("cargo check")));
    let (decision_provider, mut rev_calls) = channel_decision();
    let mut fx = AutoFixture::start(
        FixtureOptions::default(),
        decision_provider,
        vec![hold.clone() as Arc<dyn Tool>],
    );

    fx.submit_shell("check", "fc1", "cargo check", true).await;
    let review_stream = within("review call", rev_calls.recv()).await.unwrap();
    let reviewing = fx
        .session_until(|s| provider_tool(s, "shell").is_some_and(|t| t.is_reviewing()))
        .await;
    let shell_id = provider_tool(&reviewing, "shell").unwrap().id();

    let _ = review_stream.send(ProviderEvent::TextDelta(r#"{"ruling":"deny""#.into()));
    let reply = fx.request(Action::SetAutoApproval(false));
    assert!(matches!(
        within("disable auto approval reply", reply).await.unwrap(),
        Reply::Accepted { .. }
    ));
    let _ = review_stream.send(ProviderEvent::TextDelta(r#","reason":"late"}"#.into()));
    let _ = review_stream.send(done_event());

    let escalated = fx
        .session_until(|s| !s.auto_approval() && !s.awaiting_approvals().is_empty())
        .await;
    assert_eq!(
        escalated.awaiting_approvals()[0].review(),
        Some(&GateReview::Escalated(
            ReviewReason::parse("auto approval turned off").unwrap()
        ))
    );
    assert!(escalated.live().error().is_none());

    fx.send(Action::ToolApproval {
        tool_item_id: shell_id,
        decision: Decision::Approve { note: None },
    });
    within("manual approval entered tool", hold.entered.notified()).await;
    hold.release.notify_one();
    let recorded = fx.finish_and_assert_log("\"Manual\"").await;
    assert!(recorded.live().error().is_none());
    fx.shutdown().await;
}

#[tokio::test]
async fn set_auto_approval_true_refused_without_decision_model_or_credentials_and_publishes_nothing()
 {
    let decision_provider = Arc::new(ScriptedCallProvider::scripted(vec![]));
    let mut fx_no_model = AutoFixture::start(
        FixtureOptions {
            initial_auto: false,
            saved_auto: false,
            decision_model: None,
            ..FixtureOptions::default()
        },
        Arc::clone(&decision_provider),
        vec![],
    );
    let baseline = fx_no_model
        .session_until(|s| !s.live().mode().is_empty())
        .await;

    let reply = fx_no_model.request(Action::SetAutoApproval(true));
    assert_eq!(
        within("missing decision_model refusal", reply)
            .await
            .unwrap(),
        Reply::Rejected {
            reason: Rejection::AutoApprovalUnavailable(
                "set decision_model to use auto approval".into(),
            ),
        }
    );
    let after = fx_no_model.view.session();
    assert!(baseline.same(&after));
    assert!(after.live().error().is_none());
    assert!(!after.auto_approval());
    assert!(!fx_no_model.auto_handle.is_enabled());
    assert!(
        tokio::time::timeout(
            Duration::from_millis(50),
            fx_no_model.view.session_until(|s| !s.same(&baseline)),
        )
        .await
        .is_err(),
        "refused SetAutoApproval(true) without decision_model must not publish"
    );
    fx_no_model.shutdown().await;

    let mut fx_missing_creds = AutoFixture::start(
        FixtureOptions {
            initial_auto: false,
            saved_auto: false,
            decision_model: Some(model_id("openrouter/moonshotai/kimi-k2.5")),
            has_credentials: false,
            ..FixtureOptions::default()
        },
        decision_provider,
        vec![],
    );
    let baseline = fx_missing_creds
        .session_until(|s| !s.live().mode().is_empty())
        .await;

    let reply = fx_missing_creds.request(Action::SetAutoApproval(true));
    let reply = within("missing credentials refusal", reply).await.unwrap();
    assert!(
        matches!(
            reply,
            Reply::Rejected {
                reason: Rejection::AutoApprovalUnavailable(ref msg)
            } if msg.contains("OPENROUTER_API_KEY")
        ),
        "expected AutoApprovalUnavailable mentioning OPENROUTER_API_KEY, got {reply:?}"
    );
    let after = fx_missing_creds.view.session();
    assert!(baseline.same(&after));
    assert!(after.live().error().is_none());
    assert!(!after.auto_approval());
    assert!(!fx_missing_creds.auto_handle.is_enabled());
    assert!(
        tokio::time::timeout(
            Duration::from_millis(50),
            fx_missing_creds.view.session_until(|s| !s.same(&baseline)),
        )
        .await
        .is_err(),
        "refused SetAutoApproval(true) with missing credentials must not publish"
    );
    fx_missing_creds.shutdown().await;
}

#[tokio::test]
async fn auto_approval_turns_on_for_claude_agent_when_claude_is_not_found() {
    let decision_provider = Arc::new(ScriptedCallProvider::scripted(vec![]));
    let mut fx = AutoFixture::start(
        FixtureOptions {
            initial_auto: false,
            saved_auto: true,
            decision_model: Some(model_id("claude-agent/opus")),
            has_credentials: false,
            ..FixtureOptions::default()
        },
        decision_provider,
        vec![],
    );
    fx.session_until(|s| !s.live().mode().is_empty()).await;

    let reply = fx.request(Action::SetAutoApproval(true));
    assert!(matches!(
        within("enable auto approval reply", reply).await.unwrap(),
        Reply::Accepted { .. }
    ));
    fx.session_until(|s| s.auto_approval()).await;
    assert!(fx.auto_handle.is_enabled());

    // A new Session turns it on too, from the Saved Default, with no error.
    let reply = fx.request(Action::SubmitComposer {
        submission_id: Uuid::new_v4(),
        text: "/clear".into(),
    });
    within("clear reply", reply).await.unwrap();
    let cleared = fx.session_until(|s| s.auto_approval()).await;
    assert!(cleared.live().error().is_none());
    fx.shutdown().await;
}

#[tokio::test]
async fn set_auto_approval_sent_to_delegated_session_is_refused_as_child_not_waiting() {
    let (tx, _requests) = mpsc::unbounded_channel();
    let mut child = LoopHarness::child(
        "inspect",
        ChannelProvider(tx),
        Vec::new(),
        ToolLimits::default(),
    );
    let reply = child.request(Action::SetAutoApproval(true));
    assert_eq!(rejection_of(reply).await, Some(Rejection::ChildNotWaiting));

    child.send_command(Command::Shutdown);
    child.run_ended().await.unwrap();
}

#[tokio::test]
async fn clear_with_saved_auto_approval_and_missing_credentials_starts_disabled_and_reports_error()
{
    let decision_provider = Arc::new(ScriptedCallProvider::scripted(vec![]));
    let mut fx = AutoFixture::start(
        FixtureOptions {
            initial_auto: false,
            saved_auto: true,
            decision_model: Some(model_id("openrouter/moonshotai/kimi-k2.5")),
            has_credentials: false,
            ..FixtureOptions::default()
        },
        decision_provider,
        vec![],
    );
    let old_id = fx.session_until(|s| !s.live().mode().is_empty()).await.id();

    let reply = fx.request(Action::SubmitComposer {
        submission_id: Uuid::new_v4(),
        text: "/clear".into(),
    });
    assert!(matches!(
        within("clear reply", reply).await.unwrap(),
        Reply::Accepted {
            outcome: Some(crate::agent::protocol::Outcome::NewSession { .. }),
            ..
        }
    ));

    let cleared = fx
        .session_until(|s| s.id() != old_id && s.live().error().is_some())
        .await;
    assert!(!cleared.auto_approval());
    assert!(!fx.auto_handle.is_enabled());
    let err = cleared
        .live()
        .error()
        .expect("missing decision_model credentials on /clear should emit LiveChange::Error");
    assert!(
        matches!(
            &**err,
            crate::agent::protocol::AgentError::Config(msg)
                if msg.contains("auto_approval disabled") && msg.contains("OPENROUTER_API_KEY")
        ),
        "expected Config error mentioning auto_approval disabled and OPENROUTER_API_KEY, got {err:?}"
    );

    fx.shutdown().await;
}
