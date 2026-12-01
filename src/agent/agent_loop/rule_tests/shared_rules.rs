use super::*;
use crate::agent::protocol::Decision;
use crate::agent::types::ToolItemStatus;

// --- T24: rules shared between a root and its children ----------------------------------------------

fn real_shell(workspace: &std::path::Path, permissions: &ShellPermissions) -> Arc<dyn Tool> {
    Arc::new(crate::agent::tools::shell::ShellTool::with_permissions(
        workspace.to_path_buf(),
        "/bin/sh".into(),
        crate::project::ClientEnv::capture(),
        &ToolLimits::default(),
        permissions.clone(),
    ))
}

/// A child loop reading `permissions`, running the production shell tool in `workspace`, and the
/// handle to drive its model response.
async fn child_with_real_shell(
    workspace: &std::path::Path,
    permissions: &ShellPermissions,
) -> (LoopHarness, StreamHandle) {
    let (provider, mut streams) = inert();
    let child = LoopHarness::child_with_rules(
        "inspect",
        provider,
        vec![real_shell(workspace, permissions)],
        ToolLimits::default(),
        permissions.clone(),
    );
    let stream = tokio::time::timeout(std::time::Duration::from_secs(3), streams.recv())
        .await
        .expect("the child's provider call starts")
        .expect("stream handle");
    (child, stream)
}

fn is_completed(session: &Session, command: &str) -> bool {
    shell_status(session, command) == Some(ToolItemStatus::Completed)
}

#[tokio::test]
async fn child_inherits_root_rules_live() {
    let workspace = tempfile::tempdir().unwrap();
    let (permissions, writer) = ShellPermissions::new(
        ShellRules::default(),
        ShellRules::default(),
        crate::agent::workspace_scope::WorkspaceScope::for_tests(),
    );
    let (mut child, stream) = child_with_real_shell(workspace.path(), &permissions).await;

    // The rule is added after the child is already running, by the root.
    writer.replace(
        ShellRules::default()
            .with_added(&[rule("touch *")])
            .unwrap(),
    );
    call_events(&stream, &[("shell", "touch made_by_child")]);
    done(&stream);

    let mut prompted = false;
    child
        .session_until(|event| {
            prompted |= offered(event).is_some();
            is_completed(event, "touch made_by_child")
        })
        .await;
    assert!(!prompted, "a call covered by a root rule must not ask");
    assert!(workspace.path().join("made_by_child").exists());
    assert!(
        child.record(child.id).await.shell_rules().is_empty(),
        "the child record carries no rules"
    );

    // The assignment is complete, so the child ends on its own.
    child.run_ended().await.unwrap();
}

#[tokio::test]
async fn child_remember_scopes_to_root() {
    let (mut harness, permissions, child) = root_with_running_child().await;

    // "Don't ask again" on the child's approval: the unscoped add reaches the root.
    harness.send(Action::AddSessionShellRules(vec![rule("touch *")]));
    harness.session_until(snapshot_with_rules(1)).await;

    // The rule is in the reloaded root record, not the child's, and the root's own next
    // matching command is now permitted.
    assert_eq!(
        harness
            .record(harness.id)
            .await
            .shell_rules()
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        ["touch *"]
    );
    harness.flush().await;
    let child_record = harness
        .store
        .read_child(harness.root, child)
        .unwrap()
        .session;
    assert!(child_record.shell_rules().is_empty());
    assert!(permits(&permissions, &["touch", "next"]));

    harness.send_command(Command::Shutdown);
    harness.run_ended().await.unwrap();
}

#[tokio::test]
async fn rule_change_auto_approves_across_sessions() {
    let (permissions, writer) = ShellPermissions::new(
        ShellRules::default(),
        ShellRules::default(),
        crate::agent::workspace_scope::WorkspaceScope::for_tests(),
    );

    // A root loop and a child loop, each with its own call waiting on `cargo test`.
    let (root_tool, root_ran) = GatedTool::new("shell");
    let (root_provider, mut root_streams) = inert();
    let mut root = LoopHarness::root_with_rules(
        root_provider,
        Arc::new(inert().0),
        vec![root_tool as Arc<dyn Tool>],
        LoopRules::Root {
            reader: permissions.clone(),
            writer,
        },
    );
    root.send(Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: ("go").into(),
    });
    let root_stream = root_streams.recv().await.expect("root stream");
    call_events(&root_stream, &[("shell", "cargo test")]);
    done(&root_stream);

    let (child_tool, child_ran) = GatedTool::new("shell");
    let (child_provider, mut child_streams) = inert();
    let mut child = LoopHarness::child_with_rules(
        "inspect",
        child_provider,
        vec![child_tool as Arc<dyn Tool>],
        ToolLimits::default(),
        permissions.clone(),
    );
    let child_stream = child_streams.recv().await.expect("child stream");
    call_events(&child_stream, &[("shell", "cargo test")]);
    done(&child_stream);

    for harness in [&mut root, &mut child] {
        harness
            .session_until(|event| {
                decisions(event).is_some_and(|calls| calls[0].1 == ApprovalDecision::Awaiting)
            })
            .await;
    }

    // Remembering in the root flips the child's waiting call too, and each session's
    // rule-approved call starts on its own.
    root.send(Action::AddSessionShellRules(vec![rule("cargo test *")]));
    for harness in [&mut root, &mut child] {
        harness
            .session_until(|event| {
                // A rule's approval is not a user's decision, so nothing is ever rejected.
                assert!(
                    event.live().prompt_failures().is_empty(),
                    "{:?}",
                    event.live().prompt_failures()
                );
                // The approved call may already have run and moved the turn on by the time the
                // view is read, so look for the call anywhere in the Session.
                call_was_approved(event, "cargo test")
            })
            .await;
    }
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while child_ran.lock().unwrap().is_empty() || root_ran.lock().unwrap().is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("both sessions' approved calls start");
    assert!(child.record(child.id).await.shell_rules().is_empty());
}

#[tokio::test]
async fn session_rule_removal_reaches_running_child() {
    let workspace = tempfile::tempdir().unwrap();
    let (permissions, writer) = ShellPermissions::new(
        ShellRules::default(),
        ShellRules::default(),
        crate::agent::workspace_scope::WorkspaceScope::for_tests(),
    );
    let (root_provider, _root_streams) = inert();
    let mut root = LoopHarness::root_with_rules(
        root_provider,
        Arc::new(inert().0),
        Vec::new(),
        LoopRules::Root {
            reader: permissions.clone(),
            writer,
        },
    );
    root.send(Action::AddSessionShellRules(vec![rule("touch *")]));
    root.session_until(snapshot_with_rules(1)).await;
    let (mut child, stream) = child_with_real_shell(workspace.path(), &permissions).await;

    // The user removes the rule in /permissions while the child is already running.
    root.send(Action::RemoveSessionShellRule(rule("touch *")));
    root.session_until(snapshot_with_rules(0)).await;

    // The child's very next call is no longer covered, so it asks.
    call_events(&stream, &[("shell", "touch made_after_removal")]);
    done(&stream);
    let event = child.session_until(|event| offered(event).is_some()).await;
    let waiting = offered(&event).unwrap();
    assert!(!workspace.path().join("made_after_removal").exists());

    child.send(Action::ToolApproval {
        tool_item_id: waiting[0].tool_item_id,
        decision: Decision::Deny { note: None },
    });
    child.send_command(Command::Shutdown);
    child.run_ended().await.unwrap();
}

#[tokio::test]
async fn new_session_isolates_rules() {
    let workspace = tempfile::tempdir().unwrap();
    let (permissions, writer) = ShellPermissions::new(
        ShellRules::default(),
        ShellRules::default(),
        crate::agent::workspace_scope::WorkspaceScope::for_tests(),
    );
    let (provider, mut streams) = inert();
    let mut root = LoopHarness::root_with_rules(
        provider,
        Arc::new(inert().0),
        vec![real_shell(workspace.path(), &permissions)],
        LoopRules::Root {
            reader: permissions.clone(),
            writer,
        },
    );
    root.send(Action::AddSessionShellRules(vec![rule("touch *")]));
    root.session_until(snapshot_with_rules(1)).await;
    let first = root.id;

    root.send(Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "/clear".into(),
    });
    root.session_until(|session| session.id() != first).await;

    // A call in the new session is not covered by the old session's rule.
    root.send(Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: ("go").into(),
    });
    let stream = tokio::time::timeout(std::time::Duration::from_secs(3), streams.recv())
        .await
        .expect("a provider call starts in the new session")
        .expect("stream handle");
    call_events(&stream, &[("shell", "touch made_in_new_session")]);
    done(&stream);
    let event = root.session_until(|event| offered(event).is_some()).await;
    let waiting = offered(&event).unwrap();
    assert!(!workspace.path().join("made_in_new_session").exists());
    assert!(!permits(&permissions, &["touch", "anything"]));

    root.send(Action::ToolApproval {
        tool_item_id: waiting[0].tool_item_id,
        decision: Decision::Deny { note: None },
    });
    root.send_command(Command::Shutdown);
    root.run_ended().await.unwrap();
}
