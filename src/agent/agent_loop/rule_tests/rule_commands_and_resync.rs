use super::*;

// --- T13: the unscoped rule commands -------------------------------------------------------

#[tokio::test]
async fn session_rule_commands_for_the_root_are_routed_to_the_root() {
    let state = tempfile::tempdir().unwrap();
    let store = crate::session_store::SessionStore::for_test(
        state.path().to_path_buf(),
        crate::project::Project::from_cwd(state.path()).unwrap(),
    );
    let (mut live, view) =
        LiveSession::start_mode(store, crate::agent::live_session::StartupSessionMode::New)
            .unwrap();
    let root = view.observe().id();
    for action in [
        Action::AddSessionShellRules(vec![rule("make *")]),
        Action::RemoveSessionShellRule(rule("make *")),
    ] {
        let routed = route_command(
            None,
            root,
            Command::request(root, action.clone()),
            &mut live,
        )
        .await;

        assert!(matches!(routed, Some(Routed::Action(routed)) if routed == action));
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

    child.send(Action::AddSessionShellRules(vec![rule("just *")]));
    child.send(Action::RemoveSessionShellRule(rule("make *")));
    child.send_command(Command::Shutdown);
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
    harness.send(Action::SetModel("openai/probe".parse().unwrap()));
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
    harness.send(Action::SetModel("openai/probe".parse().unwrap()));
    harness.session_until(snapshot_with_rules(1)).await;
    assert!(permits(&permissions, &["make", "all"]));

    harness.send(Action::SubmitComposer {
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
    child.send(Action::SetModel("openai/probe".parse().unwrap()));
    child.session_until(|_| true).await;
    assert!(permits(&permissions, &["make", "all"]));
    child.send_command(Command::Shutdown);
    child.run_ended().await.unwrap();
    assert!(permits(&permissions, &["make", "all"]));
}
