use super::common::*;
use crate::agent::live_session::StartupSessionMode;
use crate::agent::protocol::Action;
use crate::agent::types::{CallSettings, ToolItemStatus, TurnStatus};
use crate::config::ToolLimits;
use crate::provider::types::{ProviderEvent, StopReason};
use std::fs;
use std::num::NonZeroUsize;
use uuid::Uuid;

#[tokio::test]
async fn new_session_while_streaming_drops_interrupted_work_and_emits_empty_snapshot() {
    let provider = ScriptedProvider::new(
        vec![StreamScript::Hanging(vec![ProviderEvent::TextDelta(
            "partial".to_string(),
        )])],
        ProviderObservations::default(),
    );
    let settings = CallSettings::with_model("openai/gpt-streaming".parse().unwrap());
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (runtime, _session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());

    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings.clone(), runtime));

    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "hello".into(),
        })
        .unwrap();

    let streaming = wait_for_snapshot(500, |session| {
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

    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "/clear".into(),
        })
        .unwrap();

    let cleared = wait_for_snapshot(500, |session| {
        session.turns().is_empty() && session.pending_user_turn_id().is_none()
    })
    .await;

    flush_store(&store).await;
    let persisted = store.read(old_id).unwrap();

    drop(cmd_tx);
    // Settings are not on the Feed: the Session the loop ends with is the one `/clear` started.
    let ended = handle.await.unwrap().unwrap();

    assert_ne!(cleared.id(), old_id);
    assert_eq!(ended.id(), cleared.id());
    assert_eq!(ended.settings(), &settings);
    assert_eq!(
        assistant_turn_status(&persisted.session.turns()[1]),
        Some(TurnStatus::Interrupted)
    );
}

#[tokio::test]
async fn new_session_drains_old_tools_before_subsequent_tool_work() {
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
    let (runtime, _session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());
    let handle = tokio::spawn(run_agent_loop(LoopConfig {
        settings,
        ..workspace_config(
            cmd_rx,
            provider,
            runtime,
            workspace.path().to_path_buf(),
            ToolLimits {
                concurrent_tools: NonZeroUsize::new(1).unwrap(),
                ..ToolLimits::default()
            },
        )
    }));

    cmd_tx
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "old work".into(),
        })
        .unwrap();
    let old = wait_for_snapshot(500, |session| {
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
        .send(Action::SubmitComposer {
            submission_id: uuid::Uuid::new_v4(),
            text: "/clear".into(),
        })
        .unwrap();
    let fresh = wait_for_snapshot(500, |session| {
        session.id() != old.id() && session.turns().is_empty()
    })
    .await;

    cmd_tx
        .send_to(
            fresh.id(),
            Action::SubmitComposer {
                submission_id: Uuid::new_v4(),
                text: "new work".into(),
            },
        )
        .unwrap();
    let completed = wait_for_snapshot(500, |session| {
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
