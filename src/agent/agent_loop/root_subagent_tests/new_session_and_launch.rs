use super::*;
use crate::agent::types::Turn;
use crate::provider::types::ProviderEvent;
use futures::StreamExt;
use std::pin::Pin;

/// The root's first call always spawns a child and (for the `idle` case)
/// also calls `root_hold`, which keeps the turn `AwaitingToolResponse`. The
/// second call, when reached, is either stalled inside `stream()` itself
/// (`startup`) or handed to the test as a live channel (`stream`).
struct RootScript {
    calls: AtomicUsize,
    hold_root: bool,
    stall_second_call: bool,
    second_call_started: Arc<tokio::sync::Notify>,
    continuations: mpsc::UnboundedSender<mpsc::UnboundedSender<ProviderEvent>>,
}
impl Provider for RootScript {
    async fn stream(
        &self,
        _: &crate::provider::types::CallScope,
        _: &PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        if call == 1 && self.stall_second_call {
            self.second_call_started.notify_one();
            return futures::future::pending().await;
        }
        let (tx, rx) = mpsc::unbounded_channel();
        if call == 0 {
            let _ = tx.send(ProviderEvent::ToolCallStarted {
                item_id: "spawn-item".into(),
                call_id: "spawn-call".into(),
                name: "subagent".into(),
            });
            let _ = tx.send(ProviderEvent::ToolCallArgumentsDone {
                item_id: "spawn-item".into(),
                arguments: r#"{"action":"start","description":"inspection","prompt":"inspect"}"#
                    .into(),
            });
            if self.hold_root {
                let _ = tx.send(ProviderEvent::ToolCallStarted {
                    item_id: "root-hold-item".into(),
                    call_id: "root-hold-call".into(),
                    name: "root_hold".into(),
                });
                let _ = tx.send(ProviderEvent::ToolCallArgumentsDone {
                    item_id: "root-hold-item".into(),
                    arguments: "{}".into(),
                });
            }
            let _ = tx.send(ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            });
        } else {
            let _ = self.continuations.send(tx.clone());
        }
        Box::pin(futures::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|event| (event, rx))
        }))
    }
}

/// The child's only call starts `child_hold` and then leaves the turn open.
struct ChildScript {
    calls: AtomicUsize,
    launched: mpsc::UnboundedSender<uuid::Uuid>,
}
impl Provider for ChildScript {
    async fn stream(
        &self,
        scope: &crate::provider::types::CallScope,
        _: &PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            let _ = self.launched.send(scope.session_id);
            return Box::pin(
                futures::stream::iter(vec![
                    ProviderEvent::ToolCallStarted {
                        item_id: "child-hold-item".into(),
                        call_id: "child-hold-call".into(),
                        name: "child_hold".into(),
                    },
                    ProviderEvent::ToolCallArgumentsDone {
                        item_id: "child-hold-item".into(),
                        arguments: "{}".into(),
                    },
                ])
                .chain(futures::stream::pending()),
            );
        }
        Box::pin(futures::stream::pending())
    }
}

/// `/clear` (a `Action::SubmitComposer` built-in) must, at each of the 3 sites it's handled
/// (startup, idle and mid-stream), signal children, drain the root's own
/// scheduler, persist the root, and only then drain the children — in that
/// order. `SwitchSession` no longer exists (deleted in miso-0ff.26), so
/// `/clear` is the only command that takes this path.
#[tokio::test]
async fn new_session_signals_drains_persists_then_drains_children() {
    for case in ["idle", "startup", "stream"] {
        let root_hold = Arc::new(HoldTool::new("root_hold"));
        let child_hold = Arc::new(HoldTool::new("child_hold"));
        let (continuations_tx, mut continuations) = mpsc::unbounded_channel();
        let second_call_started = Arc::new(tokio::sync::Notify::new());
        let root_provider = RootScript {
            calls: AtomicUsize::new(0),
            hold_root: case == "idle",
            stall_second_call: case == "startup",
            second_call_started: second_call_started.clone(),
            continuations: continuations_tx,
        };
        let (launched_tx, mut launched) = mpsc::unbounded_channel();
        let child_provider = Arc::new(ChildScript {
            calls: AtomicUsize::new(0),
            launched: launched_tx,
        });

        let tools: Vec<Arc<dyn crate::tool::Tool>> = vec![
            root_hold.clone() as Arc<dyn crate::tool::Tool>,
            child_hold.clone() as Arc<dyn crate::tool::Tool>,
        ];
        let mut harness = LoopHarness::root(root_provider, child_provider, tools);
        let root = harness.root;

        harness.send(Action::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "delegate".into(),
        });

        let child = tokio::time::timeout(std::time::Duration::from_secs(2), launched.recv())
            .await
            .unwrap()
            .expect("child provider must be invoked");
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            child_hold.entered.notified(),
        )
        .await
        .unwrap();

        // Establish the code site this case targets before sending /clear,
        // so the command can't race an earlier or later site into handling it.
        match case {
            "idle" => {
                tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    root_hold.entered.notified(),
                )
                .await
                .unwrap();
            }
            "startup" => {
                tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    second_call_started.notified(),
                )
                .await
                .unwrap();
            }
            "stream" => {
                let stream_tx =
                    tokio::time::timeout(std::time::Duration::from_secs(2), continuations.recv())
                        .await
                        .unwrap()
                        .expect("root must start a second call");
                stream_tx
                    .send(ProviderEvent::TextDelta("still working".into()))
                    .unwrap();
                harness
                    .session_until(|session| session.id() == root
                            && matches!(session.turns().back().map(|turn| &**turn), Some(Turn::Assistant(turn))
                                if turn.status() == crate::agent::types::TurnStatus::Streaming))
                    .await;
            }
            _ => unreachable!(),
        }

        harness.send(Action::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "/clear".into(),
        });

        // Signal reaches the child regardless of whether the root's own
        // scheduler drain has completed: for `idle`, `root_hold` is only
        // released below, so if this resolves, `cancel_children`
        // did not wait on `Work::drain` to finish first.
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            child_hold.signalled.notified(),
        )
        .await
        .unwrap();
        if case == "idle" {
            root_hold.release.notify_one();
        }

        // Persist (root turn Interrupted) must land before `drain_children`
        // completes (child still unsettled, no post-/clear snapshot yet).
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            let interrupted = matches!(
                harness.record(root).await.turns().back().map(|turn| &**turn),
                Some(Turn::Assistant(turn))
                    if turn.status() == crate::agent::types::TurnStatus::Interrupted
            );
            if interrupted {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "root was never persisted as interrupted ({case})"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(
            harness
                .record(child)
                .await
                .delegation()
                .unwrap()
                .outcome()
                .cloned()
                .is_none(),
            "child settled before the root's persist ({case})"
        );

        if case == "idle" {
            let root_hold_status = harness
                .record(root)
                .await
                .turns()
                .iter()
                .map(|turn| &**turn)
                .find_map(|turn| match turn {
                    Turn::Assistant(assistant) => {
                        assistant.items().iter().find_map(|item| match &**item {
                            crate::agent::types::Item::Tool(tool) if tool.name() == "root_hold" => {
                                Some(tool.status())
                            }
                            _ => None,
                        })
                    }
                    _ => None,
                });
            assert_eq!(
                root_hold_status,
                Some(crate::agent::types::ToolItemStatus::Completed),
                "a cooperative root tool settles Completed, not Interrupted"
            );
        }

        child_hold.release.notify_one();

        let new_session = harness.session_until(|session| session.id() != root).await;
        assert!(new_session.turns().is_empty(), "{case}");
        assert!(
            matches!(
                harness
                    .record(child)
                    .await
                    .delegation()
                    .unwrap()
                    .outcome()
                    .cloned(),
                Some(RunOutcome::Cancelled { .. })
            ),
            "{case}"
        );

        harness.send_command(Command::Shutdown);
        harness.run_ended().await.unwrap();
    }
}

#[tokio::test]
async fn delegated_session_refuses_a_subagent_coordinator() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
    let child = terminal_child(
        uuid::Uuid::new_v4(),
        RunOutcome::Completed {
            response: "done".into(),
        },
    );
    let runtime = LiveSession::start_child(store.clone(), child.clone()).unwrap();
    let catalog = Arc::new(AgentCatalog::default());
    let children = RootSubagents::new(
        child.id(),
        Box::new(move |id| {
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
                |_| async { Ok(Arc::new(RootProvider(AtomicUsize::new(0), false))) },
                crate::agent::live_session::attach::ChildFeeds::default(),
            )
        }),
    );
    let (_commands, input) = mpsc::unbounded_channel();
    let result = run_agent_loop(LoopConfig {
        wiring: LoopWiring {
            catalog: Some(catalog),
            subagents: Some(children),
            ..LoopWiring::default()
        },
        ..LoopConfig::new(
            input,
            RootProvider(AtomicUsize::new(0), false),
            runtime,
            Arc::new(ToolRegistry::default()),
        )
    })
    .await;
    assert!(matches!(result, Err(AgentError::Config(_))));
}

#[tokio::test]
async fn child_launch_records_the_provider_it_was_asked_for() {
    let (launched, mut launches) = mpsc::unbounded_channel();
    let model = crate::config::ModelId::from_legacy(
        crate::config::ProviderId::new("openrouter").unwrap(),
        "openai/gpt-5.5",
    );
    let harness = LoopHarness::root_on_model(
        model,
        RootProvider(AtomicUsize::new(0), false),
        Arc::new(ChildProvider(launched)),
    );
    harness.send(Action::SubmitComposer {
        submission_id: uuid::Uuid::new_v4(),
        text: "delegate".into(),
    });

    tokio::time::timeout(std::time::Duration::from_secs(3), launches.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        harness.requested_providers(),
        vec!["openrouter".to_string()]
    );
}

/// `/clear` with a coordinator whose channel is closed: signalling the children fails and is
/// published as the Session's error, then draining them fails on the same channel and the loop
/// returns that error instead of starting a new Session.
#[tokio::test]
async fn new_session_with_a_dead_coordinator_publishes_the_error_and_fails_the_loop() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
    let runtime = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let mut follower = Follower::attach(runtime.feed_handle());
    let session = follower.session();
    let root = session.id();
    let catalog = Arc::new(AgentCatalog::default());
    let children = RootSubagents::new(
        root,
        Box::new(move |id| {
            // The coordinator runs on a runtime that never polls it and is then shut down, which
            // drops its request receiver and closes the channel.
            let dead = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            let coordinator = {
                let _entered = dead.enter();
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
                        shell_rules:
                            crate::agent::shell_permissions::ShellPermissions::prompt_always(),
                        auto_approval: None,
                    },
                    |_| async { Ok(Arc::new(RootProvider(AtomicUsize::new(0), false))) },
                    crate::agent::live_session::attach::ChildFeeds::default(),
                )
            };
            dead.shutdown_background();
            coordinator
        }),
    );
    let (commands, input) = root_channel(runtime.session().id());
    commands
        .send(Action::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "/clear".into(),
        })
        .unwrap();
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        run_agent_loop(LoopConfig {
            wiring: LoopWiring {
                catalog: Some(catalog),
                subagents: Some(children),
                ..LoopWiring::default()
            },
            ..LoopConfig::new(
                input,
                RootProvider(AtomicUsize::new(0), false),
                runtime,
                Arc::new(ToolRegistry::default()),
            )
        }),
    )
    .await
    .expect("the loop ends");

    assert!(matches!(&result, Err(AgentError::Other(message)) if message.contains("closed")));
    let published = follower.session();
    assert_eq!(published.id(), root, "no new Session began");
    assert!(
        matches!(published.live().error().map(|e| &**e), Some(AgentError::Other(message)) if message.contains("closed")),
        "the failed cancel is published as the Session's error"
    );
}
