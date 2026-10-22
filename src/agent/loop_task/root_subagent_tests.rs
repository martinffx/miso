use super::harness::{HoldTool, LoopHarness};
use super::root_subagents::CoordinatorFactory;
use super::*;
use crate::agent::projection::{PromptProjection, PromptTurn};
use crate::agent::session_runtime::StartupSessionMode;
use crate::agent::subagents::ChildEvent;
use crate::agent::types::RunOutcome;
use crate::project::Project;
use crate::provider::types::StopReason;
use crate::session_store::SessionStore;
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicUsize, Ordering};

pub(super) struct RootProvider(pub(super) AtomicUsize, pub(super) bool);
impl Provider for RootProvider {
    async fn stream(
        &self,
        _: uuid::Uuid,
        _: &PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        if self.0.fetch_add(1, Ordering::SeqCst) > 0 {
            return futures::future::pending().await;
        }
        let mut events = vec![
            ProviderEvent::ToolCallStarted {
                item_id: "spawn-item".into(),
                call_id: "actual-spawn-call".into(),
                name: "spawn_agent".into(),
            },
            ProviderEvent::ToolCallArgumentsDone {
                item_id: "spawn-item".into(),
                arguments: r#"{"description":"inspection","prompt":"inspect @literal"}"#.into(),
            },
        ];
        if self.1 {
            events.push(ProviderEvent::ToolCallStarted {
                item_id: "commit-item".into(),
                call_id: "commit-call".into(),
                name: "commit".into(),
            });
            events.push(ProviderEvent::ToolCallArgumentsDone {
                item_id: "commit-item".into(),
                arguments: "{}".into(),
            });
        }
        events.push(ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        });
        Box::pin(futures::stream::iter(events))
    }
}
pub(super) struct ChildProvider(
    pub(super) mpsc::UnboundedSender<(uuid::Uuid, CallSettings, PromptProjection)>,
);
impl Provider for ChildProvider {
    async fn stream(
        &self,
        id: uuid::Uuid,
        prompt: &PromptProjection,
        settings: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        self.0.send((id, settings.clone(), prompt.clone())).unwrap();
        Box::pin(
            futures::stream::iter(vec![ProviderEvent::TextDelta("child partial".into())])
                .chain(futures::stream::pending()),
        )
    }
}

struct DeliveryProvider(
    mpsc::UnboundedSender<(PromptProjection, mpsc::UnboundedSender<ProviderEvent>)>,
);
impl Provider for DeliveryProvider {
    async fn stream(
        &self,
        _: uuid::Uuid,
        prompt: &PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.0.send((prompt.clone(), tx)).unwrap();
        Box::pin(futures::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|event| (event, rx))
        }))
    }
}

pub(super) fn terminal_child(parent: uuid::Uuid, outcome: RunOutcome) -> Session {
    use crate::agent::types::{AssignmentProvenance, DelegatedAssignment, DelegationMetadata};

    Session::delegated(
        Default::default(),
        DelegationMetadata::new(
            parent,
            "receipt-unchanged".into(),
            "general".into(),
            None,
            DelegatedAssignment {
                provenance: AssignmentProvenance::DelegatingAssistant,
                text: "inspect".into(),
            },
            "Inspector".into(),
        )
        .settled(outcome),
    )
}

async fn next_delivery_event(
    events: &mut mpsc::UnboundedReceiver<AgentEvent>,
    matches: impl Fn(&AgentEvent) -> bool,
) {
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while let Some(event) = events.recv().await {
            if matches(&event) {
                return;
            }
        }
        panic!("event stream closed before expected boundary");
    })
    .await
    .expect("runtime reached expected event boundary");
}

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
        let store = SessionStore::new(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
        let (mut runtime, session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        let root = session.id();
        runtime.persist(&session).unwrap();
        let catalog = Arc::new(AgentCatalog::default());
        let factory_store = store.clone();
        let factory_catalog = catalog.clone();
        let mut children = RootSubagents::new(
            root,
            Box::new(move |id| {
                SubagentCoordinator::start_with(
                    CoordinatorConfig {
                        delegating_session_id: id,
                        store: factory_store.clone(),
                        catalog: factory_catalog.clone(),
                        limits: ToolLimits::default(),
                        admission: crate::tool::SharedAdmission::new(NonZeroUsize::new(1).unwrap()),
                        max_concurrent: 4,
                        shell_rules:
                            crate::agent::shell_permissions::ShellPermissions::prompt_always(),
                    },
                    |_| async { Ok(Arc::new(RootProvider(AtomicUsize::new(0), false))) },
                )
            }),
        );
        let (child_tx, child_rx) = mpsc::unbounded_channel();
        children.replace_events(child_rx);
        let (calls, mut prompts) = mpsc::unbounded_channel();
        let (commands, input) = mpsc::unbounded_channel();
        let (output, mut events) = mpsc::channel(128);
        let (observed_tx, mut observed) = mpsc::unbounded_channel();
        let drain = tokio::spawn(async move {
            while let Some(event) = events.recv().await {
                observed_tx.send(event).unwrap();
            }
        });
        let run = tokio::spawn(run_agent_loop(
            input,
            output,
            DeliveryProvider(calls),
            CallSettings::default(),
            session,
            runtime,
            PromptModeRegistry::built_in(),
            "code".into(),
            InstructionSet::default(),
            Arc::new(ToolRegistry::default()),
            ToolLimits::default(),
            None,
            Some(catalog),
            Some(children),
            Arc::default(),
            crate::agent::shell_permissions::LoopRules::None,
            None,
        ));
        let busy_stream = if scenario.starts_with("busy") {
            commands
                .send(Command::SubmitComposer {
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
        let (mut child_runtime, _) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
        child_runtime.persist(&child).unwrap();
        if scenario == "cancel" {
            commands.send(Command::Cancel).unwrap();
        }
        if scenario == "switch" {
            commands
                .send(Command::SubmitComposer {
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
        next_delivery_event(&mut observed, |event| matches!(event, AgentEvent::SessionEvent { session_id, event, .. } if *session_id == child_id && matches!(**event, AgentEvent::SessionSnapshot(_)))).await;
        if scenario == "switch" {
            next_delivery_event(&mut observed, |event| matches!(event, AgentEvent::SessionSnapshot(session) if session.id() != root)).await;
            assert!(prompts.try_recv().is_err());
            assert!(
                store
                    .read(root)
                    .unwrap()
                    .session
                    .has_pending_child_results()
            );
            commands
                .send(Command::SubmitComposer {
                    submission_id: uuid::Uuid::new_v4(),
                    text: "new root".into(),
                })
                .unwrap();
            let (prompt, _) =
                tokio::time::timeout(std::time::Duration::from_secs(2), prompts.recv())
                    .await
                    .unwrap()
                    .unwrap();
            assert!(!prompt.turns().iter().any(|turn| matches!(turn, crate::agent::projection::PromptTurn::User { content } if content.contains("Inspector"))));
            commands.send(Command::Shutdown).unwrap();
            run.await.unwrap().unwrap();
            drain.await.unwrap();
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
                child_runtime.persist(&second).unwrap();
                let second_id = second.id();
                child_tx
                    .send(ChildEvent::Finished {
                        delegating_session_id: root,
                        child_session_id: second_id,
                        result: Ok(second),
                    })
                    .unwrap();
                commands
                    .send(Command::SubmitComposer {
                        submission_id: uuid::Uuid::new_v4(),
                        text: "human steering".into(),
                    })
                    .unwrap();
                next_delivery_event(&mut observed, |event| matches!(event, AgentEvent::SessionEvent { session_id, event, .. } if *session_id == second_id && matches!(**event, AgentEvent::SessionSnapshot(_)))).await;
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
                next_delivery_event(&mut observed, |event| matches!(event, AgentEvent::SessionSnapshot(session) if session.has_pending_child_results() && !session.has_active_assistant_turn())).await;
            }
            assert!(prompts.try_recv().is_err());
            commands
                .send(Command::SubmitComposer {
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

        assert!(
            store
                .read(root)
                .unwrap()
                .session
                .has_submitting_child_results()
        );
        commands
            .send(Command::SetModel(
                "openai/delivery-barrier".parse().unwrap(),
            ))
            .unwrap();
        next_delivery_event(&mut observed, |event| matches!(event, AgentEvent::SessionSnapshot(session) if session.settings().model.model() == "delivery-barrier" && session.has_submitting_child_results())).await;
        drop(stream); // No first provider event: retain delivery without retrying.
        next_delivery_event(&mut observed, |event| matches!(event, AgentEvent::SessionSnapshot(session) if session.has_pending_child_results() && !session.has_submitting_child_results())).await;
        assert!(prompts.try_recv().is_err());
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
        next_delivery_event(&mut observed, |event| matches!(event, AgentEvent::SessionEvent { session_id, event, .. } if *session_id == child_id && matches!(**event, AgentEvent::SessionSnapshot(_)))).await;
        assert!(prompts.try_recv().is_err());
        commands
            .send(Command::SubmitComposer {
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
        next_delivery_event(&mut observed, |event| matches!(event, AgentEvent::SessionSnapshot(session) if !session.has_pending_child_results() && !session.has_submitting_child_results() && session.turns().iter().any(|turn| matches!(turn, Turn::DelegatedResult(_))))).await;
        let durable = store.read(root).unwrap().session;
        assert!(!durable.has_pending_child_results() && !durable.has_submitting_child_results());
        commands.send(Command::Shutdown).unwrap();
        run.await.unwrap().unwrap();
        drain.await.unwrap();
    }
}

/// A child result delivered while the root is mid tool-continuation used to be
/// spliced into that continuation's own prompt (`select_child_results` ran
/// unconditionally). It must instead stay hidden until the continuation's turn
/// finalizes, then arrive as its own, later delivery.
#[tokio::test]
async fn deferred_child_result_is_not_spliced_into_a_tool_continuation() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::new(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
    let (runtime, session) = SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
    let root = session.id();
    let factory_store = store.clone();
    let mut children = RootSubagents::new(
        root,
        Box::new(move |id| {
            SubagentCoordinator::start_with(
                CoordinatorConfig {
                    delegating_session_id: id,
                    store: factory_store.clone(),
                    catalog: Arc::new(AgentCatalog::default()),
                    limits: ToolLimits::default(),
                    admission: crate::tool::SharedAdmission::new(NonZeroUsize::new(1).unwrap()),
                    max_concurrent: 4,
                    shell_rules: crate::agent::shell_permissions::ShellPermissions::prompt_always(),
                },
                |_| async { Ok(Arc::new(UnusedProvider)) },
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
    let (commands, input) = mpsc::unbounded_channel();
    let (output, mut events) = mpsc::channel(128);
    let drain = tokio::spawn(async move { while events.recv().await.is_some() {} });

    let run = tokio::spawn(run_agent_loop(
        input,
        output,
        DeliveryProvider(calls),
        CallSettings::default(),
        session,
        runtime,
        PromptModeRegistry::built_in(),
        "code".into(),
        InstructionSet::default(),
        Arc::new(registry),
        ToolLimits::default(),
        None,
        Some(Arc::new(AgentCatalog::default())),
        Some(children),
        Arc::default(),
        crate::agent::shell_permissions::LoopRules::None,
        None,
    ));
    commands
        .send(Command::SubmitComposer {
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
    let (mut child_runtime, _) =
        SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
    child_runtime.persist(&child).unwrap();
    child_tx
        .send(ChildEvent::Finished {
            delegating_session_id: root,
            child_session_id: child_id,
            result: Ok(child),
        })
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !store
            .read(root)
            .unwrap()
            .session
            .has_pending_child_results()
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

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

    commands.send(Command::Shutdown).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(3), run)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    drain.await.unwrap();
}

#[tokio::test]
async fn root_runtime_launches_routes_and_drains_owned_children() {
    for action in ["cancel", "new", "shutdown", "targeted"] {
        let dir = tempfile::tempdir().unwrap();
        let store = SessionStore::new(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
        let (runtime, session) =
            SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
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
        let factory_catalog = catalog.clone();
        let factory_admission = admission.clone();
        let factory_limits = limits.clone();
        let children = RootSubagents::new(
            root,
            Box::new(move |id| {
                let child_provider = child_provider.clone();
                SubagentCoordinator::start_with(
                    CoordinatorConfig {
                        delegating_session_id: id,
                        store: factory_store.clone(),
                        catalog: factory_catalog.clone(),
                        limits: factory_limits.clone(),
                        admission: factory_admission.clone(),
                        max_concurrent: 4,
                        shell_rules:
                            crate::agent::shell_permissions::ShellPermissions::prompt_always(),
                    },
                    move |_| {
                        let provider = child_provider.clone();
                        async move { Ok(provider) }
                    },
                )
            }),
        );
        let mut registry = ToolRegistry::default();
        registry
            .register_all(delegation_tools(&catalog, children.binding()))
            .unwrap();
        let (commands, input) = mpsc::unbounded_channel();
        let (output, mut events) = mpsc::channel(128);
        commands
            .send(Command::SetModel("openai/launch-model".parse().unwrap()))
            .unwrap();
        commands
            .send(Command::SubmitComposer {
                submission_id: uuid::Uuid::new_v4(),
                text: "delegate".into(),
            })
            .unwrap();
        let run = tokio::spawn(run_agent_loop(
            input,
            output,
            RootProvider(AtomicUsize::new(0), false),
            CallSettings::default(),
            session,
            runtime,
            PromptModeRegistry::built_in(),
            "code".into(),
            InstructionSet::default(),
            Arc::new(registry),
            limits,
            Some(admission),
            Some(catalog),
            Some(children),
            Arc::default(),
            crate::agent::shell_permissions::LoopRules::None,
            None,
        ));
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
        assert!(
            !prompt
                .tool_names()
                .iter()
                .any(|name| name == "spawn_agent" || name == "stop_agent")
        );
        let saved = store.read_child(root, child).unwrap().session;
        assert_eq!(
            saved.delegation().unwrap().spawn_tool_call_id,
            "actual-spawn-call"
        );
        // Foreign cancellation must not cancel a running owned child.
        commands
            .send(Command::SessionCommand {
                session_id: uuid::Uuid::new_v4(),
                command: Box::new(Command::Cancel),
            })
            .unwrap();
        let mut saw_foreign_error = false;
        let mut saw_child = false;
        while !saw_foreign_error || !saw_child {
            let event = tokio::time::timeout(std::time::Duration::from_secs(3), events.recv())
                .await
                .unwrap()
                .unwrap();
            match event {
                AgentEvent::SessionEvent {
                    root_session_id,
                    session_id,
                    event,
                } => {
                    assert_eq!(root_session_id, root);
                    if session_id == child && matches!(*event, AgentEvent::SessionSnapshot(_)) {
                        saw_child = true;
                    }
                    if session_id != child && matches!(*event, AgentEvent::Error(_)) {
                        saw_foreign_error = true;
                    }
                }
                AgentEvent::SessionSnapshot(ref snapshot) => {
                    assert!(snapshot.delegation().is_none())
                }
                _ => {}
            }
        }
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
        let command = match action {
            "cancel" => Command::Cancel,
            "new" => Command::SubmitComposer {
                submission_id: uuid::Uuid::new_v4(),
                text: "/clear".into(),
            },
            "shutdown" => Command::Shutdown,
            _ => Command::SessionCommand {
                session_id: child,
                command: Box::new(Command::Cancel),
            },
        };
        commands.send(command).unwrap();
        if action != "shutdown" {
            // Synchronize through a root snapshot after cancellation/transition, then shut down.
            if action != "targeted" {
                loop {
                    let event =
                        tokio::time::timeout(std::time::Duration::from_secs(3), events.recv())
                            .await
                            .unwrap()
                            .unwrap();
                    if let AgentEvent::SessionSnapshot(snapshot) = event
                        && ((action == "cancel"
                            && snapshot.id() == root
                            && !snapshot.is_in_flight())
                            || (action == "new" && snapshot.id() != root))
                    {
                        break;
                    }
                }
            }
            commands.send(Command::Shutdown).unwrap();
        }
        let drain = tokio::spawn(async move { while events.recv().await.is_some() {} });
        tokio::time::timeout(std::time::Duration::from_secs(3), run)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        drain.await.unwrap();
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

struct UnusedProvider;
impl Provider for UnusedProvider {
    async fn stream(
        &self,
        _: uuid::Uuid,
        _: &PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        Box::pin(futures::stream::pending())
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
    let store = SessionStore::new(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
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
                delegating_session_id: id,
                store: factory_store.clone(),
                catalog: factory_catalog.clone(),
                limits: factory_limits.clone(),
                admission: factory_admission.clone(),
                max_concurrent: 4,
                shell_rules: crate::agent::shell_permissions::ShellPermissions::prompt_always(),
            },
            |_: String| async move { Ok::<_, AgentError>(Arc::new(UnusedProvider)) },
        )
    });

    let mode = PromptModeRegistry::built_in().get("code").unwrap().clone();
    let context = || LaunchContext {
        provider: crate::config::ProviderKind::OpenAi,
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
/// `loop_task/tests.rs`, which exercises the pure gate function
/// (`launch_context_stale`) that `run_agent_loop` calls before refreshing.
/// This test also covers the loop's wiring of that gate without a
/// `#[cfg(test)]` counter: every refresh builds a fresh `Arc<ToolRegistry>`
/// into the shared `SpawnBinding`, so the binding's `tools` pointer is an
/// observable "was the launch context rebuilt" signal. It must not change
/// across many deltas and a finalization, and the finalized turn must still
/// assemble correctly end to end with a subagent coordinator wired in.
#[tokio::test]
async fn many_stream_deltas_still_finalize_correctly_with_subagents_wired() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::new(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
    let (runtime, session) = SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
    let root = session.id();
    let children = RootSubagents::new(
        root,
        Box::new(move |id| {
            SubagentCoordinator::start_with(
                CoordinatorConfig {
                    delegating_session_id: id,
                    store: store.clone(),
                    catalog: Arc::new(AgentCatalog::default()),
                    limits: ToolLimits::default(),
                    admission: crate::tool::SharedAdmission::new(NonZeroUsize::new(4).unwrap()),
                    max_concurrent: 4,
                    shell_rules: crate::agent::shell_permissions::ShellPermissions::prompt_always(),
                },
                |_: String| async move { Ok::<_, AgentError>(Arc::new(UnusedProvider)) },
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
    let (commands, input) = mpsc::unbounded_channel();
    let (output, mut events) = mpsc::channel(128);

    let run = tokio::spawn(run_agent_loop(
        input,
        output,
        DeliveryProvider(calls),
        CallSettings::default(),
        session,
        runtime,
        PromptModeRegistry::built_in(),
        "code".into(),
        InstructionSet::default(),
        Arc::new(ToolRegistry::default()),
        ToolLimits::default(),
        None,
        Some(Arc::new(AgentCatalog::default())),
        Some(children),
        Arc::default(),
        crate::agent::shell_permissions::LoopRules::None,
        None,
    ));
    commands
        .send(Command::SubmitComposer {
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
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            if let AgentEvent::SessionSnapshot(session) = events
                .recv()
                .await
                .expect("event stream must not close early")
                && let Some(Turn::Assistant(turn)) = session.turns().last()
                && turn.status() == crate::agent::types::TurnStatus::Finalized
                && turn.response_text() == expected
            {
                return;
            }
        }
    })
    .await
    .expect("delta delivery must complete within the timeout");
    assert_eq!(
        launch_tools(),
        Some(launched_with),
        "unchanged session/model/mode/tool calls must not rebuild the launch context"
    );

    commands.send(Command::Shutdown).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(3), run)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

struct CommitTool {
    definition: crate::tool::ToolDefinition,
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}
#[async_trait::async_trait]
impl crate::tool::Tool for CommitTool {
    fn definition(&self) -> &crate::tool::ToolDefinition {
        &self.definition
    }
    async fn execute(
        &self,
        args: serde_json::Value,
        mut context: crate::tool::ToolContext,
    ) -> Result<crate::tool::ToolOutput, crate::tool::ToolError> {
        context
            .permission(crate::tool::GateRequest::new(args))
            .await?;
        context.cancellation.begin_commit()?;
        self.entered.notify_one();
        self.release.notified().await;
        Ok("committed".into())
    }
}
struct ObservedChild(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);
struct ObservedStream(Arc<tokio::sync::Notify>);
impl futures::Stream for ObservedStream {
    type Item = ProviderEvent;
    fn poll_next(
        self: Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<ProviderEvent>> {
        std::task::Poll::Pending
    }
}
impl Drop for ObservedStream {
    fn drop(&mut self) {
        self.0.notify_one();
    }
}
impl Provider for ObservedChild {
    async fn stream(
        &self,
        _: uuid::Uuid,
        _: &PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        self.1.notify_one();
        Box::pin(ObservedStream(self.0.clone()))
    }
}
#[tokio::test]
async fn root_cancel_reaches_children_before_root_committing_tool_finishes() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::new(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
    let (runtime, session) = SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
    let root = session.id();
    let catalog = Arc::new(AgentCatalog::default());
    let admission = crate::tool::SharedAdmission::new(NonZeroUsize::new(1).unwrap());
    let child_dropped = Arc::new(tokio::sync::Notify::new());
    let child_started = Arc::new(tokio::sync::Notify::new());
    let child_provider = Arc::new(ObservedChild(child_dropped.clone(), child_started.clone()));
    let factory_catalog = catalog.clone();
    let factory_admission = admission.clone();
    let children = RootSubagents::new(
        root,
        Box::new(move |id| {
            let provider = child_provider.clone();
            SubagentCoordinator::start_with(
                CoordinatorConfig {
                    delegating_session_id: id,
                    store: store.clone(),
                    catalog: factory_catalog.clone(),
                    limits: ToolLimits::default(),
                    admission: factory_admission.clone(),
                    max_concurrent: 4,
                    shell_rules: crate::agent::shell_permissions::ShellPermissions::prompt_always(),
                },
                move |_| {
                    let provider = provider.clone();
                    async move { Ok(provider) }
                },
            )
        }),
    );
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
    registry
        .register_all(delegation_tools(&catalog, children.binding()))
        .unwrap();
    let (commands, input) = mpsc::unbounded_channel();
    let (output, mut events) = mpsc::channel(128);
    let drain = tokio::spawn(async move { while events.recv().await.is_some() {} });
    commands
        .send(Command::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "delegate".into(),
        })
        .unwrap();
    let run = tokio::spawn(run_agent_loop(
        input,
        output,
        RootProvider(AtomicUsize::new(0), true),
        CallSettings::default(),
        session,
        runtime,
        PromptModeRegistry::built_in(),
        "code".into(),
        InstructionSet::default(),
        Arc::new(registry),
        ToolLimits::default(),
        Some(admission),
        Some(catalog),
        Some(children),
        Arc::default(),
        crate::agent::shell_permissions::LoopRules::None,
        None,
    ));
    tokio::time::timeout(std::time::Duration::from_secs(3), entered.notified())
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(3), child_started.notified())
        .await
        .unwrap();
    commands.send(Command::Cancel).unwrap();
    let cancelled =
        tokio::time::timeout(std::time::Duration::from_secs(1), child_dropped.notified()).await;
    assert!(!run.is_finished());
    release.notify_one();
    commands.send(Command::Shutdown).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(3), run)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    drain.await.unwrap();
    assert!(
        cancelled.is_ok(),
        "child cancellation waited for root commit cleanup"
    );
}
#[tokio::test]
async fn production_forwarder_preserves_activation_and_late_child_ownership() {
    let first = Session::default();
    let second = Session::default();
    let child = uuid::Uuid::new_v4();
    let late = AgentEvent::SessionEvent {
        root_session_id: first.id(),
        session_id: child,
        event: Box::new(AgentEvent::Error(AgentError::Other("child failure".into()))),
    };
    let (tx, rx) = mpsc::channel(8);
    let (output, mut events) = mpsc::channel(8);
    tx.send(AgentEvent::SessionSnapshot(first.clone()))
        .await
        .unwrap();
    tx.send(AgentEvent::ModeChanged("code".into()))
        .await
        .unwrap();
    tx.send(AgentEvent::SessionSnapshot(second.clone()))
        .await
        .unwrap();
    tx.send(late.clone()).await.unwrap();
    tx.send(AgentEvent::ModeChanged("code".into()))
        .await
        .unwrap();
    drop(tx);
    forward_root_events(rx, output).await;
    assert_eq!(
        events.recv().await,
        Some(AgentEvent::SessionSnapshot(first.clone()))
    );
    assert!(
        matches!(events.recv().await, Some(AgentEvent::SessionEvent {root_session_id, session_id, ..}) if root_session_id == first.id() && session_id == first.id())
    );
    assert_eq!(
        events.recv().await,
        Some(AgentEvent::SessionSnapshot(second.clone()))
    );
    assert_eq!(events.recv().await, Some(late));
    assert!(
        matches!(events.recv().await, Some(AgentEvent::SessionEvent {root_session_id, session_id, ..}) if root_session_id == second.id() && session_id == second.id())
    );
}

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
        _: uuid::Uuid,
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
                name: "spawn_agent".into(),
            });
            let _ = tx.send(ProviderEvent::ToolCallArgumentsDone {
                item_id: "spawn-item".into(),
                arguments: r#"{"description":"inspection","prompt":"inspect"}"#.into(),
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
        id: uuid::Uuid,
        _: &PromptProjection,
        _: &CallSettings,
    ) -> Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>> {
        if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            let _ = self.launched.send(id);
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

/// `/clear` (a `Command::SubmitComposer` built-in) must, at each of the 3 sites it's handled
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

        harness.send(Command::SubmitComposer {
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
                    .events_until(|event| {
                        matches!(event, AgentEvent::SessionSnapshot(session)
                            if session.id() == root
                            && matches!(session.turns().last(), Some(Turn::Assistant(turn))
                                if turn.status() == crate::agent::types::TurnStatus::Streaming))
                    })
                    .await;
            }
            _ => unreachable!(),
        }

        harness.send(Command::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "/clear".into(),
        });

        // Signal reaches the child regardless of whether the root's own
        // scheduler drain has completed: for `idle`, `root_hold` is only
        // released below, so if this resolves, `signal_child_cancellation`
        // did not wait on `cancel_and_drain_scheduler` to finish first.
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
                harness.record(root).turns().last(),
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
                .delegation()
                .unwrap()
                .outcome()
                .cloned()
                .is_none(),
            "child settled before the root's persist ({case})"
        );

        if case == "idle" {
            let root_hold_status =
                harness
                    .record(root)
                    .turns()
                    .iter()
                    .find_map(|turn| match turn {
                        Turn::Assistant(assistant) => {
                            assistant.items().iter().find_map(|item| match item {
                                crate::agent::types::Item::Tool(tool)
                                    if tool.name() == "root_hold" =>
                                {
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

        let new_session = harness
            .events_until(|event| {
                matches!(event, AgentEvent::SessionSnapshot(session) if session.id() != root)
            })
            .await;
        assert!(
            matches!(new_session, AgentEvent::SessionSnapshot(session) if session.turns().is_empty()),
            "{case}"
        );
        assert!(
            matches!(
                harness
                    .record(child)
                    .delegation()
                    .unwrap()
                    .outcome()
                    .cloned(),
                Some(RunOutcome::Cancelled { .. })
            ),
            "{case}"
        );

        harness.send(Command::Shutdown);
        harness.finish().await.unwrap();
    }
}

#[tokio::test]
async fn delegated_session_refuses_a_subagent_coordinator() {
    let dir = tempfile::tempdir().unwrap();
    let store = SessionStore::new(dir.path().into(), Project::from_cwd(dir.path()).unwrap());
    let (runtime, _) = SessionRuntime::start(store.clone(), StartupSessionMode::New).unwrap();
    let child = terminal_child(
        uuid::Uuid::new_v4(),
        RunOutcome::Completed {
            response: "done".into(),
        },
    );
    let catalog = Arc::new(AgentCatalog::default());
    let children = RootSubagents::new(
        child.id(),
        Box::new(move |id| {
            SubagentCoordinator::start_with(
                CoordinatorConfig {
                    delegating_session_id: id,
                    store: store.clone(),
                    catalog: Arc::new(AgentCatalog::default()),
                    limits: ToolLimits::default(),
                    admission: crate::tool::SharedAdmission::new(NonZeroUsize::new(1).unwrap()),
                    max_concurrent: 1,
                    shell_rules: crate::agent::shell_permissions::ShellPermissions::prompt_always(),
                },
                |_| async { Ok(Arc::new(RootProvider(AtomicUsize::new(0), false))) },
            )
        }),
    );
    let (_commands, input) = mpsc::unbounded_channel();
    let (output, _events) = mpsc::channel(8);
    let result = run_agent_loop(
        input,
        output,
        RootProvider(AtomicUsize::new(0), false),
        CallSettings::default(),
        child,
        runtime,
        PromptModeRegistry::built_in(),
        "code".into(),
        InstructionSet::default(),
        Arc::new(ToolRegistry::default()),
        ToolLimits::default(),
        None,
        Some(catalog),
        Some(children),
        Arc::default(),
        crate::agent::shell_permissions::LoopRules::None,
        None,
    )
    .await;
    assert!(matches!(result, Err(AgentError::Config(_))));
}

#[tokio::test]
async fn child_launch_records_the_provider_it_was_asked_for() {
    let (launched, mut launches) = mpsc::unbounded_channel();
    let model = crate::config::ModelId::from_legacy(
        crate::config::ProviderKind::OpenRouter,
        "openai/gpt-5.5",
    );
    let harness = LoopHarness::root_on_model(
        model,
        RootProvider(AtomicUsize::new(0), false),
        Arc::new(ChildProvider(launched)),
    );
    harness.send(Command::SubmitComposer {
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
