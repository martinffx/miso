use super::*;
use crate::agent::protocol::Decision;
use crate::agent::types::ItemId;
use crate::agent::types::ToolItemStatus;
use crate::agent::types::Turn;
use crate::agent::types::UserTurnStatus;
use crate::provider::types::ProviderEvent;

fn shell_error(session: &Session, item_id: ItemId) -> serde_json::Value {
    serde_json::to_value(
        session
            .provider_tool_item(item_id)
            .unwrap()
            .result()
            .unwrap(),
    )
    .unwrap()
}

#[test]
fn correlated_shell_protocol_failures_persist_structured_errors() {
    let mut draft = SessionDraft::new(Session::default());
    assistant_turns::start(&mut draft).unwrap();
    let mut assembly = shell_assembly(vec!["shell".to_string()], ToolLimits::default());

    assembly
        .start(
            &mut draft,
            "invalid".to_string(),
            "call_invalid".to_string(),
            "shell".to_string(),
        )
        .unwrap();
    let invalid_id = assembly.item_id("invalid").unwrap();
    assembly
        .complete(&mut draft, "invalid", "{}".to_string())
        .unwrap();

    assembly
        .start(
            &mut draft,
            "incomplete".to_string(),
            "call_incomplete".to_string(),
            "shell".to_string(),
        )
        .unwrap();
    let incomplete_id = assembly.item_id("incomplete").unwrap();
    assembly.fail_incomplete(&mut draft);

    assembly
        .start(
            &mut draft,
            "duplicate".to_string(),
            "call_duplicate".to_string(),
            "shell".to_string(),
        )
        .unwrap();
    let duplicate_id = assembly.item_id("duplicate").unwrap();
    assert!(
        assembly
            .start(
                &mut draft,
                "duplicate".to_string(),
                "call_duplicate".to_string(),
                "shell".to_string(),
            )
            .is_err()
    );

    for item_id in [invalid_id, incomplete_id, duplicate_id] {
        assert_eq!(
            draft.session().tool_item_status(item_id),
            Some(ToolItemStatus::Failed)
        );
        assert_eq!(shell_error(draft.session(), item_id)["status"], "failed");
    }
}

#[test]
fn oversized_and_ineligible_shell_calls_persist_structured_errors() {
    let mut draft = SessionDraft::new(Session::default());
    assistant_turns::start(&mut draft).unwrap();
    let mut oversized = shell_assembly(
        vec!["shell".to_string()],
        ToolLimits {
            arguments_bytes: NonZeroUsize::new(1).unwrap(),
            ..ToolLimits::default()
        },
    );
    oversized
        .start(
            &mut draft,
            "oversized".to_string(),
            "call_oversized".to_string(),
            "shell".to_string(),
        )
        .unwrap();
    let oversized_id = oversized.item_id("oversized").unwrap();
    oversized
        .append_delta(&mut draft, "oversized", "xx".to_string())
        .unwrap();

    let mut ineligible = shell_assembly(Vec::new(), ToolLimits::default());
    ineligible
        .start(
            &mut draft,
            "ineligible".to_string(),
            "call_ineligible".to_string(),
            "shell".to_string(),
        )
        .unwrap();
    let ineligible_id = ineligible.item_id("ineligible").unwrap();
    ineligible
        .complete(&mut draft, "ineligible", r#"{"command":"pwd"}"#.to_string())
        .unwrap();

    for item_id in [oversized_id, ineligible_id] {
        assert_eq!(
            draft.session().tool_item_status(item_id),
            Some(ToolItemStatus::Failed)
        );
        assert_eq!(shell_error(draft.session(), item_id)["status"], "failed");
    }
}
#[tokio::test]
async fn shell_settlement_does_not_interrupt_for_materializing_user_input() {
    let shell = Arc::new(HoldTool::new("shell").approval(shell_approval()));
    let read = Arc::new(HoldTool::new("read"));
    let (calls_tx, mut calls) = mpsc::unbounded_channel();
    let mut harness = LoopHarness::root(
        ChannelProvider(calls_tx),
        Arc::new(inert_provider()),
        vec![
            shell.clone() as Arc<dyn crate::tool::Tool>,
            read.clone() as Arc<dyn crate::tool::Tool>,
        ],
    );
    let (call, shell_id) = open_stream_awaiting_shell_approval(&mut harness, &mut calls).await;
    call.send(ProviderEvent::Done {
        stop_reason: crate::provider::types::StopReason::EndTurn,
    })
    .unwrap();
    harness
        .session_until(|session| !session.awaiting_approvals().is_empty())
        .await;

    // Approving starts the shell call; then submit input whose file read is
    // still running (held) when the shell call settles.
    harness.send(Action::ToolApproval {
        tool_item_id: shell_id,
        decision: Decision::Approve { note: None },
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), shell.entered.notified())
        .await
        .unwrap();
    harness.send(Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "@context.txt".into(),
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), read.entered.notified())
        .await
        .unwrap();

    shell.release.notify_one();
    let settled = harness
        .session_until(|session| {
            session.tool_item_status(shell_id) == Some(ToolItemStatus::Completed)
        })
        .await;
    let session = settled;
    assert!(session.has_active_assistant_turn());
    assert!(!session.has_ready_user_turn());
    assert!(
        matches!(session.turns().back().map(|turn| &**turn), Some(Turn::User(user)) if user.status() == UserTurnStatus::Materializing)
    );
}

#[tokio::test]
async fn cancellation_and_session_changes_preserve_reads_and_cancel_a_waiting_shell_approval() {
    for action in ["cancel", "new"] {
        let shell = Arc::new(HoldTool::new("shell").approval(shell_approval()));
        let read = Arc::new(HoldTool::new("read"));
        let (calls_tx, mut calls) = mpsc::unbounded_channel();
        let mut harness = LoopHarness::root(
            ChannelProvider(calls_tx),
            Arc::new(inert_provider()),
            vec![
                shell.clone() as Arc<dyn crate::tool::Tool>,
                read.clone() as Arc<dyn crate::tool::Tool>,
            ],
        );
        let (call, shell_id) = open_stream_awaiting_shell_approval(&mut harness, &mut calls).await;
        call.send(ProviderEvent::Done {
            stop_reason: crate::provider::types::StopReason::EndTurn,
        })
        .unwrap();
        harness
            .session_until(|session| !session.awaiting_approvals().is_empty())
            .await;

        // Leave the shell call waiting for a decision, then submit input whose
        // file read is still running (held).
        harness.send(Action::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "@context.txt".into(),
        });
        tokio::time::timeout(std::time::Duration::from_secs(2), read.entered.notified())
            .await
            .unwrap();

        harness.send(match action {
            "cancel" => harness.cancel_action(),
            _ => Action::SubmitComposer {
                submission_id: uuid::Uuid::new_v4(),
                text: "/clear".into(),
            },
        });
        // Cancelling the held read blocks in `HoldTool` until released.
        tokio::time::timeout(std::time::Duration::from_secs(2), read.signalled.notified())
            .await
            .unwrap();
        read.release.notify_one();

        // The abandoned session must durably revoke the shell approval, and
        // recovery must keep the unfinished read's text for restoration.
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
        let saved = loop {
            harness.flush().await;
            let saved = harness.store.read(harness.id).unwrap().session;
            if saved.tool_item_status(shell_id) == Some(ToolItemStatus::Cancelled) {
                break saved;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "{action}: cancellation never reached disk"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        };
        assert!(!saved.has_ready_user_turn());
        assert_eq!(shell.executions(), 1);
        assert_eq!(read.executions(), 1);
        // The loop releases the Session's log when it ends, so recovery can open it.
        harness.close_commands();
        let _ = harness.run_ended().await;
        let recovered = LiveSession::start_mode(
            harness.store.clone(),
            StartupSessionMode::Resume(harness.id),
        )
        .unwrap()
        .session()
        .clone();
        assert_eq!(recovered.pending_restorations()[0].items, ["@context.txt"]);
        assert!(!recovered.has_ready_user_turn());
    }
}

#[tokio::test]
async fn configured_shell_rules_reach_runtime_tools() {
    use crate::agent::shell_permissions::{PermissionRule, ShellPermissions, ShellRules};
    use crate::tool::ToolContext;

    let root = tempfile::tempdir().unwrap();
    let rules = ShellRules::try_from(vec![
        PermissionRule::try_from("touch *".to_owned()).unwrap(),
    ])
    .unwrap();
    let (permissions, _writer) = ShellPermissions::new(
        rules,
        ShellRules::default(),
        crate::agent::workspace_scope::WorkspaceScope::for_tests(),
    );
    let registry = crate::agent::tools::runtime_tools(
        root.path().to_path_buf(),
        "/bin/sh".into(),
        crate::project::ClientEnv::capture(),
        &ToolLimits::default(),
        Arc::default(),
        &[],
        crate::agent::tools::ShellGate {
            permissions,
            sandbox: Arc::new(crate::agent::tools::sandbox::launch::ShellSandbox::Off),
        },
    )
    .unwrap();
    let lookup = |command: &str| {
        registry
            .lookup("shell", &serde_json::json!({ "command": command }), "build")
            .expect("shell tool is registered")
    };

    // The configured rule skips the prompt and the command runs.
    let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
    let permitted = lookup("touch made");
    let task = tokio::spawn(async move {
        permitted
            .execute(serde_json::json!({"command": "touch made"}), context)
            .await
    });
    let gate = runtime.requests.recv().await.unwrap();
    assert!(gate.request.approval.is_none());
    gate.decision.send(Ok(())).unwrap();
    task.await.unwrap().unwrap();
    assert!(root.path().join("made").exists());

    // A command no rule covers still prompts, offering a rule.
    let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
    let prompted = lookup("rm made");
    let task = tokio::spawn(async move {
        prompted
            .execute(serde_json::json!({"command": "rm made"}), context)
            .await
    });
    let gate = runtime.requests.recv().await.unwrap();
    let approval = gate.request.approval.as_ref().expect("prompts");
    let shell = approval.subject.shell().expect("shell approval");
    assert_eq!(shell.command, "rm made");
    assert_eq!(
        shell
            .offer
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        ["rm made"]
    );
    gate.decision
        .send(Err(crate::tool::ToolError::denied("no")))
        .unwrap();
    let _ = task.await.unwrap();
    assert!(root.path().join("made").exists());
}

#[tokio::test]
async fn configured_read_roots_reach_the_read_tool() {
    use crate::agent::shell_permissions::ShellPermissions;
    use crate::agent::workspace_scope::ReadRoot;
    use crate::tool::ToolContext;

    let workspace = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    std::fs::write(other.path().join("notes.txt"), "from another repo").unwrap();
    let root = ReadRoot::resolve(
        other.path().display().to_string(),
        &crate::project::ClientEnv::default(),
    )
    .unwrap();
    let registry = crate::agent::tools::runtime_tools(
        workspace.path().to_path_buf(),
        "/bin/sh".into(),
        crate::project::ClientEnv::capture(),
        &ToolLimits::default(),
        Arc::default(),
        std::slice::from_ref(&root),
        crate::agent::tools::ShellGate {
            permissions: ShellPermissions::prompt_always(),
            sandbox: Arc::new(crate::agent::tools::sandbox::launch::ShellSandbox::Off),
        },
    )
    .unwrap();
    let path = other.path().join("notes.txt").display().to_string();

    let read = registry
        .lookup("read", &serde_json::json!({ "path": path }), "build")
        .expect("read tool");
    let (context, mut runtime) = ToolContext::channel(uuid::Uuid::new_v4());
    let task = tokio::spawn(async move {
        read.execute(serde_json::json!({"path": path}), context)
            .await
    });
    runtime
        .requests
        .recv()
        .await
        .unwrap()
        .decision
        .send(Ok(()))
        .unwrap();
    assert_eq!(task.await.unwrap().unwrap().text, "1: from another repo");
}
