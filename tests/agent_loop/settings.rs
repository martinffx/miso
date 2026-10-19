use crate::common::*;
use miso::agent::live_session::StartupSessionMode;
use miso::agent::loop_task::agent_task_with_modes;
use miso::agent::projection::PromptTurn;
use miso::agent::protocol::{AgentEvent, Command};
use miso::agent::types::{CallSettings, Session, ToolItemStatus, TurnStatus};
use miso::config::ToolLimits;
use miso::instructions::{InstructionFile, InstructionScope, InstructionSet};
use miso::prompt::PromptModeRegistry;
use miso::provider::types::{ProviderError, ProviderEvent, StopReason};
use std::fs;
use std::num::NonZeroUsize;
use uuid::Uuid;

#[tokio::test]
async fn initial_settings_are_passed_to_provider() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(vec![], observations.clone());

    let settings = CallSettings::with_model("gpt-test-model");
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
            text: "hello".into(),
        })
        .unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| session.turns().len() == 2).await;

    drop(cmd_tx);
    let _ = handle.await;

    let settings = observations.settings.lock().unwrap().clone();
    assert_eq!(settings.len(), 1);
    assert_eq!(settings[0].model, "gpt-test-model".into());
}

#[tokio::test]
async fn same_agent_session_id_is_reused_across_turns() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Finite(vec![ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            }]),
            StreamScript::Finite(vec![ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            }]),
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
            text: "first".into(),
        })
        .unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| session.turns().len() == 2).await;

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "second".into(),
        })
        .unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| session.turns().len() == 4).await;

    drop(cmd_tx);
    let _ = handle.await;

    let session_ids = observations.session_ids.lock().unwrap().clone();
    assert_eq!(session_ids.len(), 2);
    assert_eq!(session_ids[0], session_ids[1]);
    assert_ne!(session_ids[0], Uuid::nil());
}

#[tokio::test]
async fn new_session_resets_turns_and_pending_turns_while_preserving_settings() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        }])],
        ProviderObservations::default(),
    );
    let settings = CallSettings::with_model("gpt-before-clear");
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
            text: "hello".into(),
        })
        .unwrap();

    let populated =
        wait_for_snapshot(&mut event_rx, 500, |session| session.turns().len() == 2).await;
    let old_id = populated.id();
    let old_settings = populated.settings().clone();

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "/clear".into(),
        })
        .unwrap();

    let cleared = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().is_empty() && session.pending_user_turn_id().is_none()
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_ne!(cleared.id(), old_id);
    assert_eq!(cleared.settings(), &old_settings);
    assert!(cleared.turns().is_empty());
    assert!(cleared.pending_user_turn_id().is_none());
}

#[tokio::test]
async fn set_model_updates_session_settings_model() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let settings = CallSettings::with_model("gpt-before");
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        ScriptedProvider::new(vec![], ProviderObservations::default()),
        settings,
        session,
        runtime,
    ));

    cmd_tx
        .send(Command::SetModel("gpt-after".to_string()))
        .unwrap();

    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.settings().model == "gpt-after".into()
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(session.settings().model, "gpt-after".into());
}

#[tokio::test]
async fn startup_mode_controls_future_request_projection() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        }])],
        observations.clone(),
    );
    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task_with_modes(
        cmd_rx,
        event_tx,
        provider,
        settings,
        session,
        runtime,
        mode_registry(),
        "plan".to_string(),
        InstructionSet::default(),
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        ToolLimits::default(),
    ));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "first".into(),
        })
        .unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| session.turns().len() == 2).await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        observations.system_contexts.lock().unwrap().as_slice(),
        &["plan system\n".to_string()]
    );
    assert_eq!(
        observations.tool_names.lock().unwrap().as_slice(),
        &[vec![
            "read".to_string(),
            "skill".to_string(),
            "todo".to_string(),
            "question".to_string()
        ]]
    );
}

#[tokio::test]
async fn set_mode_changes_future_projection_without_session_turn() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        }])],
        observations.clone(),
    );
    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());
    let instructions = InstructionSet::new(vec![InstructionFile::new(
        InstructionScope::Global,
        "AGENTS.md",
        "global instruction",
    )]);

    let handle = tokio::spawn(agent_task_with_modes(
        cmd_rx,
        event_tx,
        provider,
        settings,
        session,
        runtime,
        mode_registry(),
        "code".to_string(),
        instructions,
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        ToolLimits::default(),
    ));

    cmd_tx.send(Command::SetMode("plan".to_string())).unwrap();
    assert_eq!(wait_for_mode_changed(&mut event_rx, 500).await, "plan");
    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "first".into(),
        })
        .unwrap();
    let session = wait_for_snapshot(&mut event_rx, 500, |session| session.turns().len() == 2).await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(session.turns().len(), 2);
    assert_eq!(
        observations.system_contexts.lock().unwrap().as_slice(),
        &[concat!(
            "plan system\n\n",
            "## Instruction File: global - AGENTS.md\n\n",
            "global instruction\n",
            "## End Instruction File: global - AGENTS.md\n"
        )
        .to_string()]
    );
    assert_eq!(
        observations.tool_names.lock().unwrap().as_slice(),
        &[vec!["read", "skill", "todo", "question"]]
    );
    let json = serde_json::to_string(&session).unwrap();
    assert!(!json.contains("plan"));
    assert!(!json.contains("global instruction"));
}

#[tokio::test]
async fn provider_receives_composed_instruction_context_without_session_history() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        }])],
        observations.clone(),
    );
    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());
    let instructions = InstructionSet::new(vec![
        InstructionFile::new(
            InstructionScope::Local,
            "src/AGENTS.md",
            "local instruction",
        ),
        InstructionFile::new(
            InstructionScope::RepositoryRoot,
            "AGENTS.md",
            "repo instruction",
        ),
        InstructionFile::new(InstructionScope::Global, "AGENTS.md", "global instruction"),
    ]);

    let handle = tokio::spawn(agent_task_with_modes(
        cmd_rx,
        event_tx,
        provider,
        settings,
        session,
        runtime,
        mode_registry(),
        "code".to_string(),
        instructions,
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        ToolLimits::default(),
    ));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "first".into(),
        })
        .unwrap();
    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        assert_instruction_free_snapshot(session);
        session.turns().len() == 2
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        observations.system_contexts.lock().unwrap().as_slice(),
        &[concat!(
            "code system\n\n",
            "## Instruction File: global - AGENTS.md\n\n",
            "global instruction\n",
            "## End Instruction File: global - AGENTS.md\n\n",
            "## Instruction File: repository root - AGENTS.md\n\n",
            "repo instruction\n",
            "## End Instruction File: repository root - AGENTS.md\n\n",
            "## Instruction File: local - src/AGENTS.md\n\n",
            "local instruction\n",
            "## End Instruction File: local - src/AGENTS.md\n"
        )
        .to_string()]
    );
    assert_instruction_free_snapshot(&session);
    while let Ok(event) = event_rx.try_recv() {
        if let AgentEvent::SessionSnapshot(session) = event {
            assert_instruction_free_snapshot(&session);
        }
    }
}

fn assert_instruction_free_snapshot(session: &Session) {
    let json = serde_json::to_string(session).unwrap();
    assert!(json.contains("first"));
    assert!(!json.contains("global instruction"));
    assert!(!json.contains("repo instruction"));
    assert!(!json.contains("local instruction"));
    assert!(!json.contains("Instruction File"));
    assert!(!json.contains("AGENTS.md"));
    assert!(!json.contains("repository root"));
}

#[tokio::test]
async fn plan_mode_rejects_unadvertised_write_without_filesystem_effects() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let workspace = tempfile::tempdir().unwrap();
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Finite(vec![
                ProviderEvent::ToolCallStarted {
                    item_id: "write_1".to_string(),
                    call_id: "call_write".to_string(),
                    name: "write".to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "write_1".to_string(),
                    arguments: r#"{"path":"blocked.txt","content":"blocked"}"#.to_string(),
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
    let settings = CallSettings::default();
    let state = tempfile::tempdir().unwrap();
    let (runtime, session) = start_runtime_with_settings(
        session_store(state.path()),
        StartupSessionMode::New,
        settings.clone(),
    );
    let handle = tokio::spawn(agent_task_with_modes(
        cmd_rx,
        event_tx,
        provider,
        settings,
        session,
        runtime,
        mode_registry(),
        "plan".to_string(),
        InstructionSet::default(),
        workspace.path().to_path_buf(),
        ToolLimits::default(),
    ));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "plan".into(),
        })
        .unwrap();
    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        provider_tool_items(&session.turns()[1])[0].status(),
        ToolItemStatus::Failed
    );
    assert_eq!(
        provider_tool_items(&session.turns()[1])[0].input(),
        r#"{"path":"blocked.txt","content":"blocked"}"#
    );
    assert!(observations.prompts.lock().unwrap()[1].iter().any(|turn| {
        matches!(
            turn,
            PromptTurn::ToolCall { call_id, arguments, .. }
                if call_id == "call_write"
                    && arguments == r#"{"path":"blocked.txt","content":"blocked"}"#
        )
    }));
    assert!(!workspace.path().join("blocked.txt").exists());
}

#[tokio::test]
async fn aborted_tool_stream_does_not_affect_a_later_tool_free_response() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Finite(vec![
                ProviderEvent::ToolCallStarted {
                    item_id: "read_1".to_string(),
                    call_id: "call_read".to_string(),
                    name: "read".to_string(),
                },
                ProviderEvent::Error(ProviderError::Api {
                    message: "aborted".to_string(),
                    status_code: Some(500),
                    error_code: None,
                }),
            ]),
            StreamScript::Finite(vec![
                ProviderEvent::TextDelta("recovered".to_string()),
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
        ],
        ProviderObservations::default(),
    );
    let settings = CallSettings::default();
    let state = tempfile::tempdir().unwrap();
    let (runtime, session) = start_runtime_with_settings(
        session_store(state.path()),
        StartupSessionMode::New,
        settings.clone(),
    );
    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "first".into(),
        })
        .unwrap();
    let _ = wait_for_error_and_snapshot(&mut event_rx, 500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Interrupted)
    })
    .await;
    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "second".into(),
        })
        .unwrap();
    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session
            .turns()
            .get(3)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
            && assistant_turn_text(&session.turns()[3]).as_deref() == Some("recovered")
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        provider_tool_items(&session.turns()[1])[0].status(),
        ToolItemStatus::Failed
    );
    assert_eq!(
        assistant_turn_status(&session.turns()[3]),
        Some(TurnStatus::Finalized)
    );
}

#[tokio::test]
async fn out_of_order_tool_completions_execute_in_readiness_order() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let workspace = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Finite(vec![
                ProviderEvent::ToolCallStarted {
                    item_id: "first".to_string(),
                    call_id: "call_first".to_string(),
                    name: "write".to_string(),
                },
                ProviderEvent::ToolCallStarted {
                    item_id: "second".to_string(),
                    call_id: "call_second".to_string(),
                    name: "write".to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "second".to_string(),
                    arguments: r#"{"path":"ordered.txt","content":"second"}"#.to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "first".to_string(),
                    arguments: r#"{"path":"ordered.txt","content":"first"}"#.to_string(),
                },
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
            StreamScript::Finite(vec![ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            }]),
        ],
        ProviderObservations::default(),
    );
    let settings = CallSettings::default();
    let state = tempfile::tempdir().unwrap();
    let (runtime, session) = start_runtime_with_settings(
        session_store(state.path()),
        StartupSessionMode::New,
        settings.clone(),
    );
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
        workspace.path().to_path_buf(),
        ToolLimits::default(),
    ));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "write".into(),
        })
        .unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        fs::read_to_string(workspace.path().join("ordered.txt")).unwrap(),
        "first"
    );
}

#[tokio::test]
async fn oversized_fragmented_tool_arguments_fail_without_filesystem_effects() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let workspace = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![
            ProviderEvent::ToolCallStarted {
                item_id: "write_1".to_string(),
                call_id: "call_write".to_string(),
                name: "write".to_string(),
            },
            ProviderEvent::ToolCallArgumentsDelta {
                item_id: "write_1".to_string(),
                delta: "x".repeat(600_000),
            },
            ProviderEvent::ToolCallArgumentsDelta {
                item_id: "write_1".to_string(),
                delta: "x".repeat(600_000),
            },
            ProviderEvent::ToolCallArgumentsDone {
                item_id: "write_1".to_string(),
                arguments: r#"{"path":"too-large.txt","content":"no"}"#.to_string(),
            },
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ])],
        ProviderObservations::default(),
    );
    let settings = CallSettings::default();
    let state = tempfile::tempdir().unwrap();
    let (runtime, session) = start_runtime_with_settings(
        session_store(state.path()),
        StartupSessionMode::New,
        settings.clone(),
    );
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
        workspace.path().to_path_buf(),
        ToolLimits::default(),
    ));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "write".into(),
        })
        .unwrap();
    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().len() > 1
            && provider_tool_items(&session.turns()[1])
                .first()
                .is_some_and(|tool| tool.status() == ToolItemStatus::Failed)
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        provider_tool_items(&session.turns()[1])[0].status(),
        ToolItemStatus::Failed
    );
    assert!(!workspace.path().join("too-large.txt").exists());
}

#[tokio::test]
async fn configured_argument_limit_rejects_fragmented_and_direct_payloads() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let workspace = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![
            ProviderEvent::ToolCallStarted {
                item_id: "fragmented".to_string(),
                call_id: "call_fragmented".to_string(),
                name: "write".to_string(),
            },
            ProviderEvent::ToolCallArgumentsDelta {
                item_id: "fragmented".to_string(),
                delta: "x".repeat(17),
            },
            ProviderEvent::ToolCallStarted {
                item_id: "direct".to_string(),
                call_id: "call_direct".to_string(),
                name: "write".to_string(),
            },
            ProviderEvent::ToolCallArgumentsDone {
                item_id: "direct".to_string(),
                arguments: r#"{"path":"direct.txt","content":"x"}"#.to_string(),
            },
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ])],
        ProviderObservations::default(),
    );
    let settings = CallSettings::default();
    let state = tempfile::tempdir().unwrap();
    let (runtime, session) = start_runtime_with_settings(
        session_store(state.path()),
        StartupSessionMode::New,
        settings.clone(),
    );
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
        workspace.path().to_path_buf(),
        ToolLimits {
            arguments_bytes: NonZeroUsize::new(16).unwrap(),
            ..ToolLimits::default()
        },
    ));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "write".into(),
        })
        .unwrap();
    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().len() > 1
            && provider_tool_items(&session.turns()[1])
                .iter()
                .filter(|tool| tool.status() == ToolItemStatus::Failed)
                .count()
                == 2
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(provider_tool_items(&session.turns()[1]).len(), 2);
    assert!(!workspace.path().join("direct.txt").exists());
}

#[tokio::test]
async fn configured_call_limit_rejects_excess_calls_without_stalling_ordered_admission() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let workspace = tempfile::tempdir().unwrap();
    let start = |id: &str| ProviderEvent::ToolCallStarted {
        item_id: id.to_string(),
        call_id: format!("call_{id}"),
        name: "write".to_string(),
    };
    let done = |id: &str, path: &str| ProviderEvent::ToolCallArgumentsDone {
        item_id: id.to_string(),
        arguments: format!(r#"{{"path":"{path}","content":"written"}}"#),
    };
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![
            start("first"),
            start("second"),
            start("third"),
            done("second", "second.txt"),
            done("third", "third.txt"),
            done("first", "first.txt"),
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ])],
        ProviderObservations::default(),
    );
    let settings = CallSettings::default();
    let state = tempfile::tempdir().unwrap();
    let (runtime, session) = start_runtime_with_settings(
        session_store(state.path()),
        StartupSessionMode::New,
        settings.clone(),
    );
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
        workspace.path().to_path_buf(),
        ToolLimits {
            calls_per_turn: NonZeroUsize::new(1).unwrap(),
            ..ToolLimits::default()
        },
    ));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "write".into(),
        })
        .unwrap();
    let session = wait_for_error_and_snapshot(&mut event_rx, 500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Interrupted)
            && provider_tool_items(&session.turns()[1]).len() == 1
            && provider_tool_items(&session.turns()[1])[0].status() == ToolItemStatus::Completed
    })
    .await;

    drop(cmd_tx);
    let _ = handle.await;

    let tools = provider_tool_items(&session.turns()[1]);
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].status(), ToolItemStatus::Completed);
    assert_eq!(
        fs::read_to_string(workspace.path().join("first.txt")).unwrap(),
        "written"
    );
    assert!(!workspace.path().join("second.txt").exists());
    assert!(!workspace.path().join("third.txt").exists());
}

#[tokio::test]
async fn invalid_set_mode_emits_error_and_keeps_current_mode() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        }])],
        observations.clone(),
    );
    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task_with_modes(
        cmd_rx,
        event_tx,
        provider,
        settings,
        session,
        runtime,
        mode_registry(),
        "code".to_string(),
        InstructionSet::default(),
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        ToolLimits::default(),
    ));

    cmd_tx
        .send(Command::SetMode("missing".to_string()))
        .unwrap();
    wait_for_error(&mut event_rx, 500, |err| {
        err.contains("unsupported mode 'missing'")
    })
    .await;
    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "first".into(),
        })
        .unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| session.turns().len() == 2).await;

    drop(cmd_tx);
    let result = handle.await.unwrap();

    assert!(result.is_ok());
    assert_eq!(
        observations.system_contexts.lock().unwrap().as_slice(),
        &["code system\n".to_string()]
    );
}

#[tokio::test]
async fn set_mode_while_streaming_applies_only_to_next_provider_call() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Hanging(vec![ProviderEvent::TextDelta("partial".to_string())]),
            StreamScript::Finite(vec![ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            }]),
        ],
        observations.clone(),
    );
    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task_with_modes(
        cmd_rx,
        event_tx,
        provider,
        settings,
        session,
        runtime,
        mode_registry(),
        "code".to_string(),
        InstructionSet::default(),
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        ToolLimits::default(),
    ));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "first".into(),
        })
        .unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_text)
            .as_deref()
            == Some("partial")
    })
    .await;
    cmd_tx.send(Command::SetMode("plan".to_string())).unwrap();
    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "second".into(),
        })
        .unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| session.turns().len() == 3).await;
    cmd_tx.send(Command::Cancel).unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| session.turns().len() == 4).await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        observations.system_contexts.lock().unwrap().as_slice(),
        &["code system\n".to_string(), "plan system\n".to_string()]
    );
}

#[tokio::test]
async fn new_session_keeps_current_runtime_mode_for_future_calls() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        }])],
        observations.clone(),
    );
    let settings = CallSettings::default();
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, session) =
        start_runtime_with_settings(store, StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task_with_modes(
        cmd_rx,
        event_tx,
        provider,
        settings,
        session,
        runtime,
        mode_registry(),
        "code".to_string(),
        InstructionSet::default(),
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        ToolLimits::default(),
    ));

    cmd_tx.send(Command::SetMode("plan".to_string())).unwrap();
    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "/clear".into(),
        })
        .unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| session.turns().is_empty()).await;
    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "first".into(),
        })
        .unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| session.turns().len() == 2).await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        observations.system_contexts.lock().unwrap().as_slice(),
        &["plan system\n".to_string()]
    );
}

/// Starts a root loop in mode "code" (modes "code" and "plan" exist) and returns its handles.
fn start_mode_loop(
    store: miso::session_store::SessionStore,
    startup: StartupSessionMode,
    provider: ScriptedProvider,
) -> (
    tokio::sync::mpsc::UnboundedSender<Command>,
    tokio::sync::mpsc::Receiver<AgentEvent>,
    tokio::task::JoinHandle<Result<(), miso::agent::protocol::AgentError>>,
) {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, event_rx) = tokio::sync::mpsc::channel(64);
    let (runtime, session) = start_runtime_with_settings(store, startup, CallSettings::default());
    let handle = tokio::spawn(agent_task_with_modes(
        cmd_rx,
        event_tx,
        provider,
        CallSettings::default(),
        session,
        runtime,
        mode_registry(),
        "code".to_string(),
        InstructionSet::default(),
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        ToolLimits::default(),
    ));
    (cmd_tx, event_rx, handle)
}

#[tokio::test]
async fn published_mode_is_never_blank_and_survives_clear_and_resume() {
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let scripts = || {
        ScriptedProvider::new(
            vec![StreamScript::Finite(vec![ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            }])],
            ProviderObservations::default(),
        )
    };
    let (cmd_tx, mut event_rx, handle) =
        start_mode_loop(store.clone(), StartupSessionMode::New, scripts());

    // The loop publishes its starting mode, so the mode line is never blank.
    let started = wait_for_published(&mut event_rx, 500, |session| {
        !session.live().mode().is_empty()
    })
    .await;
    assert_eq!(started.live().mode(), "code");

    cmd_tx.send(Command::SetMode("plan".into())).unwrap();
    assert_eq!(wait_for_mode_changed(&mut event_rx, 500).await, "plan");
    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "first".into(),
        })
        .unwrap();
    let before = wait_for_snapshot(&mut event_rx, 500, |session| session.turns().len() == 2).await;

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "/clear".into(),
        })
        .unwrap();
    let cleared = wait_for_published(&mut event_rx, 500, |session| {
        session.id() != before.id() && session.turns().is_empty()
    })
    .await;
    assert_eq!(cleared.live().mode(), "plan");

    drop(cmd_tx);
    let _ = handle.await;
    flush_store(&store).await;

    // A resumed loop starts in its configured mode and publishes it.
    let (cmd_tx, mut event_rx, handle) =
        start_mode_loop(store, StartupSessionMode::Resume(before.id()), scripts());
    let resumed = wait_for_published(&mut event_rx, 500, |session| {
        !session.live().mode().is_empty()
    })
    .await;
    assert_eq!(resumed.id(), before.id());
    assert_eq!(resumed.live().mode(), "code");
    drop(cmd_tx);
    let _ = handle.await;
}

#[tokio::test]
async fn published_error_stays_until_the_next_submit() {
    let dir = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        }])],
        ProviderObservations::default(),
    );
    let (cmd_tx, mut event_rx, handle) =
        start_mode_loop(session_store(dir.path()), StartupSessionMode::New, provider);

    cmd_tx.send(Command::SetMode("missing".into())).unwrap();
    wait_for_error(&mut event_rx, 500, |err| {
        err.contains("unsupported mode 'missing'")
    })
    .await;
    // Other changes do not clear it.
    cmd_tx.send(Command::SetMode("plan".into())).unwrap();
    let still = wait_for_published(&mut event_rx, 500, |session| {
        session.live().mode() == "plan"
    })
    .await;
    assert!(still.live().error().is_some());

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "first".into(),
        })
        .unwrap();
    let cleared =
        wait_for_published(&mut event_rx, 500, |session| !session.turns().is_empty()).await;
    assert!(cleared.live().error().is_none());

    drop(cmd_tx);
    let _ = handle.await;
}
