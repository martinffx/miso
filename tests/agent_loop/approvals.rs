use crate::common::*;
use miso::agent::projection::PromptTurn;
use miso::agent::protocol::{AgentEvent, Command};
use miso::agent::session_runtime::StartupSessionMode;
use miso::agent::types::{CallSettings, ToolItemStatus, Turn, TurnStatus, UserMessage};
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
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("lookup"),
        })
        .unwrap();
    wait_for_snapshot(&mut events, 2000, |session| {
        session
            .turns()
            .iter()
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
    let stored = store.read(session_id).unwrap().session;
    assert_eq!(
        stored.turns().iter().flat_map(provider_tool_items).count(),
        1
    );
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
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("continue"),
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
async fn generic_approval_batch_waits_for_all_gates_without_blocking_ready_work() {
    use miso::tool::{
        GateRequest, Tool, ToolApproval, ToolContext, ToolDefinition, ToolEligibility, ToolError,
        ToolOutput, ToolRegistry, ToolScope,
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
                gate.approval = Some(ToolApproval {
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
            .send(Command::Enqueue {
                submission_id: Uuid::new_v4(),
                message: UserMessage::new("run actions"),
            })
            .unwrap();
        loop {
            let event = tokio::time::timeout(std::time::Duration::from_secs(5), events.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(
                !matches!(event, AgentEvent::ApprovalBatch(Some(_))),
                "batch formed before the last gate"
            );
            if matches!(event, AgentEvent::ToolProgress { progress, .. } if progress.text == "ready work started")
            {
                break;
            }
        }
        assert_eq!(*executions.lock().unwrap(), [3]);
        last_gate.notify_one();
        let batch = wait_for_approval_batch(&mut events).await;
        assert_eq!(batch.calls.len(), 3);
        for (index, call) in batch.calls.iter().enumerate() {
            assert_eq!(call.request.details["index"], index);
            commands
                .send(Command::ToolApproval {
                    tool_item_id: call.tool_item_id,
                    approved: !deny_all && index != 1,
                })
                .unwrap();
        }
        wait_for_snapshot(&mut events, 5000, |session| {
            batch.calls.iter().all(|call| {
                matches!(
                    session.tool_item_status(call.tool_item_id),
                    Some(ToolItemStatus::Approved | ToolItemStatus::Denied)
                )
            })
        })
        .await;
        assert_eq!(*executions.lock().unwrap(), [3]);
        finish_ready.notify_one();
        wait_for_snapshot(&mut events, 5000, |session| {
            provider_tool_items(&session.turns()[1]).iter().any(|tool| {
                tool.call_id() == Some("call_3") && tool.status() == ToolItemStatus::Completed
            })
        })
        .await;
        let early_continuation =
            tokio::time::timeout(std::time::Duration::from_millis(100), async {
                while let Some(event) = events.recv().await {
                    if let AgentEvent::SessionSnapshot(session) = event
                        && session.turns().get(1).and_then(assistant_turn_status)
                            == Some(TurnStatus::Finalized)
                    {
                        return;
                    }
                }
            })
            .await;
        assert!(
            early_continuation.is_err(),
            "continuation bypassed explicit batch confirmation"
        );
        commands.send(Command::ExecuteApprovedTools).unwrap();
        let finished = wait_for_snapshot(&mut events, 5000, |session| {
            session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
        })
        .await;
        assert_eq!(store.read(finished.id()).unwrap().session, finished);
        let tools = provider_tool_items(&finished.turns()[1]);
        assert_eq!(tools[1].status(), ToolItemStatus::Denied);
        assert_eq!(
            tools[4].result().unwrap().code.as_deref(),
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
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("change @context.txt"),
        })
        .unwrap();
    let batch = wait_for_approval_batch(&mut agent.events).await;
    agent
        .commands
        .send(Command::ToolApproval {
            tool_item_id: batch.calls[0].tool_item_id,
            approved: true,
        })
        .unwrap();
    agent.commands.send(Command::ExecuteApprovedTools).unwrap();
    let first = wait_for_snapshot(&mut agent.events, 5000, |session| {
        session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
    })
    .await;
    let Turn::User(user) = &first.turns()[0] else {
        panic!("expected user");
    };
    let before = user.tool_items()[0]
        .result()
        .unwrap()
        .output
        .as_ref()
        .unwrap();
    let tools = provider_tool_items(&first.turns()[1]);
    let after = tools[1].result().unwrap().output.as_ref().unwrap();
    assert_eq!(before.text, "1: before");
    assert_eq!(after.text, "1: after");
    assert!(before.source_sha256.is_some());
    assert!(after.source_sha256.is_some());
    assert_ne!(before.source_sha256, after.source_sha256);
    agent
        .commands
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("read again @context.txt"),
        })
        .unwrap();
    let second = wait_for_snapshot(&mut agent.events, 5000, |session| {
        session.turns().get(3).and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
    })
    .await;
    let Turn::User(user) = &second.turns()[2] else {
        panic!("expected user");
    };
    assert_eq!(
        user.tool_items()[0]
            .result()
            .unwrap()
            .output
            .as_ref()
            .unwrap(),
        after
    );
    assert_eq!(store.read(second.id()).unwrap().session, second);
    agent.shutdown().await;
}
