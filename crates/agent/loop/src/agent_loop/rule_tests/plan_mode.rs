use super::shared_rules::real_shell;
use super::*;
use miso_core::prompt::PLAN_MODE_ID;

/// Plan Mode offers the shell tool under the rules every other Mode has.
#[tokio::test]
async fn a_shell_call_in_plan_mode_follows_the_permission_rules() {
    let workspace = tempfile::tempdir().unwrap();
    let (permissions, writer) = ShellPermissions::new(
        ShellRules::lenient(vec!["touch allowed".to_owned()]),
        ShellRules::default(),
        miso_core::workspace_scope::WorkspaceScope::for_tests(),
    );
    let (provider, mut streams) = inert();
    let mut harness = LoopHarness::root_with_rules(
        provider,
        Arc::new(inert().0),
        vec![real_shell(workspace.path(), &permissions)],
        LoopRules::Root {
            reader: permissions,
            writer,
        },
    );
    harness.send(Action::SetMode(PLAN_MODE_ID.into()));
    harness.send(Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "plan it".into(),
    });
    let stream = tokio::time::timeout(std::time::Duration::from_secs(3), streams.recv())
        .await
        .expect("a provider call starts")
        .unwrap();
    call_events(
        &stream,
        &[("shell", "touch allowed"), ("shell", "touch asked")],
    );
    done(&stream);

    let session = harness
        .session_until(|session| {
            shell_status(session, "touch allowed") == Some(ToolItemStatus::Completed)
                && shell_status(session, "touch asked") == Some(ToolItemStatus::AwaitingApproval)
        })
        .await;

    assert_eq!(session.live().mode(), PLAN_MODE_ID);
    assert!(workspace.path().join("allowed").exists());
    assert!(!workspace.path().join("asked").exists());
}
