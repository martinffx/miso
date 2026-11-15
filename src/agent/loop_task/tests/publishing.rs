use super::*;

#[tokio::test]
async fn the_initial_root_snapshot_is_published() {
    use crate::agent::shell_permissions::{ShellPermissions, ShellRules};
    use crate::agent::workspace_scope::WorkspaceScope;
    use crate::auth::{ResolvedAuth, SecretValue};
    use crate::provider::factory::{ProviderPool, build_provider};

    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(
        state.path().to_path_buf(),
        Project::from_cwd(workspace.path()).unwrap(),
    );
    let (runtime, mut view) = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
    let session = view.observe();
    let initial = session.clone();
    let id = session.id();
    let root = Arc::new(
        build_provider(
            &crate::config::Config {
                model: crate::config::ModelId::from_legacy(
                    crate::config::ProviderKind::OpenAi,
                    "openai/gpt-6.1-sol",
                ),
                ..crate::config::Config::default()
            },
            &ResolvedAuth::OpenAiApiKey {
                key: SecretValue::from("root"),
            },
            std::path::Path::new("unused"),
        )
        .unwrap(),
    );
    let providers = ProviderPool::new(
        crate::config::OPENAI_API_KEY_PROVIDER,
        root.clone(),
        std::path::PathBuf::from("unused"),
    );
    let (shell_permissions, rule_writer) = ShellPermissions::new(
        ShellRules::default(),
        ShellRules::default(),
        WorkspaceScope::new(workspace.path().to_path_buf()),
    );
    let (_commands, command_rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(agent_task_with_subagents(
        command_rx,
        root,
        providers,
        std::path::PathBuf::from("unused"),
        CallSettings::default(),
        session,
        runtime,
        PromptModeRegistry::built_in(),
        "code".into(),
        InstructionSet::default(),
        Arc::new(ToolRegistry::default()),
        ToolLimits::default(),
        Arc::new(AgentCatalog::default()),
        1,
        shell_permissions,
        rule_writer,
        Arc::default(),
    ));

    // No command is sent and the session has no turns, so only the startup publish can change it.
    let held = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        view.wait_for(|session| !session.same(&initial)),
    )
    .await
    .expect("the startup snapshot is published");
    assert!(held);
    assert_eq!(view.observe().id(), id);
    task.abort();
}

#[tokio::test]
async fn the_session_is_published_when_the_ui_goes_away_mid_tool() {
    let hold = Arc::new(HoldTool::new("hold"));
    let mut harness = LoopHarness::root(
        HoldToolCallProvider(std::sync::atomic::AtomicUsize::new(0)),
        Arc::new(inert_provider()),
        vec![hold.clone() as Arc<dyn crate::tool::Tool>],
    );
    harness.send(Command::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "call the hold tool".into(),
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), hold.entered.notified())
        .await
        .unwrap();
    harness.drop_view();
    hold.release.notify_one();
    let observed = harness
        .run_ended()
        .await
        .expect("the loop exits when the UI drops its view");

    let tool_status = observed.turns().iter().find_map(|turn| match &**turn {
        Turn::Assistant(assistant) => assistant.items().iter().find_map(|item| match &**item {
            crate::agent::types::Item::Tool(tool) if tool.name() == "hold" => Some(tool.status()),
            _ => None,
        }),
        _ => None,
    });
    assert!(
        matches!(tool_status, Some(status) if status != ToolItemStatus::Running),
        "the last published Session shows the settled tool, got {tool_status:?}"
    );
}

/// A streamed token is one change to the Session, so it is one publish: the UI sees one new
/// version per token and the saver is woken once.
#[tokio::test]
async fn each_streamed_delta_is_published_once() {
    let state = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(
        state.path().into(),
        Project::from_cwd(state.path()).unwrap(),
    );
    let (mut runtime, view) = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
    runtime.update(|session| {
        let id = session
            .create_pending_user_turn(UserMessage::new("hi"))
            .unwrap();
        session.mark_user_turn_ready(id).unwrap();
        session.select_ready_user_turns();
        session.start_assistant_turn().unwrap();
    });
    let mut tools = shell_assembly(Vec::new(), ToolLimits::default());
    let mut work = WorkState::new(Scheduler::new(), false);
    for event in [
        ProviderEvent::TextDelta("a".into()),
        ProviderEvent::ReasoningSummaryDelta {
            provider_id: Some("r".into()),
            delta: "b".into(),
        },
    ] {
        let before = view.observe();
        handle_stream_event(&mut runtime, Some(event), &mut tools, &mut work)
            .await
            .unwrap();
        assert!(!before.same(&view.observe()), "the delta is published");
    }
}

/// Argument and hidden-reasoning deltas that stay under the limit leave the Session untouched
/// once the turn is accepted, so they publish nothing.
#[tokio::test]
async fn tool_argument_and_reasoning_text_deltas_under_the_limit_publish_nothing() {
    let state = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(
        state.path().into(),
        Project::from_cwd(state.path()).unwrap(),
    );
    let (mut runtime, view) = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
    runtime.update(|session| {
        let id = session
            .create_pending_user_turn(UserMessage::new("hi"))
            .unwrap();
        session.mark_user_turn_ready(id).unwrap();
        session.select_ready_user_turns();
        session.start_assistant_turn().unwrap();
    });
    let mut tools = shell_assembly(vec!["shell".into()], ToolLimits::default());
    let mut work = WorkState::new(Scheduler::new(), false);
    handle_stream_event(
        &mut runtime,
        Some(ProviderEvent::ToolCallStarted {
            item_id: "shell-item".into(),
            call_id: "shell-call".into(),
            name: "shell".into(),
        }),
        &mut tools,
        &mut work,
    )
    .await
    .unwrap();
    let published = view.observe();
    for event in [
        ProviderEvent::ToolCallArgumentsDelta {
            item_id: "shell-item".into(),
            delta: r#"{"command""#.into(),
        },
        ProviderEvent::ReasoningTextDelta {
            provider_id: Some("r".into()),
            delta: "thinking".into(),
        },
    ] {
        handle_stream_event(&mut runtime, Some(event), &mut tools, &mut work)
            .await
            .unwrap();
        assert!(
            published.same(&view.observe()),
            "a delta that changes nothing publishes nothing"
        );
    }
}

#[tokio::test]
async fn the_agent_loop_exits_when_the_ui_drops_its_session_view() {
    let mut harness = LoopHarness::root(inert_provider(), Arc::new(inert_provider()), Vec::new());
    harness.drop_view();

    harness
        .run_ended()
        .await
        .expect("the loop ends cleanly once nothing is watching");
}
