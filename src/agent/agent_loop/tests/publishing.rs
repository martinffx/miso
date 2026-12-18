use super::*;
use crate::agent::agent_loop::harness::follower::Follower;
use crate::agent::types::ToolItemStatus;
use crate::agent::types::Turn;
use crate::agent::types::UserMessage;
use crate::provider::types::ProviderEvent;

#[tokio::test]
async fn the_loop_start_publishes_the_initial_root_once_with_its_settings() {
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
    let runtime = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
    let mut view = Follower::attach(runtime.feed_handle());
    let session = runtime.session().clone();
    let initial = session.clone();
    let id = session.id();
    let root = Arc::new(
        build_provider(
            &crate::config::Config {
                model: crate::config::ModelId::from_legacy(
                    crate::config::ProviderId::new("openai").unwrap(),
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
        crate::config::ProviderId::new(crate::config::OPENAI_API_KEY_PROVIDER).unwrap(),
        root.clone(),
        std::path::PathBuf::from("unused"),
        &crate::config::Config::default(),
    );
    let (shell_permissions, rule_writer) = ShellPermissions::new(
        ShellRules::default(),
        ShellRules::default(),
        WorkspaceScope::new(workspace.path().to_path_buf()),
    );
    let (_commands, command_rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(agent_task_with_subagents(
        LoopConfig::new(command_rx, root, runtime, Arc::new(ToolRegistry::default())),
        providers,
        std::path::PathBuf::from("unused"),
        Arc::new(AgentCatalog::default()),
        1,
        shell_permissions,
        rule_writer,
    ));

    // No command is sent and the session has no turns, so only the loop start (its settings and
    // mode, one commit) can change it.
    let published = view
        .session_until_within(std::time::Duration::from_secs(2), |session| {
            *session != initial
        })
        .await;
    assert_eq!(published.id(), id);
    task.abort();
}

#[tokio::test]
async fn the_session_is_published_when_the_commands_close_mid_tool() {
    let hold = Arc::new(HoldTool::new("hold"));
    let mut harness = LoopHarness::root(
        HoldToolCallProvider(std::sync::atomic::AtomicUsize::new(0)),
        Arc::new(inert_provider()),
        vec![hold.clone() as Arc<dyn crate::tool::Tool>],
    );
    harness.send(Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "call the hold tool".into(),
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), hold.entered.notified())
        .await
        .unwrap();
    harness.close_commands();
    hold.release.notify_one();
    let observed = harness
        .run_ended()
        .await
        .expect("the loop exits when the command channel closes");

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
/// version per token and nothing is written.
#[tokio::test]
async fn each_streamed_delta_is_published_once() {
    let state = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(
        state.path().into(),
        Project::from_cwd(state.path()).unwrap(),
    );
    let mut runtime = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
    let mut view = Follower::attach(runtime.feed_handle());
    runtime.change(|draft| {
        let id = draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("hi")))
            .unwrap();
        draft.apply_decider(|s| s.mark_user_turn_ready(id)).unwrap();
        draft.apply_certain_decider(|s| s.select_ready_user_turns());
        let delta = draft.session().start_assistant_turn().unwrap();
        draft.stream(&delta).unwrap();
    });
    let mut call = streaming_call(Vec::new()).await;
    for event in [
        ProviderEvent::TextDelta("a".into()),
        ProviderEvent::ReasoningSummaryDelta {
            provider_id: Some("r".into()),
            delta: "b".into(),
        },
    ] {
        let before = view.session();
        call.apply(&mut runtime, Some(event)).unwrap();
        assert!(!before.same(&view.session()), "the delta is published");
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
    let mut runtime = LiveSession::start_mode(store, StartupSessionMode::New).unwrap();
    let mut view = Follower::attach(runtime.feed_handle());
    runtime.change(|draft| {
        let id = draft
            .apply_decider(|s| s.create_pending_user_turn(UserMessage::new("hi")))
            .unwrap();
        draft.apply_decider(|s| s.mark_user_turn_ready(id)).unwrap();
        draft.apply_certain_decider(|s| s.select_ready_user_turns());
        let delta = draft.session().start_assistant_turn().unwrap();
        draft.stream(&delta).unwrap();
    });
    let mut call = streaming_call(vec!["shell".into()]).await;
    call.apply(
        &mut runtime,
        Some(ProviderEvent::ToolCallStarted {
            item_id: "shell-item".into(),
            call_id: "shell-call".into(),
            name: "shell".into(),
        }),
    )
    .unwrap();
    let published = view.session();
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
        call.apply(&mut runtime, Some(event)).unwrap();
        assert!(
            published.same(&view.session()),
            "a delta that changes nothing publishes nothing"
        );
    }
}

#[tokio::test]
async fn the_agent_loop_exits_when_the_command_channel_closes() {
    let mut harness = LoopHarness::root(inert_provider(), Arc::new(inert_provider()), Vec::new());
    harness.close_commands();

    harness
        .run_ended()
        .await
        .expect("the loop ends cleanly once the command channel closes");
}

/// A reasoning item that sits before a tool call is finished after the call is logged. The
/// change reaches the log as an event (not as a delta), so the log replays to what was published.
#[tokio::test]
async fn reasoning_finished_after_a_tool_call_is_logged_replays_to_the_published_session() {
    use crate::agent::types::{Item, ReasoningItemStatus};
    use crate::provider::types::ProviderReasoningItem;

    let hold = Arc::new(HoldTool::new("hold"));
    let (calls_tx, mut calls) = mpsc::unbounded_channel();
    let mut harness = LoopHarness::root(
        ChannelProvider(calls_tx),
        Arc::new(inert_provider()),
        vec![hold.clone() as Arc<dyn crate::tool::Tool>],
    );
    harness.send(Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "think, then call the tool".into(),
    });
    let call = tokio::time::timeout(std::time::Duration::from_secs(2), calls.recv())
        .await
        .unwrap()
        .unwrap();
    call.send(ProviderEvent::ReasoningStarted {
        provider_id: Some("rs_1".into()),
    })
    .unwrap();
    call.send(ProviderEvent::ToolCallStarted {
        item_id: "hold-item".into(),
        call_id: "hold-call".into(),
        name: "hold".into(),
    })
    .unwrap();
    call.send(ProviderEvent::ToolCallArgumentsDone {
        item_id: "hold-item".into(),
        arguments: "{}".into(),
    })
    .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), hold.entered.notified())
        .await
        .unwrap();
    call.send(ProviderEvent::ReasoningDone(ProviderReasoningItem {
        provider_id: Some("rs_1".into()),
        summaries: vec!["thought it through".into()],
        content: Vec::new(),
        encrypted_content: Some("sealed".into()),
    }))
    .unwrap();
    call.send(ProviderEvent::Done {
        stop_reason: crate::provider::types::StopReason::EndTurn,
    })
    .unwrap();
    let published = harness
        .session_until(|session| {
            session.turns().back().is_some_and(|turn| {
                turn.as_assistant().is_some_and(|assistant| {
                    assistant.status() == crate::agent::types::TurnStatus::AwaitingToolResponse
                        && assistant.items().iter().any(|item| {
                            matches!(&**item, Item::Reasoning(reasoning)
                                if reasoning.status() == ReasoningItemStatus::Completed)
                        })
                })
            })
        })
        .await;
    harness.flush().await;

    let replayed = crate::session_store::log::replay_log(&harness.store.log_path(harness.id))
        .unwrap()
        .expect("the turn is in the log");
    assert_eq!(
        replayed.durable_value().unwrap(),
        published.durable_value().unwrap()
    );
    hold.release.notify_one();
}
