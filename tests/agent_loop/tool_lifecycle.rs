use crate::common::*;
use miso::agent::live_session::{LiveSession, StartupSessionMode};
use miso::agent::loop_task::{agent_task_with_modes, agent_task_with_modes_and_shell};
use miso::agent::projection::PromptTurn;
use miso::agent::protocol::{Command, Decision, DecisionRejection};
use miso::agent::shell::ShellOutputChunk;
use miso::agent::types::{CallSettings, ToolItemStatus, TurnStatus, UserMessage};
use miso::config::ToolLimits;
use miso::instructions::InstructionSet;
use miso::prompt::PromptModeRegistry;
use miso::provider::types::{ProviderEvent, StopReason};
use std::{fs, path::PathBuf};
use uuid::Uuid;

#[tokio::test]
async fn plain_text_turn_completes_as_user_and_assistant_turns() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![
            ProviderEvent::TextDelta("hello".to_string()),
            ProviderEvent::TextDelta(" world".to_string()),
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ])],
        ProviderObservations::default(),
    );

    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "test".into(),
        })
        .unwrap();

    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().len() == 2
            && session
                .turns()
                .get(1)
                .map(|turn| &**turn)
                .and_then(assistant_turn_status)
                == Some(TurnStatus::Finalized)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(session.turns().len(), 2);
    assert_eq!(user_turn_text(&session.turns()[0]).as_deref(), Some("test"));
    assert_eq!(
        assistant_turn_text(&session.turns()[1]).as_deref(),
        Some("hello world")
    );
    assert_eq!(
        assistant_turn_status(&session.turns()[1]),
        Some(TurnStatus::Finalized)
    );
}

#[tokio::test]
async fn fragmented_tool_call_is_executed_after_durable_lifecycle_checkpoints() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![
            ProviderEvent::ToolCallStarted {
                item_id: "fc_1".to_string(),
                call_id: "call_1".to_string(),
                name: "read".to_string(),
            },
            ProviderEvent::ToolCallArgumentsDelta {
                item_id: "fc_1".to_string(),
                delta: r#"{"path":"src/"#.to_string(),
            },
            ProviderEvent::ToolCallArgumentsDone {
                item_id: "fc_1".to_string(),
                arguments: r#"{"path":"src/lib.rs"}"#.to_string(),
            },
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ])],
        ProviderObservations::default(),
    );
    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "test".into(),
        })
        .unwrap();

    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::AwaitingToolResponse)
            && provider_tool_items(&session.turns()[1])
                .first()
                .is_some_and(|tool| tool.status() == ToolItemStatus::Completed)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert!(!session.has_open_tool_item());
    let tools = provider_tool_items(&session.turns()[1]);
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].provider_item_id(), Some("fc_1"));
    assert_eq!(tools[0].call_id(), "call_1");
    assert_eq!(tools[0].name(), "read");
    assert_eq!(tools[0].input(), r#"{"path":"src/lib.rs"}"#);
    assert_eq!(tools[0].status(), ToolItemStatus::Completed);
    assert!(tools[0].output().is_some());
    assert_eq!(
        assistant_turn_status(&session.turns()[1]),
        Some(TurnStatus::AwaitingToolResponse)
    );
    flush_store(&store).await;
    let persisted = store.read(session.id()).unwrap();
    assert_eq!(
        provider_tool_items(&persisted.session.turns()[1])[0].status(),
        ToolItemStatus::Completed
    );
}

#[tokio::test]
async fn settled_provider_tool_calls_start_one_native_continuation() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Finite(vec![
                ProviderEvent::ToolCallStarted {
                    item_id: "fc_1".to_string(),
                    call_id: "call_1".to_string(),
                    name: "read".to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "fc_1".to_string(),
                    arguments: r#"{"path":"src/lib.rs"}"#.to_string(),
                },
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
            StreamScript::Finite(vec![
                ProviderEvent::ToolCallStarted {
                    item_id: "fc_2".to_string(),
                    call_id: "call_2".to_string(),
                    name: "read".to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "fc_2".to_string(),
                    arguments: r#"{"path":"README.md"}"#.to_string(),
                },
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
            StreamScript::Finite(vec![
                ProviderEvent::TextDelta("continued".to_string()),
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
        ],
        observations.clone(),
    );
    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());
    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "test".into(),
        })
        .unwrap();

    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
            && assistant_turn_text(&session.turns()[1]).as_deref() == Some("continued")
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(session.turns().len(), 2);
    assert_eq!(observations.prompts.lock().unwrap().len(), 3);
    assert!(matches!(
        observations.prompts.lock().unwrap()[2].as_slice(),
        [
            PromptTurn::User { content },
            PromptTurn::ToolCall { call_id: first_call_id, name: first_name, .. },
            PromptTurn::ToolOutput { call_id: first_output_call_id, .. },
            PromptTurn::ToolCall { call_id: second_call_id, name: second_name, .. },
            PromptTurn::ToolOutput { call_id: second_output_call_id, .. },
        ] if content == "test"
            && first_call_id == "call_1"
            && first_name == "read"
            && first_output_call_id == "call_1"
            && second_call_id == "call_2"
            && second_name == "read"
            && second_output_call_id == "call_2"
    ));
}

#[tokio::test]
async fn approved_shell_call_executes_then_starts_native_continuation() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Finite(vec![
                ProviderEvent::ToolCallStarted {
                    item_id: "shell_1".to_string(),
                    call_id: "call_shell".to_string(),
                    name: "shell".to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "shell_1".to_string(),
                    arguments: r#"{"timeout_ms":120000,"command":"printf shell-ok; sleep 0.1"}"#
                        .to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "shell_1".to_string(),
                    arguments: r#"{"timeout_ms":120000,"command":"printf shell-ok; sleep 0.1"}"#
                        .to_string(),
                },
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
            StreamScript::Finite(vec![
                ProviderEvent::TextDelta("continued".to_string()),
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
        ],
        observations.clone(),
    );
    let settings = CallSettings::default();
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let handle = tokio::spawn(agent_task_with_modes_and_shell(
        cmd_rx,
        event_tx,
        provider,
        settings,
        session,
        runtime,
        PromptModeRegistry::built_in(),
        "code".to_string(),
        InstructionSet::default(),
        workspace.path().to_path_buf(),
        PathBuf::from("/bin/sh"),
        ToolLimits::default(),
    ));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "run command".into(),
        })
        .unwrap();
    let awaiting = wait_for_snapshot(&mut event_rx, 500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::AwaitingToolResponse)
            && provider_tool_items(&session.turns()[1])
                .first()
                .is_some_and(|tool| tool.status() == ToolItemStatus::AwaitingApproval)
    })
    .await;
    let tool_item_id = provider_tool_items(&awaiting.turns()[1])[0].id();
    let approval = WaitingApprovals::from_session(&awaiting).expect("the call is waiting");
    assert_eq!(
        approval.calls[0].request.details["workspace_root"],
        workspace.path().display().to_string()
    );
    assert_eq!(approval.calls[0].request.details["shell"], "/bin/sh");
    assert_eq!(approval.calls.len(), 1);
    assert_eq!(approval.calls[0].tool_item_id, tool_item_id);
    assert_eq!(
        approval.calls[0].request.details["command"],
        "printf shell-ok; sleep 0.1"
    );
    assert_eq!(approval.calls[0].request.details["timeout_ms"], 120_000);

    cmd_tx
        .send(Command::ToolApproval {
            tool_item_id,
            decision: Decision::Approve { note: None },
        })
        .unwrap();

    let live_output = wait_for_shell_output(&mut event_rx, tool_item_id).await;
    assert!(
        live_output
            .iter()
            .any(|chunk| matches!(chunk, ShellOutputChunk::Stdout(output) if output == "shell-ok"))
    );

    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
            && assistant_turn_text(&session.turns()[1]).as_deref() == Some("continued")
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    let tool = &provider_tool_items(&session.turns()[1])[0];
    assert_eq!(tool.status(), ToolItemStatus::Completed);
    assert_eq!(
        tool.input(),
        r#"{"timeout_ms":120000,"command":"printf shell-ok; sleep 0.1"}"#
    );
    assert_eq!(
        tool.result()
            .unwrap()
            .output()
            .unwrap()
            .data
            .as_ref()
            .unwrap()["stdout"],
        "shell-ok"
    );
    assert!(matches!(
        observations.prompts.lock().unwrap()[1].as_slice(),
        [
            PromptTurn::User { content },
            PromptTurn::ToolCall { call_id, name, .. },
            PromptTurn::ToolOutput { call_id: output_call_id, .. },
        ] if content == "run command"
            && call_id == "call_shell"
            && name == "shell"
            && output_call_id == "call_shell"
    ));

    flush_store(&store).await;
    let persisted = store.read(session.id()).unwrap();
    flush_store(&store).await;
    let (_runtime, restored_view) =
        LiveSession::start(store, StartupSessionMode::Resume(session.id())).unwrap();
    let restored = restored_view.observe();
    let persisted_tool = &provider_tool_items(&persisted.session.turns()[1])[0];
    let restored_tool = &provider_tool_items(&restored.turns()[1])[0];
    assert_eq!(persisted_tool, restored_tool);
    assert_eq!(restored_tool.status(), ToolItemStatus::Completed);
}

#[tokio::test]
async fn duplicate_shell_completions_keep_first_arguments_without_user_errors() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let mut events = Vec::new();
    for (id, command) in [
        ("first", "printf first >> executions.txt"),
        ("valid", "printf shell-ok; printf shell-error >&2; exit 7"),
    ] {
        events.push(ProviderEvent::ToolCallStarted {
            item_id: id.to_string(),
            call_id: format!("call_{id}"),
            name: "shell".to_string(),
        });
        events.push(ProviderEvent::ToolCallArgumentsDone {
            item_id: id.to_string(),
            arguments: serde_json::json!({"command": command}).to_string(),
        });
    }
    events.push(ProviderEvent::ToolCallArgumentsDone {
        item_id: "first".to_string(),
        arguments: r#"{"command":"printf replaced >> executions.txt"}"#.to_string(),
    });
    events.push(ProviderEvent::ToolCallArgumentsDone {
        item_id: "first".into(),
        arguments: serde_json::json!({"command":"printf first >> executions.txt"}).to_string(),
    });
    events.push(ProviderEvent::Done {
        stop_reason: StopReason::EndTurn,
    });
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Finite(events),
            StreamScript::Finite(vec![
                ProviderEvent::TextDelta("continued".to_string()),
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
        ],
        observations.clone(),
    );
    let settings = CallSettings::default();
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let handle = tokio::spawn(agent_task_with_modes_and_shell(
        cmd_rx,
        event_tx,
        provider,
        settings,
        session,
        runtime,
        PromptModeRegistry::built_in(),
        "code".to_string(),
        InstructionSet::default(),
        workspace.path().to_path_buf(),
        PathBuf::from("/bin/sh"),
        ToolLimits::default(),
    ));
    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "run commands".into(),
        })
        .unwrap();
    let waiting = wait_for_awaiting_approvals(&mut event_rx).await;
    assert_eq!(waiting.calls.len(), 2);
    assert_eq!(
        waiting.calls[0].request.details["command"],
        "printf first >> executions.txt"
    );
    cmd_tx
        .send(Command::ToolApproval {
            tool_item_id: waiting.calls[0].tool_item_id,
            decision: Decision::Approve { note: None },
        })
        .unwrap();
    assert_eq!(
        waiting.calls[1].request.details["command"],
        "printf shell-ok; printf shell-error >&2; exit 7"
    );
    cmd_tx
        .send(Command::ToolApproval {
            tool_item_id: waiting.calls[1].tool_item_id,
            decision: Decision::Approve { note: None },
        })
        .unwrap();
    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
            && assistant_turn_text(&session.turns()[1]).as_deref() == Some("continued")
    })
    .await;
    drop(cmd_tx);
    handle.await.unwrap().unwrap();

    let tools = provider_tool_items(&session.turns()[1]);
    assert_eq!(tools.len(), 2);
    assert_eq!(tools[0].status(), ToolItemStatus::Completed);
    assert_eq!(tools[1].status(), ToolItemStatus::Completed);
    assert_eq!(
        tools[1]
            .result()
            .unwrap()
            .output()
            .unwrap()
            .data
            .as_ref()
            .unwrap()["stdout"],
        "shell-ok"
    );
    assert_eq!(
        fs::read_to_string(workspace.path().join("executions.txt")).unwrap(),
        "first"
    );
    flush_store(&store).await;
    let stored = store.read(session.id()).unwrap();
    assert_eq!(provider_tool_items(&stored.session.turns()[1]), tools);
    let prompts = observations.prompts.lock().unwrap();
    assert_eq!(prompts.len(), 2);
    let outputs = prompts[1]
        .iter()
        .filter_map(|turn| match turn {
            PromptTurn::ToolOutput { call_id, .. } => Some(call_id.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(outputs, ["call_first", "call_valid"]);
    let result = tools[1].result().unwrap().output().unwrap();
    let data = result.data.as_ref().unwrap();
    assert_eq!(data["stderr"], "shell-error");
    assert_eq!(data["exit_code"], 7);
    let projected = prompts[1]
        .iter()
        .find_map(|turn| match turn {
            PromptTurn::ToolOutput { call_id, output } if call_id == "call_valid" => Some(output),
            _ => None,
        })
        .unwrap();
    assert_eq!(projected, &data.to_string());
}

#[tokio::test]
async fn approval_persistence_failure_blocks_execution_and_retry_executes_once() {
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let marker = workspace.path().join("executions");
    let store = session_store(state.path());
    let mut agent = ShellTestAgent::start(
        &store,
        workspace.path(),
        StartupSessionMode::New,
        vec![shell_calls(&[("retry", "printf retry >> executions")])],
    );
    agent
        .commands
        .send(Command::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "run command".into(),
        })
        .unwrap();
    let waiting = wait_for_awaiting_approvals(&mut agent.events).await;
    let tool_item_id = waiting.calls[0].tool_item_id;
    let session_id = agent.observations.session_ids.lock().unwrap()[0];

    // Preserve the durable record while a regular file blocks writes to its directory.
    let project_dir = store
        .session_path(session_id)
        .parent()
        .unwrap()
        .to_path_buf();
    let backup = project_dir.with_extension("backup");
    fs::rename(&project_dir, &backup).unwrap();
    fs::write(&project_dir, "block session persistence").unwrap();
    agent
        .commands
        .send(Command::ToolApproval {
            tool_item_id,
            decision: Decision::Approve { note: None },
        })
        .unwrap();
    assert_eq!(
        wait_for_rejection(&mut agent.events).await,
        (tool_item_id, DecisionRejection::SaveFailed)
    );
    // A failed save releases nothing: the call is still waiting and never ran.
    agent.assert_no_execution(&marker).await;

    fs::remove_file(&project_dir).unwrap();
    fs::rename(&backup, &project_dir).unwrap();
    flush_store(&store).await;
    assert_eq!(
        store
            .read(session_id)
            .unwrap()
            .session
            .tool_item_status(tool_item_id),
        Some(ToolItemStatus::AwaitingApproval)
    );
    agent
        .commands
        .send(Command::ToolApproval {
            tool_item_id,
            decision: Decision::Approve { note: None },
        })
        .unwrap();
    wait_for_snapshot(&mut agent.events, 500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
    })
    .await;
    assert_eq!(agent.observations.prompts.lock().unwrap().len(), 2);
    agent.shutdown().await;
    assert_eq!(fs::read_to_string(marker).unwrap(), "retry");
    flush_store(&store).await;
    assert_eq!(
        store
            .read(session_id)
            .unwrap()
            .session
            .tool_item_status(tool_item_id),
        Some(ToolItemStatus::Completed)
    );
}

#[tokio::test]
async fn each_shell_decision_takes_effect_without_a_confirm_step() {
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let marker = workspace.path().join("executions");
    let store = session_store(state.path());
    let mut agent = ShellTestAgent::start(
        &store,
        workspace.path(),
        StartupSessionMode::New,
        vec![shell_calls(&[
            ("first", "printf first >> executions"),
            ("second", "printf second >> executions"),
        ])],
    );
    agent
        .commands
        .send(Command::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "run commands".into(),
        })
        .unwrap();
    let waiting = wait_for_awaiting_approvals(&mut agent.events).await;
    agent.assert_no_execution(&marker).await;

    // Approving the first call runs it at once while its sibling still waits.
    agent
        .commands
        .send(Command::ToolApproval {
            tool_item_id: waiting.calls[0].tool_item_id,
            decision: Decision::Approve { note: None },
        })
        .unwrap();
    let midway = wait_for_snapshot(&mut agent.events, 500, |session| {
        session.tool_item_status(waiting.calls[0].tool_item_id) == Some(ToolItemStatus::Completed)
    })
    .await;
    assert_eq!(
        midway.tool_item_status(waiting.calls[1].tool_item_id),
        Some(ToolItemStatus::AwaitingApproval)
    );
    assert_eq!(fs::read_to_string(&marker).unwrap(), "first");
    assert_eq!(agent.observations.prompts.lock().unwrap().len(), 1);

    // The last decision settles the response, which continues without any further command.
    agent
        .commands
        .send(Command::ToolApproval {
            tool_item_id: waiting.calls[1].tool_item_id,
            decision: Decision::Approve { note: None },
        })
        .unwrap();
    let session = wait_for_snapshot(&mut agent.events, 500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
    })
    .await;
    assert_eq!(agent.observations.prompts.lock().unwrap().len(), 2);
    agent.shutdown().await;
    assert_eq!(fs::read_to_string(marker).unwrap(), "firstsecond");
    for call in waiting.calls {
        flush_store(&store).await;
        assert_eq!(
            store
                .read(session.id())
                .unwrap()
                .session
                .tool_item_status(call.tool_item_id),
            Some(ToolItemStatus::Completed)
        );
    }
}

#[tokio::test]
async fn approval_and_denial_notes_reach_the_model_and_the_turn_continues() {
    use miso::agent::projection::PromptTurn;
    use miso::agent::types::ApprovalNote;
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let mut agent = ShellTestAgent::start(
        &store,
        workspace.path(),
        StartupSessionMode::New,
        vec![shell_calls(&[
            ("approved", "printf ran"),
            ("denied", "printf forbidden > denied-marker"),
        ])],
    );
    agent
        .commands
        .send(Command::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "run commands".into(),
        })
        .unwrap();
    let waiting = wait_for_awaiting_approvals(&mut agent.events).await;
    agent
        .commands
        .send(Command::ToolApproval {
            tool_item_id: waiting.calls[0].tool_item_id,
            decision: Decision::Approve {
                note: Some(ApprovalNote::parse("looks fine").unwrap()),
            },
        })
        .unwrap();
    agent
        .commands
        .send(Command::ToolApproval {
            tool_item_id: waiting.calls[1].tool_item_id,
            decision: Decision::Deny {
                note: Some(ApprovalNote::parse("too risky").unwrap()),
            },
        })
        .unwrap();
    let session = wait_for_snapshot(&mut agent.events, 5000, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
    })
    .await;
    let prompts = agent.observations.prompts.lock().unwrap().clone();
    agent.shutdown().await;

    let tools = provider_tool_items(&session.turns()[1]);
    assert_eq!(tools[0].status(), ToolItemStatus::Completed);
    assert!(
        tools[0]
            .model_output()
            .unwrap()
            .ends_with("User note: looks fine")
    );
    assert_eq!(tools[1].status(), ToolItemStatus::Denied);
    assert!(
        tools[1]
            .model_output()
            .unwrap()
            .ends_with("denied by user: too risky")
    );
    assert!(!workspace.path().join("denied-marker").exists());
    // The last decision settled the response, which continued once with both results.
    assert_eq!(prompts.len(), 2);
    let outputs: Vec<&str> = prompts[1]
        .iter()
        .filter_map(|turn| match turn {
            PromptTurn::ToolOutput { output, .. } => Some(output.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(outputs.len(), 2, "{outputs:?}");
    assert!(outputs[0].ends_with("User note: looks fine"), "{outputs:?}");
    assert!(
        outputs[1].ends_with("denied by user: too risky"),
        "{outputs:?}"
    );
}

#[tokio::test]
async fn shell_cancellation_revokes_the_authority_of_waiting_calls() {
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let marker = workspace.path().join("executions");
    let store = session_store(state.path());
    let mut agent = ShellTestAgent::start(
        &store,
        workspace.path(),
        StartupSessionMode::New,
        vec![shell_calls(&[
            ("first", "printf first >> executions"),
            ("second", "printf second >> executions"),
        ])],
    );
    agent
        .commands
        .send(Command::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "cancel commands".into(),
        })
        .unwrap();
    let waiting = wait_for_awaiting_approvals(&mut agent.events).await;
    agent.commands.send(Command::Cancel).unwrap();
    let session = wait_for_snapshot(&mut agent.events, 500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Interrupted)
    })
    .await;
    for call in &waiting.calls {
        agent
            .commands
            .send(Command::ToolApproval {
                tool_item_id: call.tool_item_id,
                decision: Decision::Approve { note: None },
            })
            .unwrap();
    }
    // A decision for a call that is no longer waiting is a no-op.
    agent.assert_no_execution(&marker).await;
    assert_eq!(agent.observations.prompts.lock().unwrap().len(), 1);
    agent.shutdown().await;
    assert!(!marker.exists());
    for call in waiting.calls {
        flush_store(&store).await;
        assert_eq!(
            store
                .read(session.id())
                .unwrap()
                .session
                .tool_item_status(call.tool_item_id),
            Some(ToolItemStatus::Cancelled)
        );
    }
}

#[tokio::test]
async fn restored_shell_calls_cannot_regain_execution_authority() {
    for status in [
        ToolItemStatus::AwaitingApproval,
        ToolItemStatus::Approved,
        ToolItemStatus::Running,
    ] {
        let state = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let marker = workspace.path().join("executions");
        let store = session_store(state.path());
        let (mut runtime, mut session) = start_runtime(store.clone(), StartupSessionMode::New);
        let turn_id = session
            .create_pending_user_turn(UserMessage::new("old command"))
            .unwrap();
        session.mark_user_turn_ready(turn_id).unwrap();
        let selected = session.select_ready_user_turns();
        session.mark_submitting_user_turns_done(&selected).unwrap();
        session.start_assistant_turn().unwrap();
        let tool_item_id = session
            .append_provider_tool_call(
                "old",
                "call_old",
                "shell",
                r#"{"command":"printf stale >> executions","timeout_ms":5000}"#,
            )
            .unwrap();
        let mut gate = miso::tool::GateRequest::new(
            serde_json::json!({"command":"printf stale >> executions", "timeout_ms":5000}),
        );
        gate.approval = Some(miso::tool::ApprovalRequest {
            shell: None,
            title: "Run shell command".into(),
            details: serde_json::json!({}),
        });
        session.prepare_provider_tool(tool_item_id, gate).unwrap();
        if status != ToolItemStatus::AwaitingApproval {
            session
                .approve_provider_tool(tool_item_id, miso::agent::types::Approver::Auto)
                .unwrap();
        }
        if status == ToolItemStatus::Running {
            session.start_provider_tool_item(tool_item_id).unwrap();
        }
        assert!(session.await_tool_response());
        runtime.persist(&session).unwrap();
        flush_store(&store).await;
        assert_eq!(
            store
                .read(session.id())
                .unwrap()
                .session
                .tool_item_status(tool_item_id),
            Some(status)
        );

        flush_store(&store).await;
        let mut agent = ShellTestAgent::start(
            &store,
            workspace.path(),
            StartupSessionMode::Resume(session.id()),
            vec![],
        );
        let restored = wait_for_snapshot(&mut agent.events, 500, |session| {
            session.tool_item_status(tool_item_id)
                == Some(if status == ToolItemStatus::Running {
                    ToolItemStatus::Interrupted
                } else {
                    ToolItemStatus::Cancelled
                })
        })
        .await;
        let result = provider_tool_items(&restored.turns()[1])[0]
            .result()
            .unwrap();
        assert_eq!(
            result.status(),
            if status == ToolItemStatus::Running {
                miso::tool::ToolStatus::Interrupted
            } else {
                miso::tool::ToolStatus::Cancelled
            }
        );
        agent
            .commands
            .send(Command::ToolApproval {
                tool_item_id,
                decision: Decision::Approve { note: None },
            })
            .unwrap();
        agent.assert_no_execution(&marker).await;
        assert!(agent.observations.prompts.lock().unwrap().is_empty());
        agent.shutdown().await;
        assert!(!marker.exists(), "restored {status:?} call executed");
        flush_store(&store).await;
        assert_eq!(
            store
                .read(session.id())
                .unwrap()
                .session
                .tool_item_status(tool_item_id),
            Some(if status == ToolItemStatus::Running {
                ToolItemStatus::Interrupted
            } else {
                ToolItemStatus::Cancelled
            })
        );
    }
}

#[tokio::test]
async fn shell_calls_continue_once_after_denial_failure_and_gated_success_settle() {
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let mut agent = ShellTestAgent::start(
        &store,
        workspace.path(),
        StartupSessionMode::New,
        vec![shell_calls(&[
            ("denied", "printf forbidden > denied-marker"),
            ("failure", "printf failed; exit 7"),
            (
                "success",
                "printf ready; while [ ! -f release ]; do sleep 0.01; done; printf settled > success-marker",
            ),
        ])],
    );
    agent
        .commands
        .send(Command::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "run batch".into(),
        })
        .unwrap();
    let waiting = wait_for_awaiting_approvals(&mut agent.events).await;
    for (index, call) in waiting.calls.iter().enumerate() {
        agent
            .commands
            .send(Command::ToolApproval {
                tool_item_id: call.tool_item_id,
                decision: if index != 0 {
                    Decision::Approve { note: None }
                } else {
                    Decision::Deny { note: None }
                },
            })
            .unwrap();
    }
    wait_for_snapshot(&mut agent.events, 500, |session| {
        session.tool_item_status(waiting.calls[1].tool_item_id) == Some(ToolItemStatus::Completed)
            && session.tool_item_status(waiting.calls[2].tool_item_id)
                == Some(ToolItemStatus::Running)
    })
    .await;
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_millis(100),
            wait_for_prompt_count(&agent.observations, 2),
        )
        .await
        .is_err(),
        "provider continued before the gated shell call settled"
    );
    assert!(!workspace.path().join("success-marker").exists());
    assert!(!workspace.path().join("denied-marker").exists());
    fs::write(workspace.path().join("release"), "go").unwrap();
    let session = wait_for_snapshot(&mut agent.events, 500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
    })
    .await;
    let observations = agent.observations.clone();
    agent.shutdown().await;

    flush_store(&store).await;
    let stored = store.read(session.id()).unwrap();
    let tools = provider_tool_items(&stored.session.turns()[1]);
    assert_eq!(
        tools.iter().map(|tool| tool.call_id()).collect::<Vec<_>>(),
        ["call_denied", "call_failure", "call_success"]
    );
    assert_eq!(tools[0].status(), ToolItemStatus::Denied);
    assert_eq!(tools[1].status(), ToolItemStatus::Completed);
    assert_eq!(tools[2].status(), ToolItemStatus::Completed);
    let failed = tools[1]
        .result()
        .unwrap()
        .output()
        .unwrap()
        .data
        .as_ref()
        .unwrap();
    assert_eq!(failed["exit_code"], 7);
    assert_eq!(
        fs::read_to_string(workspace.path().join("success-marker")).unwrap(),
        "settled"
    );
    assert!(!workspace.path().join("denied-marker").exists());
    let prompts = observations.prompts.lock().unwrap();
    assert_eq!(prompts.len(), 2);
    let outputs = prompts[1]
        .iter()
        .filter_map(|turn| match turn {
            PromptTurn::ToolOutput { call_id, output } => Some((call_id.as_str(), output.clone())),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        outputs,
        tools
            .iter()
            .map(|tool| (tool.call_id(), tool.model_output().unwrap()))
            .collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn denied_shell_call_does_not_execute_and_starts_native_continuation() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let workspace = tempfile::tempdir().unwrap();
    let marker = workspace.path().join("denied-marker");
    let arguments = serde_json::json!({
        "command": format!("printf denied > {}", marker.display())
    })
    .to_string();
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Finite(vec![
                ProviderEvent::ToolCallStarted {
                    item_id: "shell_1".to_string(),
                    call_id: "call_shell".to_string(),
                    name: "shell".to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "shell_1".to_string(),
                    arguments,
                },
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
            StreamScript::Finite(vec![
                ProviderEvent::TextDelta("continued after denial".to_string()),
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
        ],
        observations.clone(),
    );
    let settings = CallSettings::default();
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let handle = tokio::spawn(agent_task_with_modes_and_shell(
        cmd_rx,
        event_tx,
        provider,
        settings,
        session,
        runtime,
        PromptModeRegistry::built_in(),
        "code".to_string(),
        InstructionSet::default(),
        workspace.path().to_path_buf(),
        PathBuf::from("/bin/sh"),
        ToolLimits::default(),
    ));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "do not run command".into(),
        })
        .unwrap();
    let awaiting = wait_for_snapshot(&mut event_rx, 500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::AwaitingToolResponse)
            && provider_tool_items(&session.turns()[1])
                .first()
                .is_some_and(|tool| tool.status() == ToolItemStatus::AwaitingApproval)
    })
    .await;
    let tool_item_id = provider_tool_items(&awaiting.turns()[1])[0].id();

    cmd_tx
        .send(Command::ToolApproval {
            tool_item_id,
            decision: Decision::Deny { note: None },
        })
        .unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.tool_item_status(tool_item_id) == Some(ToolItemStatus::Denied)
    })
    .await;

    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
            && assistant_turn_text(&session.turns()[1]).as_deref() == Some("continued after denial")
    })
    .await;

    drop(cmd_tx);
    handle.await.unwrap().unwrap();

    let tool = &provider_tool_items(&session.turns()[1])[0];
    assert_eq!(tool.status(), ToolItemStatus::Denied);
    assert_eq!(
        tool.result().unwrap().status(),
        miso::tool::ToolStatus::Denied
    );
    assert!(!marker.exists());
    assert!(matches!(
        observations.prompts.lock().unwrap()[1].as_slice(),
        [
            PromptTurn::User { .. },
            PromptTurn::ToolCall { call_id, .. },
            PromptTurn::ToolOutput { call_id: output_call_id, output },
        ] if call_id == "call_shell"
            && output_call_id == "call_shell"
            && output == "Denied: denied by user"
    ));
    flush_store(&store).await;
    assert_eq!(
        provider_tool_items(&store.read(session.id()).unwrap().session.turns()[1])[0].status(),
        ToolItemStatus::Denied
    );
}

#[tokio::test]
async fn interrupted_shell_call_persists_partial_output_without_continuation() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![
            ProviderEvent::ToolCallStarted {
                item_id: "shell_1".to_string(),
                call_id: "call_shell".to_string(),
                name: "shell".to_string(),
            },
            ProviderEvent::ToolCallArgumentsDone {
                item_id: "shell_1".to_string(),
                arguments: r#"{"command":"printf run >> executions; printf partial; sleep 30"}"#
                    .to_string(),
            },
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ])],
        observations.clone(),
    );
    let settings = CallSettings::default();
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let handle = tokio::spawn(agent_task_with_modes_and_shell(
        cmd_rx,
        event_tx,
        provider,
        settings,
        session,
        runtime,
        PromptModeRegistry::built_in(),
        "code".to_string(),
        InstructionSet::default(),
        workspace.path().to_path_buf(),
        PathBuf::from("/bin/sh"),
        ToolLimits::default(),
    ));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "start command".into(),
        })
        .unwrap();
    let awaiting = wait_for_snapshot(&mut event_rx, 500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::AwaitingToolResponse)
            && provider_tool_items(&session.turns()[1])
                .first()
                .is_some_and(|tool| tool.status() == ToolItemStatus::AwaitingApproval)
    })
    .await;
    let tool_item_id = provider_tool_items(&awaiting.turns()[1])[0].id();
    cmd_tx
        .send(Command::ToolApproval {
            tool_item_id,
            decision: Decision::Approve { note: None },
        })
        .unwrap();

    let live_output = wait_for_shell_output(&mut event_rx, tool_item_id).await;
    assert!(
        live_output
            .iter()
            .any(|chunk| matches!(chunk, ShellOutputChunk::Stdout(output) if output == "partial"))
    );
    cmd_tx.send(Command::Cancel).unwrap();

    let session = wait_for_snapshot(&mut event_rx, 5_000, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Interrupted)
            && session.tool_item_status(tool_item_id) == Some(ToolItemStatus::Interrupted)
    })
    .await;

    cmd_tx
        .send(Command::ToolApproval {
            tool_item_id,
            decision: Decision::Approve { note: None },
        })
        .unwrap();
    // A decision for a call that is no longer waiting is a no-op.
    drop(cmd_tx);
    handle.await.unwrap().unwrap();
    assert_eq!(
        fs::read_to_string(workspace.path().join("executions")).unwrap(),
        "run"
    );

    let output = provider_tool_items(&session.turns()[1])[0]
        .result()
        .unwrap()
        .output()
        .unwrap()
        .data
        .as_ref()
        .unwrap();
    assert_eq!(output["status"], "interrupted");
    assert_eq!(output["stdout"], "partial");
    assert_eq!(observations.prompts.lock().unwrap().len(), 1);
    flush_store(&store).await;
    let persisted = store.read(session.id()).unwrap();
    assert_eq!(
        persisted.session.tool_item_status(tool_item_id),
        Some(ToolItemStatus::Interrupted)
    );
    flush_store(&store).await;
    let (_runtime, restored_view) =
        LiveSession::start(store, StartupSessionMode::Resume(session.id())).unwrap();
    let restored = restored_view.observe();
    assert_eq!(
        restored.tool_item_output(tool_item_id),
        session.tool_item_output(tool_item_id)
    );
}

#[tokio::test]
async fn complete_tool_loop_reads_writes_and_edits_in_an_isolated_workspace() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let workspace = tempfile::tempdir().unwrap();
    fs::write(workspace.path().join("source.txt"), "original\n").unwrap();
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Finite(vec![
                ProviderEvent::ToolCallStarted {
                    item_id: "read_1".to_string(),
                    call_id: "call_read".to_string(),
                    name: "read".to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "read_1".to_string(),
                    arguments: r#"{"path":"source.txt"}"#.to_string(),
                },
                ProviderEvent::ToolCallStarted {
                    item_id: "write_1".to_string(),
                    call_id: "call_write".to_string(),
                    name: "write".to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "write_1".to_string(),
                    arguments: r#"{"path":"generated.txt","content":"before\n"}"#.to_string(),
                },
                ProviderEvent::ToolCallStarted {
                    item_id: "edit_1".to_string(),
                    call_id: "call_edit".to_string(),
                    name: "edit".to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "edit_1".to_string(),
                    arguments:
                        r#"{"path":"generated.txt","old_string":"before","new_string":"after"}"#
                            .to_string(),
                },
                ProviderEvent::ToolCallStarted {
                    item_id: "escape_1".to_string(),
                    call_id: "call_escape".to_string(),
                    name: "write".to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "escape_1".to_string(),
                    arguments: r#"{"path":"../outside.txt","content":"blocked"}"#.to_string(),
                },
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
            StreamScript::Finite(vec![
                ProviderEvent::TextDelta("complete".to_string()),
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
        ],
        observations.clone(),
    );
    let settings = CallSettings::default();
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let handle = tokio::spawn(agent_task_with_modes(
        cmd_rx,
        event_tx,
        provider,
        settings,
        session,
        runtime,
        PromptModeRegistry::built_in(),
        "code".to_string(),
        InstructionSet::default(),
        PathBuf::from(workspace.path()),
        ToolLimits::default(),
    ));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "update files".into(),
        })
        .unwrap();
    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
            && assistant_turn_text(&session.turns()[1]).as_deref() == Some("complete")
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        fs::read_to_string(workspace.path().join("generated.txt")).unwrap(),
        "after\n"
    );
    assert_eq!(
        observations.tool_names.lock().unwrap().as_slice(),
        &[
            vec![
                "read", "write", "edit", "shell", "skill", "todo", "question"
            ],
            vec![
                "read", "write", "edit", "shell", "skill", "todo", "question"
            ],
        ]
    );
    let tools = provider_tool_items(&session.turns()[1]);
    assert_eq!(tools.len(), 4);
    assert!(
        tools
            .iter()
            .take(3)
            .all(|tool| tool.status() == ToolItemStatus::Completed)
    );
    assert_eq!(tools[0].output(), Some("1: original"));
    assert_eq!(tools[3].status(), ToolItemStatus::Failed);
    assert_eq!(tools[3].result().unwrap().code(), Some("outside_workspace"));
    assert!(matches!(
        observations.prompts.lock().unwrap()[1].as_slice(),
        [
            PromptTurn::User { content },
            PromptTurn::ToolCall { call_id: read_call, name: read_name, .. },
            PromptTurn::ToolOutput { call_id: read_output, .. },
            PromptTurn::ToolCall { call_id: write_call, name: write_name, .. },
            PromptTurn::ToolOutput { call_id: write_output, .. },
            PromptTurn::ToolCall { call_id: edit_call, name: edit_name, .. },
            PromptTurn::ToolOutput { call_id: edit_output, .. },
            PromptTurn::ToolCall { call_id: escape_call, name: escape_name, .. },
            PromptTurn::ToolOutput { call_id: escape_output, .. },
        ] if content == "update files"
            && read_call == "call_read"
            && read_name == "read"
            && read_output == "call_read"
            && write_call == "call_write"
            && write_name == "write"
            && write_output == "call_write"
            && edit_call == "call_edit"
            && edit_name == "edit"
            && edit_output == "call_edit"
            && escape_call == "call_escape"
            && escape_name == "write"
            && escape_output == "call_escape"
    ));
    flush_store(&store).await;
    let persisted = store.read(session.id()).unwrap();
    assert_eq!(provider_tool_items(&persisted.session.turns()[1]).len(), 4);
}
