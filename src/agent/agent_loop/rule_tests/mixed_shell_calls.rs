use super::*;
use crate::agent::protocol::Decision;
use crate::agent::types::ToolItemStatus;

// --- T23: a response mixing permitted and prompted shell calls, through the real shell tool -----------

/// A root loop running the production shell tool against a scratch workspace, with the default
/// rules, and a model that has just issued `commands` as one response.
async fn real_shell_calls(commands: &[&str]) -> (LoopHarness, tempfile::TempDir, StreamHandle) {
    let workspace = tempfile::tempdir().unwrap();
    let (permissions, writer) = ShellPermissions::new(
        ShellRules::default(),
        ShellRules::default(),
        crate::agent::workspace_scope::WorkspaceScope::for_tests(),
    );
    let shell = crate::agent::tools::shell::ShellTool::with_permissions(
        workspace.path().to_path_buf(),
        "/bin/sh".into(),
        crate::project::ClientEnv::capture(),
        &ToolLimits::default(),
        permissions.clone(),
    );
    let (provider, mut streams) = inert();
    let harness = LoopHarness::root_with_rules(
        provider,
        Arc::new(inert().0),
        vec![Arc::new(shell) as Arc<dyn Tool>],
        LoopRules::Root {
            reader: permissions,
            writer,
        },
    );
    harness.send(Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: ("go").into(),
    });
    let stream = tokio::time::timeout(std::time::Duration::from_secs(3), streams.recv())
        .await
        .expect("a provider call starts")
        .expect("stream handle");
    let calls: Vec<_> = commands.iter().map(|command| ("shell", *command)).collect();
    call_events(&stream, &calls);
    done(&stream);
    (harness, workspace, stream)
}

#[tokio::test]
async fn permitted_and_prompted_calls_are_offered_separately_without_blocking() {
    let (mut harness, workspace, _stream) =
        real_shell_calls(&["echo permitted", "cargo publish"]).await;

    // The user is only ever offered the prompted call.
    let event = harness
        .session_until(|event| offered(event).is_some())
        .await;
    let waiting = offered(&event).unwrap();
    assert_eq!(waiting.len(), 1, "only the prompted call is offered");
    assert_eq!(waiting[0].request.details["command"], "cargo publish");
    assert_eq!(
        waiting[0]
            .request
            .subject
            .shell()
            .map(|shell| shell.offer.clone()),
        Some(vec![rule("cargo publish")])
    );

    // The permitted call ran, and finished, while the prompted one is still undecided.
    let event = harness
        .session_until(|session| {
            shell_status(session, "echo permitted") == Some(ToolItemStatus::Completed)
                && shell_status(session, "cargo publish") == Some(ToolItemStatus::AwaitingApproval)
        })
        .await;
    let snapshot = event;
    let permitted = shell_item(&snapshot, "echo permitted").unwrap();
    let permitted_output = permitted
        .result()
        .unwrap()
        .output()
        .unwrap()
        .data
        .clone()
        .unwrap();
    assert_eq!(permitted_output["stdout"], "permitted\n");

    // Denying the prompted call leaves the permitted result intact, and nothing was published.
    harness.send(Action::ToolApproval {
        tool_item_id: waiting[0].tool_item_id,
        decision: Decision::Deny { note: None },
    });
    let event = harness
        .session_until(|session| {
            shell_status(session, "cargo publish") == Some(ToolItemStatus::Denied)
        })
        .await;
    let after = event;
    assert_eq!(
        shell_status(&after, "echo permitted"),
        Some(ToolItemStatus::Completed)
    );
    assert_eq!(
        shell_item(&after, "echo permitted")
            .unwrap()
            .result()
            .unwrap()
            .output()
            .unwrap()
            .data
            .clone()
            .unwrap()["stdout"],
        "permitted\n"
    );
    assert!(
        workspace.path().read_dir().unwrap().next().is_none(),
        "nothing was run in the workspace"
    );

    harness.send_command(Command::Shutdown);
    harness.run_ended().await.unwrap();
}

#[tokio::test]
async fn one_unmatched_segment_prompts_whole_call() {
    let (mut harness, workspace, _stream) = real_shell_calls(&["git status; rm -rf x"]).await;

    let event = harness
        .session_until(|event| offered(event).is_some())
        .await;
    let waiting = offered(&event).unwrap();
    // `git status` alone is a Default rule, but the call as a whole is not covered.
    assert_eq!(waiting.len(), 1);
    assert_eq!(
        waiting[0].request.details["command"],
        "git status; rm -rf x"
    );
    // Only the unmatched segment is offered, never the matched one.
    assert_eq!(
        waiting[0]
            .request
            .subject
            .shell()
            .map(|shell| shell.offer.clone()),
        Some(vec![rule("rm -rf x")])
    );

    harness.send(Action::ToolApproval {
        tool_item_id: waiting[0].tool_item_id,
        decision: Decision::Deny { note: None },
    });
    harness
        .session_until(|session| {
            shell_status(session, "git status; rm -rf x") == Some(ToolItemStatus::Denied)
        })
        .await;
    assert!(workspace.path().read_dir().unwrap().next().is_none());

    harness.send_command(Command::Shutdown);
    harness.run_ended().await.unwrap();
}
