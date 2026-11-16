use super::*;

// --- T13: the unscoped rule commands -------------------------------------------------------

#[test]
fn session_rule_commands_are_not_wrapped_by_root_scoping() {
    let root = uuid::Uuid::new_v4();
    for command in [
        Command::AddSessionShellRules(vec![rule("make *")]),
        Command::RemoveSessionShellRule(rule("make *")),
    ] {
        // Scoping only carries cancel and approval commands, so a rule command routed through a
        // `SessionCommand` wrapper is dropped rather than applied to some other session.
        assert_eq!(root_scoped_command(root, root, command.clone()), None);
        assert_eq!(
            root_scoped_command(root, uuid::Uuid::new_v4(), command),
            None
        );
    }
}

#[tokio::test]
async fn children_reject_session_rule_commands() {
    let (permissions, writer) = ShellPermissions::new(
        ShellRules::default(),
        rules(&["make *"]),
        crate::agent::workspace_scope::WorkspaceScope::for_tests(),
    );
    let (provider, _streams) = inert();
    let mut child = LoopHarness::child_with_rules(
        "inspect",
        provider,
        Vec::new(),
        ToolLimits::default(),
        permissions.clone(),
    );

    child.send(Command::AddSessionShellRules(vec![rule("just *")]));
    child.send(Command::RemoveSessionShellRule(rule("make *")));
    child.send(Command::Shutdown);
    let finished = child.run_ended().await.expect("child loop ends cleanly");

    assert!(
        finished.shell_rules().is_empty(),
        "a child never stores rules"
    );
    assert!(child.record(child.id).await.shell_rules().is_empty());
    assert!(
        permits(&permissions, &["make", "all"]),
        "live rules are untouched"
    );
    assert!(!permits(&permissions, &["just", "build"]));
    drop(writer);
}

// --- T14: resyncing the live handle ----------------------------------------------------------

#[tokio::test]
async fn resumed_session_rules_are_live_before_first_call() {
    let (dir, store, id) = seeded_store(&["make *"]);
    // A handle built without the stored rules, as if it had gone stale.
    let (permissions, writer) = ShellPermissions::new(
        ShellRules::default(),
        ShellRules::default(),
        crate::agent::workspace_scope::WorkspaceScope::for_tests(),
    );
    assert!(!permits(&permissions, &["make", "all"]));
    let (provider, _streams) = inert();
    let mut harness = LoopHarness::root_resumed_with_rules(
        dir,
        store,
        id,
        provider,
        Arc::new(inert().0),
        Vec::new(),
        LoopRules::Root {
            reader: permissions.clone(),
            writer,
        },
    );

    // Any command that produces a snapshot proves the loop is running past activation.
    harness.send(Command::SetModel("openai/probe".parse().unwrap()));
    harness
        .session_until(|session| session.settings().model.model() == "probe")
        .await;
    assert!(permits(&permissions, &["make", "all"]));
}

#[tokio::test]
async fn new_session_clears_live_session_rules() {
    let (dir, store, id) = seeded_store(&["make *"]);
    let (permissions, writer) = ShellPermissions::new(
        ShellRules::default(),
        rules(&["make *"]),
        crate::agent::workspace_scope::WorkspaceScope::for_tests(),
    );
    let (provider, _streams) = inert();
    let mut harness = LoopHarness::root_resumed_with_rules(
        dir,
        store,
        id,
        provider,
        Arc::new(inert().0),
        Vec::new(),
        LoopRules::Root {
            reader: permissions.clone(),
            writer,
        },
    );
    harness.send(Command::SetModel("openai/probe".parse().unwrap()));
    harness.session_until(snapshot_with_rules(1)).await;
    assert!(permits(&permissions, &["make", "all"]));

    harness.send(Command::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "/clear".into(),
    });
    let fresh = harness.session_until(|session| session.id() != id).await;
    let fresh = fresh;
    assert!(fresh.shell_rules().is_empty());
    assert!(
        !permits(&permissions, &["make", "all"]),
        "rules from the previous session must not leak into the new one"
    );
}

#[tokio::test]
async fn child_loop_never_overwrites_live_rules() {
    let (permissions, _writer) = ShellPermissions::new(
        ShellRules::default(),
        rules(&["make *"]),
        crate::agent::workspace_scope::WorkspaceScope::for_tests(),
    );
    let (provider, _streams) = inert();
    let mut child = LoopHarness::child_with_rules(
        "inspect",
        provider,
        Vec::new(),
        ToolLimits::default(),
        permissions.clone(),
    );
    // The child's own session has no rules; starting it must not clear the root's live rules.
    child.send(Command::SetModel("openai/probe".parse().unwrap()));
    child.session_until(|_| true).await;
    assert!(permits(&permissions, &["make", "all"]));
    child.send(Command::Shutdown);
    child.run_ended().await.unwrap();
    assert!(permits(&permissions, &["make", "all"]));
}
