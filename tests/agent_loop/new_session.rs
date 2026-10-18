use crate::common::*;
use miso::agent::live_session::StartupSessionMode;
use miso::agent::loop_task::agent_task_with_modes;
use miso::agent::protocol::Command;
use miso::agent::types::{CallSettings, ToolItemStatus, TurnStatus};
use miso::config::ToolLimits;
use miso::instructions::InstructionSet;
use miso::prompt::PromptModeRegistry;
use miso::provider::types::{ProviderEvent, StopReason};
use std::fs;
use std::num::NonZeroUsize;
use uuid::Uuid;

#[tokio::test]
async fn new_session_while_streaming_drops_interrupted_work_and_emits_empty_snapshot() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(
        vec![StreamScript::Hanging(vec![ProviderEvent::TextDelta(
            "partial".to_string(),
        )])],
        ProviderObservations::default(),
    );
    let settings = CallSettings::with_model("gpt-streaming");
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
            text: "hello".into(),
        })
        .unwrap();

    let streaming = wait_for_snapshot(&mut event_rx, 500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Streaming)
            && session
                .turns()
                .get(1)
                .map(|turn| &**turn)
                .and_then(assistant_turn_text)
                .as_deref()
                == Some("partial")
    })
    .await;

    let old_id = streaming.id();
    let old_settings = streaming.settings().clone();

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

    flush_store(&store).await;
    let persisted = store.read(old_id).unwrap();

    drop(cmd_tx);
    let _ = handle.await;

    assert_ne!(cleared.id(), old_id);
    assert_eq!(cleared.settings(), &old_settings);
    assert_eq!(
        assistant_turn_status(&persisted.session.turns()[1]),
        Some(TurnStatus::Interrupted)
    );
}

#[tokio::test]
async fn new_session_drains_old_tools_before_subsequent_tool_work() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let workspace = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Hanging(hanging_write_events(8)),
            StreamScript::Finite(vec![
                ProviderEvent::ToolCallStarted {
                    item_id: "new_write".to_string(),
                    call_id: "call_new_write".to_string(),
                    name: "write".to_string(),
                },
                ProviderEvent::ToolCallArgumentsDone {
                    item_id: "new_write".to_string(),
                    arguments: r#"{"path":"new.txt","content":"new session"}"#.to_string(),
                },
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
            StreamScript::Finite(vec![
                ProviderEvent::TextDelta("finished".to_string()),
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
        ],
        ProviderObservations::default(),
    );
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let settings = CallSettings::default();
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
        workspace.path().to_path_buf(),
        ToolLimits {
            concurrent_tools: NonZeroUsize::new(1).unwrap(),
            ..ToolLimits::default()
        },
    ));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "old work".into(),
        })
        .unwrap();
    let old = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(1).is_some_and(|turn| {
            provider_tool_items(turn).len() == 8
                && provider_tool_items(turn).iter().any(|tool| {
                    matches!(
                        tool.status(),
                        ToolItemStatus::Pending | ToolItemStatus::Running
                    )
                })
        })
    })
    .await;
    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "/clear".into(),
        })
        .unwrap();
    let fresh = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.id() != old.id() && session.turns().is_empty()
    })
    .await;

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "new work".into(),
        })
        .unwrap();
    let completed = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.id() == fresh.id()
            && session
                .turns()
                .get(1)
                .map(|turn| &**turn)
                .and_then(assistant_turn_status)
                == Some(TurnStatus::Finalized)
            && provider_tool_items(&session.turns()[1])
                .first()
                .is_some_and(|tool| tool.status() == ToolItemStatus::Completed)
    })
    .await;

    drop(cmd_tx);
    handle.await.unwrap().unwrap();

    flush_store(&store).await;
    assert!(provider_tools_are_terminal(
        &store.read(old.id()).unwrap().session,
        1,
        8
    ));
    assert_eq!(provider_tool_items(&completed.turns()[1]).len(), 1);
    assert_eq!(
        fs::read_to_string(workspace.path().join("new.txt")).unwrap(),
        "new session"
    );
}
