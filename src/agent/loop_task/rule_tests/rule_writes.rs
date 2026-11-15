use super::*;

// --- T15: the write path ----------------------------------------------------------------------

#[tokio::test]
async fn add_rules_persists_and_permits_next_call() {
    let (mut harness, permissions) = root_with_rules(ShellRules::default(), ShellRules::default());
    assert!(!permits(&permissions, &["make", "all"]));

    harness.send(Command::AddSessionShellRules(vec![
        rule("make *"),
        rule("make  *"),
    ]));
    harness.session_until(snapshot_with_rules(1)).await;

    assert!(permits(&permissions, &["make", "all"]));
    let stored = harness.record(harness.id).await;
    let texts: Vec<_> = stored
        .shell_rules()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        texts,
        ["make *"],
        "the durable record carries the deduplicated rule"
    );

    harness.send(Command::RemoveSessionShellRule(rule("make *")));
    harness.session_until(snapshot_with_rules(0)).await;
    assert!(!permits(&permissions, &["make", "all"]));
    assert!(harness.record(harness.id).await.shell_rules().is_empty());
}

#[tokio::test]
async fn removing_an_absent_rule_changes_nothing() {
    let (mut harness, permissions) = root_with_rules(ShellRules::default(), rules(&["make *"]));
    harness.send(Command::AddSessionShellRules(vec![rule("make *")]));
    harness.session_until(snapshot_with_rules(1)).await;

    harness.send(Command::RemoveSessionShellRule(rule("make")));
    // The no-op sends no snapshot; a following change proves the loop is still serving commands.
    harness.send(Command::AddSessionShellRules(vec![rule("just *")]));
    harness.session_until(snapshot_with_rules(2)).await;
    assert!(permits(&permissions, &["make", "all"]));
    assert!(permits(&permissions, &["just", "build"]));
}

#[tokio::test]
async fn over_bound_add_reports_error_and_keeps_loop_running() {
    let (mut harness, permissions) = root_with_rules(ShellRules::default(), ShellRules::default());
    let too_many: Vec<_> = (0..=MAX_SESSION_PERMISSION_RULES)
        .map(|n| rule(&format!("cmd{n}")))
        .collect();

    harness.send(Command::AddSessionShellRules(too_many));
    let published = harness
        .session_until(|session| session.live().error().is_some())
        .await;
    let error = published.live().error().unwrap();
    assert!(error.to_string().contains("permission rules"), "{error}");
    assert!(!permits(&permissions, &["cmd0"]));

    // The loop is still serving commands, and nothing was stored.
    harness.send(Command::AddSessionShellRules(vec![rule("make *")]));
    harness.session_until(snapshot_with_rules(1)).await;
    assert!(permits(&permissions, &["make", "all"]));
    assert_eq!(
        harness
            .record(harness.id)
            .await
            .shell_rules()
            .iter()
            .count(),
        1
    );
}

#[tokio::test]
async fn add_and_remove_session_rule_while_streaming() {
    let (permissions, writer) = ShellPermissions::new(
        ShellRules::default(),
        ShellRules::default(),
        crate::agent::workspace_scope::WorkspaceScope::for_tests(),
    );
    let (provider, mut streams) = inert();
    let mut harness = LoopHarness::root_with_rules(
        provider,
        Arc::new(inert().0),
        Vec::new(),
        LoopRules::Root {
            reader: permissions.clone(),
            writer,
        },
    );
    harness.send(Command::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: ("hello").into(),
    });
    // The provider call is open and nothing has been streamed: the loop is mid-stream.
    let _stream = tokio::time::timeout(std::time::Duration::from_secs(3), streams.recv())
        .await
        .expect("a provider call starts")
        .expect("stream handle");

    harness.send(Command::AddSessionShellRules(vec![rule("make *")]));
    harness.session_until(snapshot_with_rules(1)).await;
    assert!(permits(&permissions, &["make", "all"]));
    assert_eq!(
        harness
            .record(harness.id)
            .await
            .shell_rules()
            .iter()
            .count(),
        1
    );

    harness.send(Command::RemoveSessionShellRule(rule("make *")));
    harness.session_until(snapshot_with_rules(0)).await;
    assert!(!permits(&permissions, &["make", "all"]));

    harness.send(Command::Shutdown);
    harness.run_ended().await.unwrap();
}
