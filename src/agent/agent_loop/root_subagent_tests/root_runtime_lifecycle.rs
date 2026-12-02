use super::*;
use crate::agent::subagents::LaunchContext;
use crate::agent::types::Turn;
use crate::provider::types::ProviderEvent;
use crate::tool::SchedulerEvent;
use crate::tool::ToolInvocation;
use std::collections::HashMap;

#[tokio::test]
async fn root_runtime_launches_routes_and_drains_owned_children() {
    for action in ["cancel", "new", "shutdown", "targeted"] {
        let dir = tempfile::tempdir().unwrap();
        let store =
            SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
        let runtime = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
        let mut follower = Follower::attach(runtime.feed_handle());
        let session = follower.session();
        let root = session.id();
        let catalog = Arc::new(AgentCatalog::default());
        let limits = ToolLimits {
            concurrent_tools: NonZeroUsize::new(1).unwrap(),
            ..ToolLimits::default()
        };
        let admission = crate::tool::SharedAdmission::new(NonZeroUsize::new(1).unwrap());
        let mut blocker = Scheduler::with_shared_admission(admission.clone());
        let release_capacity = Arc::new(tokio::sync::Notify::new());
        if action == "cancel" {
            blocker.admit(ToolInvocation::registered(
                0,
                uuid::Uuid::new_v4(),
                Arc::new(CommitTool {
                    definition: crate::tool::ToolDefinition {
                        name: "commit".into(),
                        description: "test".into(),
                        parameters: serde_json::json!({"type":"object"}),
                        eligibility: crate::tool::ToolEligibility::AllModes,
                        scope: crate::tool::ToolScope::AllSessions,
                    },
                    entered: Arc::new(tokio::sync::Notify::new()),
                    release: release_capacity.clone(),
                }),
                serde_json::json!({}),
            ));
            assert!(matches!(
                blocker.next_event().await,
                Some(SchedulerEvent::Prepared { .. })
            ));
            let Some(SchedulerEvent::Started { item_id, .. }) = blocker.next_event().await else {
                panic!("capacity holder did not start");
            };
            blocker.acknowledge_started(item_id);
        }
        let (launched, mut launches) = mpsc::unbounded_channel();
        let child_provider = Arc::new(ChildProvider(launched));
        let factory_store = store.clone();
        let child_feeds = runtime.feed_handle().children();
        let factory_catalog = catalog.clone();
        let factory_admission = admission.clone();
        let factory_limits = limits.clone();
        let children = RootSubagents::new(
            root,
            Box::new(move |id| {
                let child_provider = child_provider.clone();
                SubagentCoordinator::start_with(
                    CoordinatorConfig {
                        env: crate::project::ClientEnv::default(),
                        models: crate::model_catalog::ModelCatalog::empty(),
                        delegating_session_id: id,
                        store: factory_store.clone(),
                        catalog: factory_catalog.clone(),
                        limits: factory_limits.clone(),
                        admission: factory_admission.clone(),
                        max_concurrent: 4,
                        shell_rules:
                            crate::agent::shell_permissions::ShellPermissions::prompt_always(),
                        auto_approval: None,
                    },
                    move |_| {
                        let provider = child_provider.clone();
                        async move { Ok(provider) }
                    },
                    child_feeds.clone(),
                )
            }),
        );
        let mut registry = ToolRegistry::default();
        registry
            .register_all(delegation_tools(&catalog, children.binding()))
            .unwrap();
        let (commands, input) = root_channel(runtime.session().id());
        commands
            .send(Action::SetModel("openai/launch-model".parse().unwrap()))
            .unwrap();
        commands
            .send(Action::SubmitComposer {
                submission_id: uuid::Uuid::new_v4(),
                text: "delegate".into(),
            })
            .unwrap();
        let run = tokio::spawn(run_agent_loop(LoopConfig {
            wiring: LoopWiring {
                admission: Some(admission),
                catalog: Some(catalog),
                subagents: Some(children),
                ..LoopWiring::default()
            },
            settings: CallSettings::on_openai(),
            ..LoopConfig::new(
                input,
                RootProvider(AtomicUsize::new(0), false),
                runtime,
                Arc::new(registry),
            )
        }));
        if action == "cancel" {
            assert!(
                tokio::time::timeout(std::time::Duration::from_millis(50), launches.recv())
                    .await
                    .is_err(),
                "root spawn bypassed shared capacity"
            );
            release_capacity.notify_one();
            assert!(matches!(
                blocker.next_event().await,
                Some(SchedulerEvent::Finished { .. })
            ));
        }
        let (child, settings, prompt) =
            tokio::time::timeout(std::time::Duration::from_secs(3), launches.recv())
                .await
                .unwrap()
                .unwrap();
        assert_eq!(settings.model.model(), "launch-model");
        assert!(!prompt.tool_names().iter().any(|name| name == "subagent"));
        let saved = store.read_child(root, child).unwrap().session;
        assert_eq!(
            saved.delegation().unwrap().spawn_tool_call_id,
            "actual-spawn-call"
        );
        // Foreign cancellation must not cancel a running owned child.
        commands
            .send_to(
                uuid::Uuid::new_v4(),
                Action::Cancel {
                    turn_id: uuid::Uuid::nil(),
                },
            )
            .unwrap();
        assert_eq!(follower.child_started(1).await, child);
        assert!(
            store
                .read_child(root, child)
                .unwrap()
                .session
                .delegation()
                .unwrap()
                .outcome()
                .cloned()
                .is_none()
        );
        match action {
            "cancel" => commands.send(cancel_latest(&follower.session())),
            "new" => commands.send(Action::SubmitComposer {
                submission_id: uuid::Uuid::new_v4(),
                text: "/clear".into(),
            }),
            "shutdown" => commands.send_command(Command::Shutdown),
            _ => {
                // The child's own Feed carries the child; the root's carries only its listing.
                let child_session = follower
                    .child_until(child, |session| !session.turns().is_empty())
                    .await;
                commands.send_to(child, cancel_latest(&child_session))
            }
        }
        .unwrap();
        if action != "shutdown" {
            // Synchronize through a root snapshot after cancellation/transition, then shut down.
            if action != "targeted" {
                follower
                    .session_until_within(std::time::Duration::from_secs(3), |snapshot| {
                        (action == "cancel" && snapshot.id() == root && !snapshot.is_in_flight())
                            || (action == "new" && snapshot.id() != root)
                    })
                    .await;
            }
            commands.send_command(Command::Shutdown).unwrap();
        }
        tokio::time::timeout(std::time::Duration::from_secs(3), run)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(
            matches!(
                store
                    .read_child(root, child)
                    .unwrap()
                    .session
                    .delegation()
                    .unwrap()
                    .outcome()
                    .cloned(),
                Some(RunOutcome::Cancelled { .. })
            ),
            "{action}"
        );
    }
}

/// `RootSubagents.owner` used to be an `Option`, emptied by `.take()` before
/// awaiting the previous owner's shutdown; a failing shutdown left it `None`
/// and a later `.expect("coordinator owner")` panicked. `owner` is now a
/// plain field swapped in with `mem::replace` before that await, so it is
/// always usable across any number of session changes, by construction.
#[tokio::test]
async fn refresh_swaps_owner_before_awaiting_shutdown_and_stays_usable() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
    let catalog = Arc::new(AgentCatalog::default());
    let limits = ToolLimits::default();
    let admission = crate::tool::SharedAdmission::new(NonZeroUsize::new(4).unwrap());

    let factory_store = store.clone();
    let factory_catalog = catalog.clone();
    let factory_admission = admission.clone();
    let factory_limits = limits.clone();
    let factory: CoordinatorFactory = Box::new(move |id| {
        SubagentCoordinator::start_with(
            CoordinatorConfig {
                env: crate::project::ClientEnv::default(),
                models: crate::model_catalog::ModelCatalog::empty(),
                delegating_session_id: id,
                store: factory_store.clone(),
                catalog: factory_catalog.clone(),
                limits: factory_limits.clone(),
                admission: factory_admission.clone(),
                max_concurrent: 4,
                shell_rules: crate::agent::shell_permissions::ShellPermissions::prompt_always(),
                auto_approval: None,
            },
            |_: crate::config::ProviderId| async move { Ok::<_, AgentError>(Arc::new(UnusedProvider)) },
            crate::agent::live_session::attach::ChildFeeds::default(),
        )
    });

    let mode = PromptModeRegistry::built_in().get("code").unwrap().clone();
    let context = || LaunchContext {
        settings: CallSettings::default(),
        tools: Arc::new(ToolRegistry::default()),
        mode: mode.clone(),
        instructions: InstructionSet::default(),
    };

    let first = Session::new();
    let mut children = RootSubagents::new(first.id(), factory);
    assert_eq!(children.delegating_session_id(), first.id());

    // Same session id: no swap.
    children
        .refresh(&first, context(), HashMap::new())
        .await
        .unwrap();
    assert_eq!(children.delegating_session_id(), first.id());

    // Repeated session changes each force a swap-then-shutdown-old-owner cycle.
    // None of them may panic, and `owner` must reflect the latest session
    // immediately afterward.
    for _ in 0..3 {
        let next = Session::new();
        children
            .refresh(&next, context(), HashMap::new())
            .await
            .unwrap();
        assert_eq!(children.delegating_session_id(), next.id());
    }

    // The final owner is still fully usable for the normal cleanup path.
    children.drain().await.unwrap();
    children.shutdown().await.unwrap();
}

/// The launch context used to be rebuilt, and the child binding refreshed,
/// on every single provider stream event — once per streamed token, not just
/// on a real change to session/model/mode/tool-calls. The skip-when-unchanged
/// guarantee itself is now covered deterministically and directly by
/// `launch_context_stale_first_call_and_on_any_generation_change` in
/// `agent_loop/tests/skills_and_settlement.rs`, which exercises the pure gate function
/// (`launch_context_stale`) that `RootSubagents::refresh_if_stale` calls before refreshing.
/// This test also covers the loop's wiring of that gate without a
/// `#[cfg(test)]` counter: every refresh builds a fresh `Arc<ToolRegistry>`
/// into the shared `SpawnBinding`, so the binding's `tools` pointer is an
/// observable "was the launch context rebuilt" signal. It must not change
/// across many deltas and a finalization, and the finalized turn must still
/// assemble correctly end to end with a subagent coordinator wired in.
#[tokio::test]
async fn many_stream_deltas_still_finalize_correctly_with_subagents_wired() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
    let runtime = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let mut follower = Follower::attach(runtime.feed_handle());
    let session = follower.session();
    let root = session.id();
    let children = RootSubagents::new(
        root,
        Box::new(move |id| {
            SubagentCoordinator::start_with(
                CoordinatorConfig {
                    env: crate::project::ClientEnv::default(),
                    models: crate::model_catalog::ModelCatalog::empty(),
                    delegating_session_id: id,
                    store: store.clone(),
                    catalog: Arc::new(AgentCatalog::default()),
                    limits: ToolLimits::default(),
                    admission: crate::tool::SharedAdmission::new(NonZeroUsize::new(4).unwrap()),
                    max_concurrent: 4,
                    shell_rules: crate::agent::shell_permissions::ShellPermissions::prompt_always(),
                    auto_approval: None,
                },
                |_: crate::config::ProviderId| async move {
                    Ok::<_, AgentError>(Arc::new(UnusedProvider))
                },
                crate::agent::live_session::attach::ChildFeeds::default(),
            )
        }),
    );

    let binding = children.binding();
    let launch_tools = move || {
        binding
            .read()
            .unwrap_or_else(|poison| poison.into_inner())
            .as_ref()
            .map(|binding| Arc::as_ptr(&binding.context.tools) as usize)
    };

    let (calls, mut prompts) = mpsc::unbounded_channel();
    let (commands, input) = root_channel(runtime.session().id());

    let run = tokio::spawn(run_agent_loop(LoopConfig {
        wiring: LoopWiring {
            catalog: Some(Arc::new(AgentCatalog::default())),
            subagents: Some(children),
            ..LoopWiring::default()
        },
        ..LoopConfig::new(
            input,
            DeliveryProvider(calls),
            runtime,
            Arc::new(ToolRegistry::default()),
        )
    }));
    commands
        .send(Action::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "start".into(),
        })
        .unwrap();

    let (_, stream) = tokio::time::timeout(std::time::Duration::from_secs(2), prompts.recv())
        .await
        .unwrap()
        .unwrap();
    let launched_with = launch_tools().expect("launch context is bound before the first call");
    const DELTAS: usize = 20;
    let expected: String = (0..DELTAS).map(|i| format!("chunk {i} ")).collect();
    for i in 0..DELTAS {
        stream
            .send(ProviderEvent::TextDelta(format!("chunk {i} ")))
            .unwrap();
    }
    stream
        .send(ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        })
        .unwrap();

    // `Command::Shutdown` is biased ahead of the active stream in the loop's
    // select!, so sending it before the deltas are actually delivered would
    // preempt them. Wait for the finalized turn with the full text first.
    follower
        .session_until_within(std::time::Duration::from_secs(3), |session| {
            matches!(
                session.turns().back().map(|turn| &**turn),
                Some(Turn::Assistant(turn))
                    if turn.status() == crate::agent::types::TurnStatus::Finalized
                        && turn.response_text() == expected
            )
        })
        .await;
    assert_eq!(
        launch_tools(),
        Some(launched_with),
        "unchanged session/model/mode/tool calls must not rebuild the launch context"
    );

    commands.send_command(Command::Shutdown).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(3), run)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

/// A closed child-event channel (the coordinator task exited) must park the loop's
/// child-event arm rather than resolve forever and spin the biased `select!`; a fresh
/// receiver swapped in afterwards delivers again.
#[tokio::test]
async fn closed_child_event_channel_parks_instead_of_resolving() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
    let factory: CoordinatorFactory = Box::new(move |id| {
        SubagentCoordinator::start_with(
            CoordinatorConfig {
                env: crate::project::ClientEnv::default(),
                models: crate::model_catalog::ModelCatalog::empty(),
                delegating_session_id: id,
                store: store.clone(),
                catalog: Arc::new(AgentCatalog::default()),
                limits: ToolLimits::default(),
                admission: crate::tool::SharedAdmission::new(NonZeroUsize::new(1).unwrap()),
                max_concurrent: 1,
                shell_rules: crate::agent::shell_permissions::ShellPermissions::prompt_always(),
                auto_approval: None,
            },
            |_: crate::config::ProviderId| async move { Ok::<_, AgentError>(Arc::new(UnusedProvider)) },
            crate::agent::live_session::attach::ChildFeeds::default(),
        )
    });
    let root = Session::new();
    let mut children = RootSubagents::new(root.id(), factory);

    let (closed_tx, closed_rx) = mpsc::unbounded_channel::<ChildEvent>();
    drop(closed_tx);
    children.replace_events(closed_rx);
    let parked =
        tokio::time::timeout(std::time::Duration::from_millis(50), children.recv_event()).await;
    assert!(parked.is_err(), "a closed channel must not yield an event");

    let (live_tx, live_rx) = mpsc::unbounded_channel();
    children.replace_events(live_rx);
    let child = terminal_child(
        root.id(),
        RunOutcome::Completed {
            response: String::new(),
        },
    );
    live_tx
        .send(ChildEvent::Session {
            delegating_session_id: root.id(),
            session: child.clone(),
        })
        .unwrap();
    match children.recv_event().await {
        ChildEvent::Session { session, .. } => assert_eq!(session.id(), child.id()),
        _ => panic!("expected the swapped-in receiver's event"),
    }

    children.shutdown().await.unwrap();
}
