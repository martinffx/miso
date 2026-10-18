use crate::common::*;
use miso::agent::live_session::StartupSessionMode;
use miso::agent::projection::PromptTurn;
use miso::agent::protocol::{AgentEvent, Command, Decision, DecisionRejection};
use miso::agent::types::{CallSettings, ToolItemStatus, Turn, TurnStatus};
use miso::config::ToolLimits;
use miso::instructions::InstructionSet;
use miso::prompt::PromptModeRegistry;
use miso::provider::types::{ProviderEvent, StopReason};
use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex};
use std::{fs, path::PathBuf};
use tokio::sync::Notify;
use uuid::Uuid;

#[tokio::test]
async fn registered_runtime_tool_persists_continues_and_replays_after_removal() {
    use miso::tool::{
        GateRequest, Tool, ToolContext, ToolDefinition, ToolEligibility, ToolError, ToolOutput,
        ToolRegistry, ToolScope,
    };
    struct RuntimeTool {
        definition: ToolDefinition,
        executions: Arc<std::sync::atomic::AtomicUsize>,
    }
    #[async_trait::async_trait]
    impl Tool for RuntimeTool {
        fn definition(&self) -> &ToolDefinition {
            &self.definition
        }
        async fn execute(
            &self,
            arguments: serde_json::Value,
            mut context: ToolContext,
        ) -> Result<ToolOutput, ToolError> {
            context.permission(GateRequest::new(arguments)).await?;
            self.executions
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok("runtime result".into())
        }
    }
    let root = tempfile::tempdir().unwrap();
    let store = session_store(root.path());
    let (runtime, session) = start_runtime(store.clone(), StartupSessionMode::New);
    let session_id = session.id();
    let executions = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut registry = ToolRegistry::default();
    registry
        .register(Arc::new(RuntimeTool {
            definition: ToolDefinition {
                name: "runtime_lookup".into(),
                description: "lookup".into(),
                parameters: serde_json::json!({"type":"object"}),
                eligibility: ToolEligibility::AllModes,
                scope: ToolScope::AllSessions,
            },
            executions: executions.clone(),
        }))
        .unwrap();
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Finite(vec![
                ProviderEvent::ToolCallStarted {
                    item_id: "runtime_item".into(),
                    call_id: "runtime_call".into(),
                    name: "runtime_lookup".into(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "runtime_item".into(),
                    arguments: "{}".into(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "runtime_item".into(),
                    arguments: "{}".into(),
                },
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
            StreamScript::Finite(vec![ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            }]),
        ],
        observations.clone(),
    );
    let (commands, command_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut events) = tokio::sync::mpsc::channel(64);
    let task = tokio::spawn(miso::agent::loop_task::agent_task_with_modes_and_tools(
        command_rx,
        event_tx,
        provider,
        CallSettings::default(),
        session,
        runtime,
        PromptModeRegistry::built_in(),
        "code".into(),
        InstructionSet::default(),
        Arc::new(registry),
        ToolLimits::default(),
    ));
    commands
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "lookup".into(),
        })
        .unwrap();
    wait_for_snapshot(&mut events, 2000, |session| {
        session
            .turns()
            .iter()
            .map(|turn| &**turn)
            .flat_map(provider_tool_items)
            .any(|tool| {
                tool.name() == "runtime_lookup" && tool.status() == ToolItemStatus::Completed
            })
    })
    .await;
    wait_for_snapshot(&mut events, 2000, |session| {
        !session.has_active_assistant_turn()
    })
    .await;
    let continuation = observations.prompts.lock().unwrap()[1].clone();
    assert!(continuation.iter().any(|turn| matches!(turn,
        PromptTurn::ToolOutput { call_id, output } if call_id == "runtime_call" && output.contains("runtime result")
    )));
    assert_eq!(executions.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(
        observations.tool_names.lock().unwrap()[0],
        ["runtime_lookup"]
    );
    commands.send(Command::Shutdown).unwrap();
    while events.recv().await.is_some() {}
    task.await.unwrap().unwrap();
    flush_store(&store).await;
    let stored = store.read(session_id).unwrap().session;
    assert_eq!(
        stored
            .turns()
            .iter()
            .map(|turn| &**turn)
            .flat_map(provider_tool_items)
            .count(),
        1
    );
    flush_store(&store).await;
    let (runtime, recovered) = start_runtime(store, StartupSessionMode::Resume(session_id));
    assert_eq!(recovered.turns(), stored.turns());
    let replay = ProviderObservations::default();
    let provider = ScriptedProvider::new(vec![StreamScript::Hanging(vec![])], replay.clone());
    let (commands, command_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut events) = tokio::sync::mpsc::channel(64);
    let task = tokio::spawn(miso::agent::loop_task::agent_task_with_modes_and_tools(
        command_rx,
        event_tx,
        provider,
        CallSettings::default(),
        recovered,
        runtime,
        PromptModeRegistry::built_in(),
        "code".into(),
        InstructionSet::default(),
        Arc::new(ToolRegistry::default()),
        ToolLimits::default(),
    ));
    commands
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "continue".into(),
        })
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while replay.prompts.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(replay.tool_names.lock().unwrap()[0].is_empty());
    let replayed = replay.prompts.lock().unwrap()[0].clone();
    for turn in continuation.iter().filter(|turn| {
        matches!(
            turn,
            PromptTurn::ToolCall { .. } | PromptTurn::ToolOutput { .. }
        )
    }) {
        assert!(replayed.contains(turn));
    }
    assert_eq!(executions.load(std::sync::atomic::Ordering::SeqCst), 1);
    commands.send(Command::Shutdown).unwrap();
    while events.recv().await.is_some() {}
    task.await.unwrap().unwrap();
}

#[tokio::test]
async fn approvals_wait_for_all_gates_and_each_decision_takes_effect_on_its_own() {
    use miso::tool::{
        ApprovalRequest, GateRequest, Tool, ToolContext, ToolDefinition, ToolEligibility,
        ToolError, ToolOutput, ToolRegistry, ToolScope,
    };
    use serde_json::json;
    struct RuntimeAction {
        definition: ToolDefinition,
        last_gate: Arc<Notify>,
        finish_ready: Arc<Notify>,
        executions: Arc<Mutex<Vec<u64>>>,
    }
    #[async_trait::async_trait]
    impl Tool for RuntimeAction {
        fn definition(&self) -> &ToolDefinition {
            &self.definition
        }
        async fn execute(
            &self,
            mut arguments: serde_json::Value,
            mut context: ToolContext,
        ) -> Result<ToolOutput, ToolError> {
            let index = arguments["index"].as_u64().unwrap();
            if index == 2 {
                self.last_gate.notified().await;
            }
            if index == 4 {
                return Err(ToolError::failure("runtime_validation", "invalid request"));
            }
            arguments["canonical"] = json!(true);
            let mut gate = GateRequest::new(arguments);
            gate.exclusive_resource = Some(PathBuf::from("shared-runtime-resource"));
            if index < 3 {
                gate.approval = Some(ApprovalRequest {
                    shell: None,
                    title: format!("Review action {index}"),
                    details: json!({"index":index}),
                });
            }
            context.permission(gate).await?;
            self.executions.lock().unwrap().push(index);
            if index == 3 {
                context.report_progress("ready work started".into());
                self.finish_ready.notified().await;
            }
            Ok(ToolOutput {
                text: format!("action {index}"),
                data: Some(Box::new(json!({"value": index}))),
                ui: Some(Box::new(json!({"private_presentation":"ui-only"}))),
                ..ToolOutput::default()
            })
        }
    }
    for deny_all in [false, true] {
        let state = tempfile::tempdir().unwrap();
        let store = session_store(state.path());
        let (runtime, session) = start_runtime(store.clone(), StartupSessionMode::New);
        let last_gate = Arc::new(Notify::new());
        let finish_ready = Arc::new(Notify::new());
        let executions = Arc::new(Mutex::new(Vec::new()));
        let mut registry = ToolRegistry::default();
        registry
            .register(Arc::new(RuntimeAction {
                definition: ToolDefinition {
                    name: "runtime_action".into(),
                    description: "runtime approval".into(),
                    parameters: json!({"type":"object","required":["index"]}),
                    eligibility: ToolEligibility::AllModes,
                    scope: ToolScope::AllSessions,
                },
                last_gate: last_gate.clone(),
                finish_ready: finish_ready.clone(),
                executions: executions.clone(),
            }))
            .unwrap();
        let mut provider_events = Vec::new();
        for index in 0..5 {
            provider_events.push(ProviderEvent::ToolCallStarted {
                item_id: format!("item_{index}"),
                call_id: format!("call_{index}"),
                name: "runtime_action".into(),
            });
            provider_events.push(ProviderEvent::ToolCallArgumentsDone {
                item_id: format!("item_{index}"),
                arguments: json!({"index":index}).to_string(),
            });
        }
        provider_events.push(ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        });
        let observations = ProviderObservations::default();
        let provider = ScriptedProvider::new(
            vec![
                StreamScript::Finite(provider_events),
                StreamScript::Finite(vec![
                    ProviderEvent::TextDelta("continued".into()),
                    ProviderEvent::Done {
                        stop_reason: StopReason::EndTurn,
                    },
                ]),
            ],
            observations.clone(),
        );
        let (commands, command_rx) = tokio::sync::mpsc::unbounded_channel();
        let (event_tx, mut events) = tokio::sync::mpsc::channel(64);
        let task = tokio::spawn(miso::agent::loop_task::agent_task_with_modes_and_tools(
            command_rx,
            event_tx,
            provider,
            CallSettings::default(),
            session,
            runtime,
            PromptModeRegistry::built_in(),
            "code".into(),
            InstructionSet::default(),
            Arc::new(registry),
            ToolLimits {
                concurrent_tools: NonZeroUsize::new(1).unwrap(),
                ..ToolLimits::default()
            },
        ));
        commands
            .send(Command::SubmitComposer {
                submission_id: Uuid::new_v4(),
                text: "run actions".into(),
            })
            .unwrap();
        loop {
            let event = tokio::time::timeout(std::time::Duration::from_secs(5), events.recv())
                .await
                .unwrap()
                .unwrap();
            if let AgentEvent::SessionSnapshot(session) = &event {
                assert!(
                    WaitingApprovals::from_session(session).is_none(),
                    "approvals offered before the last gate"
                );
            }
            if matches!(event, AgentEvent::ToolProgress { progress, .. } if progress.text == "ready work started")
            {
                break;
            }
        }
        assert_eq!(*executions.lock().unwrap(), [3]);
        last_gate.notify_one();
        let waiting = wait_for_awaiting_approvals(&mut events).await;
        assert_eq!(waiting.calls.len(), 3);
        for (index, call) in waiting.calls.iter().enumerate() {
            assert_eq!(call.request.details["index"], index);
            commands
                .send(Command::ToolApproval {
                    tool_item_id: call.tool_item_id,
                    decision: if !deny_all && index != 1 {
                        Decision::Approve { note: None }
                    } else {
                        Decision::Deny { note: None }
                    },
                })
                .unwrap();
        }
        // Each decision took effect on its own: denied calls are settled, approved ones are
        // queued behind the running call (one slot), so nothing else has executed yet.
        wait_for_snapshot(&mut events, 5000, |session| {
            waiting.calls.iter().enumerate().all(|(index, call)| {
                let status = session.tool_item_status(call.tool_item_id);
                if !deny_all && index != 1 {
                    status == Some(ToolItemStatus::Approved)
                } else {
                    status == Some(ToolItemStatus::Denied)
                }
            })
        })
        .await;
        assert_eq!(*executions.lock().unwrap(), [3]);
        finish_ready.notify_one();
        let finished = wait_for_snapshot(&mut events, 5000, |session| {
            session
                .turns()
                .get(1)
                .map(|turn| &**turn)
                .and_then(assistant_turn_status)
                == Some(TurnStatus::Finalized)
        })
        .await;
        flush_store(&store).await;
        assert_eq!(
            store
                .read(finished.id())
                .unwrap()
                .session
                .durable_snapshot(),
            finished.durable_snapshot()
        );
        let tools = provider_tool_items(&finished.turns()[1]);
        assert_eq!(tools[1].status(), ToolItemStatus::Denied);
        assert_eq!(
            tools[4].result().unwrap().code(),
            Some("runtime_validation")
        );
        let mut executed = executions.lock().unwrap().clone();
        executed.sort_unstable();
        assert_eq!(executed, if deny_all { vec![3] } else { vec![0, 2, 3] });
        let prompts = observations.prompts.lock().unwrap().clone();
        assert_eq!(prompts.len(), 2);
        assert!(prompts[1].iter().all(
        |turn| !matches!(turn, PromptTurn::ToolOutput { output, .. } if output.contains("ui-only"))
    ));
        commands.send(Command::Shutdown).unwrap();
        while events.recv().await.is_some() {}
        task.await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn both_read_origins_refresh_contents_and_source_hash_after_shell_mutation() {
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    fs::write(workspace.path().join("context.txt"), "before").unwrap();
    let store = session_store(state.path());
    let mut agent = ShellTestAgent::start(
        &store,
        workspace.path(),
        StartupSessionMode::New,
        vec![
            shell_calls(&[("mutate", "printf after > context.txt")]),
            StreamScript::Finite(vec![
                ProviderEvent::ToolCallStarted {
                    item_id: "read".into(),
                    call_id: "call_read".into(),
                    name: "read".into(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "read".into(),
                    arguments: r#"{"path":"context.txt"}"#.into(),
                },
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
        ],
    );
    agent
        .commands
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "change @context.txt".into(),
        })
        .unwrap();
    let waiting = wait_for_awaiting_approvals(&mut agent.events).await;
    agent
        .commands
        .send(Command::ToolApproval {
            tool_item_id: waiting.calls[0].tool_item_id,
            decision: Decision::Approve { note: None },
        })
        .unwrap();
    let first = wait_for_snapshot(&mut agent.events, 5000, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
    })
    .await;
    let Turn::User(user) = &*first.turns()[0] else {
        panic!("expected user");
    };
    let before = user.tool_items()[0].result().unwrap().output().unwrap();
    let tools = provider_tool_items(&first.turns()[1]);
    let after = tools[1].result().unwrap().output().unwrap();
    assert_eq!(before.text, "1: before");
    assert_eq!(after.text, "1: after");
    assert!(before.source_sha256.is_some());
    assert!(after.source_sha256.is_some());
    assert_ne!(before.source_sha256, after.source_sha256);
    agent
        .commands
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "read again @context.txt".into(),
        })
        .unwrap();
    let second = wait_for_snapshot(&mut agent.events, 5000, |session| {
        session
            .turns()
            .get(3)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
    })
    .await;
    let Turn::User(user) = &*second.turns()[2] else {
        panic!("expected user");
    };
    assert_eq!(
        user.tool_items()[0].result().unwrap().output().unwrap(),
        after
    );
    flush_store(&store).await;
    assert_eq!(
        store.read(second.id()).unwrap().session.durable_snapshot(),
        second.durable_snapshot()
    );
    agent.shutdown().await;
}

#[tokio::test]
async fn an_approved_call_queued_behind_the_only_slot_never_runs_once_the_turn_is_cancelled() {
    use miso::tool::{
        ApprovalRequest, GateRequest, Tool, ToolContext, ToolDefinition, ToolEligibility,
        ToolError, ToolOutput, ToolRegistry, ToolScope,
    };
    use serde_json::json;
    struct SlotHolder {
        definition: ToolDefinition,
        executions: Arc<Mutex<Vec<u64>>>,
    }
    #[async_trait::async_trait]
    impl Tool for SlotHolder {
        fn definition(&self) -> &ToolDefinition {
            &self.definition
        }
        async fn execute(
            &self,
            arguments: serde_json::Value,
            mut context: ToolContext,
        ) -> Result<ToolOutput, ToolError> {
            let index = arguments["index"].as_u64().unwrap();
            let mut gate = GateRequest::new(arguments);
            if index == 1 {
                gate.approval = Some(ApprovalRequest {
                    shell: None,
                    title: "Review action 1".into(),
                    details: json!({"index": 1}),
                });
            }
            context.permission(gate).await?;
            self.executions.lock().unwrap().push(index);
            if index == 0 {
                // Holds the only slot until the turn is cancelled.
                context.report_progress("holding the slot".into());
                context.cancelled().await;
                return Err(ToolError::cancelled());
            }
            Ok("ran".into())
        }
    }

    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let (runtime, session) = start_runtime(store.clone(), StartupSessionMode::New);
    let executions = Arc::new(Mutex::new(Vec::new()));
    let mut registry = ToolRegistry::default();
    registry
        .register(Arc::new(SlotHolder {
            definition: ToolDefinition {
                name: "slot_holder".into(),
                description: "holds a slot".into(),
                parameters: json!({"type":"object","required":["index"]}),
                eligibility: ToolEligibility::AllModes,
                scope: ToolScope::AllSessions,
            },
            executions: executions.clone(),
        }))
        .unwrap();
    let mut provider_events = Vec::new();
    for index in 0..2 {
        provider_events.push(ProviderEvent::ToolCallStarted {
            item_id: format!("item_{index}"),
            call_id: format!("call_{index}"),
            name: "slot_holder".into(),
        });
        provider_events.push(ProviderEvent::ToolCallArgumentsDone {
            item_id: format!("item_{index}"),
            arguments: json!({"index": index}).to_string(),
        });
    }
    provider_events.push(ProviderEvent::Done {
        stop_reason: StopReason::EndTurn,
    });
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(provider_events)],
        ProviderObservations::default(),
    );
    let (commands, command_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut events) = tokio::sync::mpsc::channel(64);
    let task = tokio::spawn(miso::agent::loop_task::agent_task_with_modes_and_tools(
        command_rx,
        event_tx,
        provider,
        CallSettings::default(),
        session,
        runtime,
        PromptModeRegistry::built_in(),
        "code".into(),
        InstructionSet::default(),
        Arc::new(registry),
        ToolLimits {
            concurrent_tools: NonZeroUsize::new(1).unwrap(),
            ..ToolLimits::default()
        },
    ));
    commands
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "run both".into(),
        })
        .unwrap();

    // Call 0 holds the slot while call 1 waits for a decision; the two events can arrive in
    // either order.
    let mut holding = false;
    let mut gated = None;
    while !(holding && gated.is_some()) {
        let event = tokio::time::timeout(std::time::Duration::from_secs(5), events.recv())
            .await
            .unwrap()
            .unwrap();
        match event {
            AgentEvent::ToolProgress { progress, .. } if progress.text == "holding the slot" => {
                holding = true;
            }
            AgentEvent::SessionSnapshot(session) => {
                if let Some(waiting) = WaitingApprovals::from_session(&session) {
                    gated = Some(waiting.calls[0].tool_item_id);
                }
            }
            _ => {}
        }
    }
    let gated = gated.unwrap();

    // Approving starts the call, but the slot is taken, so it queues as Approved.
    commands
        .send(Command::ToolApproval {
            tool_item_id: gated,
            decision: Decision::Approve { note: None },
        })
        .unwrap();
    wait_for_snapshot(&mut events, 5000, |session| {
        session.tool_item_status(gated) == Some(ToolItemStatus::Approved)
    })
    .await;
    assert_eq!(*executions.lock().unwrap(), [0]);

    // Cancelling frees the slot. The queued call must not start into it.
    commands.send(Command::Cancel).unwrap();
    let settled = wait_for_snapshot(&mut events, 5000, |session| {
        session.tool_item_status(gated) == Some(ToolItemStatus::Cancelled)
            && !session.has_open_tool_item()
    })
    .await;
    commands.send(Command::Shutdown).unwrap();
    while events.recv().await.is_some() {}
    task.await.unwrap().unwrap();

    assert_eq!(
        *executions.lock().unwrap(),
        [0],
        "the cancelled call ran after the slot freed"
    );
    flush_store(&store).await;
    assert_eq!(
        store
            .read(settled.id())
            .unwrap()
            .session
            .tool_item_status(gated),
        Some(ToolItemStatus::Cancelled)
    );
}

#[tokio::test]
async fn a_refused_decision_is_correlated_to_its_call_not_reported_as_a_plain_error() {
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let mut agent = ShellTestAgent::start(
        &store,
        workspace.path(),
        StartupSessionMode::New,
        vec![shell_calls(&[("only", "printf ran > ran.txt")])],
    );
    agent
        .commands
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "run it".into(),
        })
        .unwrap();
    let waiting = wait_for_awaiting_approvals(&mut agent.events).await;
    let call = waiting.calls[0].tool_item_id;

    // A call nobody asked about is not waiting.
    let unknown = Uuid::new_v4();
    agent
        .commands
        .send(Command::ToolApproval {
            tool_item_id: unknown,
            decision: Decision::Deny { note: None },
        })
        .unwrap();
    assert_eq!(
        wait_for_rejection(&mut agent.events).await,
        (unknown, DecisionRejection::NotWaiting)
    );

    // Approve it, then try to deny it after it started: the denial is refused.
    agent
        .commands
        .send(Command::ToolApproval {
            tool_item_id: call,
            decision: Decision::Approve { note: None },
        })
        .unwrap();
    agent
        .commands
        .send(Command::ToolApproval {
            tool_item_id: call,
            decision: Decision::Deny { note: None },
        })
        .unwrap();
    assert_eq!(
        wait_for_rejection(&mut agent.events).await,
        (call, DecisionRejection::AlreadyDecided)
    );
    agent.shutdown().await;
}
