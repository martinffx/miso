use super::*;
use crate::agent::types::Turn;
use crate::provider::types::ProviderEvent;

#[tokio::test]
async fn durable_child_delivery_wakes_once_and_preaccept_failure_waits_for_prompt() {
    for (outcome, scenario) in [
        (
            RunOutcome::Completed {
                response: "answer".into(),
            },
            "idle",
        ),
        (
            RunOutcome::Failed {
                error: "failure".into(),
                incomplete_response: "partial".into(),
            },
            "idle",
        ),
        (
            RunOutcome::Cancelled {
                incomplete_response: "cancelled".into(),
            },
            "idle",
        ),
        (
            RunOutcome::Completed {
                response: "busy answer".into(),
            },
            "busy",
        ),
        (
            RunOutcome::Cancelled {
                incomplete_response: "busy cancelled".into(),
            },
            "busy_cancel",
        ),
        (
            RunOutcome::Completed {
                response: "cancel race".into(),
            },
            "cancel",
        ),
        (
            RunOutcome::Completed {
                response: "switch race".into(),
            },
            "switch",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let store =
            SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
        let fresh = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
        let mut view = Follower::attach(fresh.feed_handle());
        let session = view.session();
        let root = session.id();
        seed(&store, &session);
        drop((fresh, view));
        // The stored root's log is opened for appending, not made again.
        let runtime =
            LiveSession::start_mode(store.clone(), StartupSessionMode::Resume(root)).unwrap();
        let mut follower = Follower::attach(runtime.feed_handle());
        let flush = runtime.flush_handle();
        let catalog = Arc::new(AgentCatalog::default());
        let factory_store = store.clone();
        let factory_catalog = catalog.clone();
        let mut children = RootSubagents::new(
            root,
            Box::new(move |id| {
                SubagentCoordinator::start_with(
                    CoordinatorConfig {
                        env: crate::project::ClientEnv::default(),
                        models: crate::model_catalog::ModelCatalog::empty(),
                        delegating_session_id: id,
                        store: factory_store.clone(),
                        catalog: factory_catalog.clone(),
                        limits: ToolLimits::default(),
                        admission: crate::tool::SharedAdmission::new(NonZeroUsize::new(1).unwrap()),
                        max_concurrent: 4,
                        shell_rules:
                            crate::agent::shell_permissions::ShellPermissions::prompt_always(),
                        auto_approval: None,
                    },
                    |_| async { Ok(Arc::new(RootProvider(AtomicUsize::new(0), false))) },
                    crate::agent::live_session::attach::ChildFeeds::default(),
                )
            }),
        );
        let (child_tx, child_rx) = mpsc::unbounded_channel();
        children.replace_events(child_rx);
        let (calls, mut prompts) = mpsc::unbounded_channel();
        let (commands, input) = root_channel(runtime.session().id());
        let run = tokio::spawn(run_agent_loop(LoopConfig {
            wiring: LoopWiring {
                catalog: Some(catalog),
                subagents: Some(children),
                ..LoopWiring::default()
            },
            settings: CallSettings::on_openai(),
            ..LoopConfig::new(
                input,
                DeliveryProvider(calls),
                runtime,
                Arc::new(ToolRegistry::default()),
            )
        }));
        let busy_stream = if scenario.starts_with("busy") {
            commands
                .send(Action::SubmitComposer {
                    submission_id: uuid::Uuid::new_v4(),
                    text: "working".into(),
                })
                .unwrap();
            let (_, stream) =
                tokio::time::timeout(std::time::Duration::from_secs(2), prompts.recv())
                    .await
                    .unwrap()
                    .unwrap();
            stream
                .send(ProviderEvent::TextDelta("still working".into()))
                .unwrap();
            Some(stream)
        } else {
            None
        };
        let child = terminal_child(root, outcome.clone());
        let child_id = child.id();
        seed(&store, &child);
        if scenario == "cancel" {
            commands.send(cancel_latest(&follower.session())).unwrap();
        }
        if scenario == "switch" {
            commands
                .send(Action::SubmitComposer {
                    submission_id: uuid::Uuid::new_v4(),
                    text: "/clear".into(),
                })
                .unwrap();
        }
        child_tx
            .send(ChildEvent::Finished {
                delegating_session_id: root,
                child_session_id: child_id,
                result: Ok(child.clone()),
            })
            .unwrap();
        // A child of the Session the loop has switched away from is not listed by the new one.
        if scenario != "switch" {
            child_result_taken(&mut follower, child_id).await;
        }
        if scenario == "switch" {
            next_delivery_event(&mut follower, |session| session.id() != root).await;
            assert!(prompts.try_recv().is_err());
            flush.flush().await.unwrap();
            assert!(
                store
                    .read(root)
                    .unwrap()
                    .session
                    .has_pending_child_results()
            );
            commands
                .send_to(
                    follower.session().id(),
                    Action::SubmitComposer {
                        submission_id: uuid::Uuid::new_v4(),
                        text: "new root".into(),
                    },
                )
                .unwrap();
            let (prompt, _) =
                tokio::time::timeout(std::time::Duration::from_secs(2), prompts.recv())
                    .await
                    .unwrap()
                    .unwrap();
            assert!(!prompt.turns().iter().any(|turn| matches!(turn, crate::agent::projection::PromptTurn::User { content } if content.contains("Inspector"))));
            commands.send_command(Command::Shutdown).unwrap();
            run.await.unwrap().unwrap();
            continue;
        }
        if let Some(stream) = busy_stream {
            if scenario == "busy" {
                let second = terminal_child(
                    root,
                    RunOutcome::Completed {
                        response: "second answer".into(),
                    },
                );
                seed(&store, &second);
                let second_id = second.id();
                child_tx
                    .send(ChildEvent::Finished {
                        delegating_session_id: root,
                        child_session_id: second_id,
                        result: Ok(second),
                    })
                    .unwrap();
                commands
                    .send(Action::SubmitComposer {
                        submission_id: uuid::Uuid::new_v4(),
                        text: "human steering".into(),
                    })
                    .unwrap();
                child_result_taken(&mut follower, second_id).await;
            }
            assert!(prompts.try_recv().is_err());
            stream
                .send(ProviderEvent::TextDelta(" finished naturally".into()))
                .unwrap();
            stream
                .send(ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                })
                .unwrap();
        }
        if scenario == "cancel" || matches!(outcome, RunOutcome::Cancelled { .. }) {
            if scenario == "busy_cancel" {
                next_delivery_event(&mut follower, |session| {
                    session.has_pending_child_results() && !session.has_active_assistant_turn()
                })
                .await;
            }
            assert!(prompts.try_recv().is_err());
            commands
                .send(Action::SubmitComposer {
                    submission_id: uuid::Uuid::new_v4(),
                    text: "continue".into(),
                })
                .unwrap();
        }
        let (prompt, stream) =
            tokio::time::timeout(std::time::Duration::from_secs(2), prompts.recv())
                .await
                .unwrap()
                .unwrap();
        assert!(prompt.turns().iter().any(|turn| matches!(turn, crate::agent::projection::PromptTurn::User { content } if content.contains("Inspector"))));
        if scenario == "busy" {
            let inputs: Vec<_> = prompt
                .turns()
                .iter()
                .filter_map(|turn| match turn {
                    crate::agent::projection::PromptTurn::User { content } => {
                        Some(content.as_str())
                    }
                    _ => None,
                })
                .collect();
            let first = inputs
                .iter()
                .position(|text| text.contains("busy answer"))
                .unwrap();
            let second = inputs
                .iter()
                .position(|text| text.contains("second answer"))
                .unwrap();
            assert!(first < second);
            assert!(inputs.iter().any(|text| text.contains("human steering")));
        }

        flush.flush().await.unwrap();
        assert!(
            store
                .read(root)
                .unwrap()
                .session
                .has_submitting_child_results()
        );
        // The model is a runtime setting the Feed does not carry, so the loop's reply to the
        // request is the barrier: it handled the switch after the delivery attempt began.
        let (reply, barrier) = crate::agent::protocol::ReplySender::channel();
        commands
            .send_command(Command::Request {
                request_id: uuid::Uuid::new_v4(),
                session_id: root,
                reply,
                action: Action::SetModel("openai/delivery-barrier".parse().unwrap()),
            })
            .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), barrier)
            .await
            .expect("the loop answers the model switch")
            .unwrap();
        next_delivery_event(&mut follower, |session| {
            session.has_submitting_child_results()
        })
        .await;
        drop(stream); // No first provider event: retain delivery without retrying.
        next_delivery_event(&mut follower, |session| {
            session.has_pending_child_results() && !session.has_submitting_child_results()
        })
        .await;
        assert!(prompts.try_recv().is_err());
        flush.flush().await.unwrap();
        assert!(
            store
                .read(root)
                .unwrap()
                .session
                .has_pending_child_results()
        );
        child_tx
            .send(ChildEvent::Finished {
                delegating_session_id: root,
                child_session_id: child_id,
                result: Ok(child),
            })
            .unwrap();
        child_result_taken(&mut follower, child_id).await;
        assert!(prompts.try_recv().is_err());
        commands
            .send(Action::SubmitComposer {
                submission_id: uuid::Uuid::new_v4(),
                text: "retry".into(),
            })
            .unwrap();
        let (_, stream) = tokio::time::timeout(std::time::Duration::from_secs(2), prompts.recv())
            .await
            .unwrap()
            .unwrap();
        stream
            .send(ProviderEvent::TextDelta("received".into()))
            .unwrap();
        stream
            .send(ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            })
            .unwrap();
        next_delivery_event(&mut follower, |session| {
            !session.has_pending_child_results()
                && !session.has_submitting_child_results()
                && session
                    .turns()
                    .iter()
                    .map(|turn| &**turn)
                    .any(|turn| matches!(turn, Turn::DelegatedResult(_)))
        })
        .await;
        flush.flush().await.unwrap();
        let durable = store.read(root).unwrap().session;
        assert!(!durable.has_pending_child_results() && !durable.has_submitting_child_results());
        commands.send_command(Command::Shutdown).unwrap();
        run.await.unwrap().unwrap();
    }
}

/// A provider failure before the first event of a wake that carries Delegated Results rolls
/// them back to Pending and shows an error that names the delivery. A later wake that also
/// fails leaves the error set.
#[tokio::test]
async fn failed_child_delivery_names_the_delivery_in_the_live_error() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
    let runtime = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let mut follower = Follower::attach(runtime.feed_handle());
    let root = follower.session().id();
    let factory_store = store.clone();
    let mut children = RootSubagents::new(
        root,
        Box::new(move |id| {
            SubagentCoordinator::start_with(
                CoordinatorConfig {
                    env: crate::project::ClientEnv::default(),
                    models: crate::model_catalog::ModelCatalog::empty(),
                    delegating_session_id: id,
                    store: factory_store.clone(),
                    catalog: Arc::new(AgentCatalog::default()),
                    limits: ToolLimits::default(),
                    admission: crate::tool::SharedAdmission::new(NonZeroUsize::new(1).unwrap()),
                    max_concurrent: 4,
                    shell_rules: crate::agent::shell_permissions::ShellPermissions::prompt_always(),
                    auto_approval: None,
                },
                |_| async { Ok(Arc::new(UnusedProvider)) },
                crate::agent::live_session::attach::ChildFeeds::default(),
            )
        }),
    );
    let (child_tx, child_rx) = mpsc::unbounded_channel();
    children.replace_events(child_rx);
    let (calls, mut prompts) = mpsc::unbounded_channel();
    let (commands, input) = root_channel(root);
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
    let provider_error = || {
        ProviderEvent::Error(crate::provider::types::ProviderError::Credential(
            "403 forbidden".into(),
        ))
    };
    let mut fail_wake = async |follower: &mut Follower, child: Session| {
        let id = child.id();
        seed(&store, &child);
        child_tx
            .send(ChildEvent::Finished {
                delegating_session_id: root,
                child_session_id: id,
                result: Ok(child),
            })
            .unwrap();
        child_result_taken(follower, id).await;
        let (_, stream) = tokio::time::timeout(std::time::Duration::from_secs(2), prompts.recv())
            .await
            .unwrap()
            .unwrap();
        stream.send(provider_error()).unwrap();
    };
    let done = |text: &str| RunOutcome::Completed {
        response: text.into(),
    };

    fail_wake(&mut follower, terminal_child(root, done("one"))).await;
    let session = follower
        .session_until_within(std::time::Duration::from_secs(2), |session| {
            session.live().error().is_some() && !session.has_submitting_child_results()
        })
        .await;
    assert_eq!(
        session.live().error().unwrap().to_string(),
        "delivering Subagent results failed: Provider error: 403 forbidden"
    );
    assert!(session.has_pending_child_results());

    fail_wake(&mut follower, terminal_child(root, done("two"))).await;
    let session = follower
        .session_until_within(std::time::Duration::from_secs(2), |session| {
            session.has_pending_child_results() && !session.has_submitting_child_results()
        })
        .await;
    assert!(
        session
            .live()
            .error()
            .unwrap()
            .to_string()
            .starts_with("delivering Subagent results failed")
    );
    assert!(session.has_pending_child_results());

    // A call that carries the user's message as well as the results fails as a plain provider
    // error: the message is not a Subagent result.
    commands
        .send(Action::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "and now?".into(),
        })
        .unwrap();
    let (_, stream) = tokio::time::timeout(std::time::Duration::from_secs(2), prompts.recv())
        .await
        .unwrap()
        .unwrap();
    stream.send(provider_error()).unwrap();
    let session = follower
        .session_until_within(std::time::Duration::from_secs(2), |session| {
            session
                .live()
                .error()
                .is_some_and(|error| !error.to_string().starts_with("delivering"))
                && !session.has_submitting_child_results()
        })
        .await;
    assert_eq!(
        session.live().error().unwrap().to_string(),
        "Provider error: 403 forbidden"
    );
    assert!(session.has_pending_child_results());
    commands.send_command(Command::Shutdown).unwrap();
    run.await.unwrap().unwrap();
}

/// A child result delivered while the root is mid tool-continuation used to be
/// spliced into that continuation's own prompt (`select_child_results` ran
/// unconditionally). It must instead stay hidden until the continuation's turn
/// finalizes, then arrive as its own, later delivery.
#[tokio::test]
async fn deferred_child_result_is_not_spliced_into_a_tool_continuation() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::for_test(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
    let runtime = LiveSession::start_mode(store.clone(), StartupSessionMode::New).unwrap();
    let mut follower = Follower::attach(runtime.feed_handle());
    let session = follower.session();
    let root = session.id();
    let factory_store = store.clone();
    let mut children = RootSubagents::new(
        root,
        Box::new(move |id| {
            SubagentCoordinator::start_with(
                CoordinatorConfig {
                    env: crate::project::ClientEnv::default(),
                    models: crate::model_catalog::ModelCatalog::empty(),
                    delegating_session_id: id,
                    store: factory_store.clone(),
                    catalog: Arc::new(AgentCatalog::default()),
                    limits: ToolLimits::default(),
                    admission: crate::tool::SharedAdmission::new(NonZeroUsize::new(1).unwrap()),
                    max_concurrent: 4,
                    shell_rules: crate::agent::shell_permissions::ShellPermissions::prompt_always(),
                    auto_approval: None,
                },
                |_| async { Ok(Arc::new(UnusedProvider)) },
                crate::agent::live_session::attach::ChildFeeds::default(),
            )
        }),
    );
    let (child_tx, child_rx) = mpsc::unbounded_channel();
    children.replace_events(child_rx);

    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let mut registry = ToolRegistry::default();
    registry
        .register(Arc::new(CommitTool {
            definition: crate::tool::ToolDefinition {
                name: "commit".into(),
                description: "test".into(),
                parameters: serde_json::json!({"type":"object"}),
                eligibility: crate::tool::ToolEligibility::AllModes,
                scope: crate::tool::ToolScope::AllSessions,
            },
            entered: entered.clone(),
            release: release.clone(),
        }))
        .unwrap();

    let (calls, mut prompts) = mpsc::unbounded_channel();
    let (commands, input) = root_channel(runtime.session().id());

    let flush = runtime.flush_handle();
    let run = tokio::spawn(run_agent_loop(LoopConfig {
        wiring: LoopWiring {
            catalog: Some(Arc::new(AgentCatalog::default())),
            subagents: Some(children),
            ..LoopWiring::default()
        },
        ..LoopConfig::new(input, DeliveryProvider(calls), runtime, Arc::new(registry))
    }));
    commands
        .send(Action::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "start".into(),
        })
        .unwrap();

    // Call 1: the root calls the commit tool.
    let (_, stream1) = tokio::time::timeout(std::time::Duration::from_secs(2), prompts.recv())
        .await
        .unwrap()
        .unwrap();
    stream1
        .send(ProviderEvent::ToolCallStarted {
            item_id: "commit-item".into(),
            call_id: "commit-call".into(),
            name: "commit".into(),
        })
        .unwrap();
    stream1
        .send(ProviderEvent::ToolCallArgumentsDone {
            item_id: "commit-item".into(),
            arguments: "{}".into(),
        })
        .unwrap();
    stream1
        .send(ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        })
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), entered.notified())
        .await
        .unwrap();

    // Deliver the child result while the commit tool is still executing, i.e.
    // while the root's turn is AwaitingToolResponse, not yet ready to continue.
    let child = terminal_child(
        root,
        RunOutcome::Completed {
            response: "child answer".into(),
        },
    );
    let child_id = child.id();
    seed(&store, &child);
    child_tx
        .send(ChildEvent::Finished {
            delegating_session_id: root,
            child_session_id: child_id,
            result: Ok(child),
        })
        .unwrap();
    follower
        .session_until_within(
            std::time::Duration::from_secs(2),
            Session::has_pending_child_results,
        )
        .await;
    flush.flush().await.unwrap();
    assert!(
        store
            .read(root)
            .unwrap()
            .session
            .has_pending_child_results()
    );

    // Let the tool finish: the turn becomes ready for continuation.
    release.notify_one();

    // Call 2: the continuation. The deferred result must not appear in it.
    let (prompt2, stream2) =
        tokio::time::timeout(std::time::Duration::from_secs(2), prompts.recv())
            .await
            .unwrap()
            .unwrap();
    assert!(
        !prompt2.turns().iter().any(
            |turn| matches!(turn, PromptTurn::User { content } if content.contains("child answer"))
        ),
        "the deferred child result leaked into the tool continuation's prompt"
    );
    stream2
        .send(ProviderEvent::TextDelta("reaction text".into()))
        .unwrap();
    stream2
        .send(ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        })
        .unwrap();

    // Call 3: the continuation finalized with no active turn and a pending
    // result, so a fresh call delivers it — appended after the reaction, never
    // spliced into it.
    let (prompt3, _stream3) =
        tokio::time::timeout(std::time::Duration::from_secs(2), prompts.recv())
            .await
            .unwrap()
            .unwrap();
    let reaction_index = prompt3
        .turns()
        .iter()
        .position(|turn| matches!(turn, PromptTurn::Assistant { content } if content.contains("reaction text")))
        .expect("reaction text is projected");
    let result_index = prompt3
        .turns()
        .iter()
        .position(
            |turn| matches!(turn, PromptTurn::User { content } if content.contains("child answer")),
        )
        .expect("deferred result is now projected");
    assert!(
        reaction_index < result_index,
        "the model's own reaction must be projected before the result it never saw while generating it"
    );

    commands.send_command(Command::Shutdown).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(3), run)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}
