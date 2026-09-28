use crate::common::*;
use chrono::{Duration, Utc};
use miso::agent::loop_task::agent_task_with_modes;
use miso::agent::projection::PromptTurn;
use miso::agent::protocol::{AgentEvent, Command};
use miso::agent::session_runtime::StartupSessionMode;
use miso::agent::types::{CallSettings, Session, ToolItemStatus, Turn, TurnStatus, UserMessage};
use miso::config::ToolLimits;
use miso::instructions::InstructionSet;
use miso::prompt::PromptModeRegistry;
use miso::provider::types::{ProviderEvent, StopReason};
use std::fs;
use uuid::Uuid;

#[tokio::test]
async fn switching_prepares_durable_pending_input_from_every_runtime_state() {
    for state in ["idle", "streaming", "startup"] {
        for text in ["saved", "saved @src/lib.rs"] {
            let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
            let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
            let observations = ProviderObservations::default();
            let scripts = match state {
                "streaming" => vec![StreamScript::Hanging(vec![ProviderEvent::TextDelta(
                    "working".into(),
                )])],
                "startup" => vec![StreamScript::BlockedStartup],
                _ => vec![],
            };
            let provider = ScriptedProvider::new(scripts, observations.clone());
            let dir = tempfile::tempdir().unwrap();
            let store = session_store(dir.path());
            let mut target = Session::default();
            target.create_pending_user_turn(UserMessage::new(text));
            store
                .write(&stored_record(target.clone(), Utc::now()))
                .unwrap();
            let (runtime, session) = start_runtime(store, StartupSessionMode::New);
            let handle = tokio::spawn(agent_task(
                cmd_rx,
                event_tx,
                provider,
                CallSettings::default(),
                session,
                runtime,
            ));
            if state != "idle" {
                cmd_tx
                    .send(Command::Enqueue {
                        submission_id: Uuid::new_v4(),
                        message: UserMessage::new("source"),
                    })
                    .unwrap();
                if state == "streaming" {
                    wait_for_snapshot(&mut event_rx, 2_000, |session| {
                        session.has_active_assistant_turn()
                    })
                    .await;
                } else {
                    tokio::time::timeout(std::time::Duration::from_secs(2), async {
                        while observations.session_ids.lock().unwrap().is_empty() {
                            tokio::task::yield_now().await;
                        }
                    })
                    .await
                    .unwrap();
                }
            }
            cmd_tx.send(Command::SwitchSession(target.id())).unwrap();
            wait_for_snapshot(&mut event_rx, 2_000, |session| {
                session.id() == target.id() && session.turns().iter().any(|turn| matches!(turn, Turn::Assistant(assistant) if assistant.status() == TurnStatus::Finalized))
            }).await;
            cmd_tx
                .send(Command::Enqueue {
                    submission_id: Uuid::new_v4(),
                    message: UserMessage::new("next"),
                })
                .unwrap();
            let completed = wait_for_snapshot(&mut event_rx, 2_000, |session| {
                session.turns().iter().filter(|turn| matches!(turn, Turn::Assistant(assistant) if assistant.status() == TurnStatus::Finalized)).count() == 2
            }).await;
            assert!(completed.validate().is_ok());
            {
                let prompts = observations.prompts.lock().unwrap();
                let target_prompt = &prompts[usize::from(state != "idle")];
                assert!(
                    target_prompt.iter().any(
                        |turn| matches!(turn, PromptTurn::User { content } if content == text)
                    )
                );
                assert_eq!(
                    target_prompt
                        .iter()
                        .filter(|turn| matches!(turn, PromptTurn::ToolOutput { .. }))
                        .count(),
                    usize::from(text.contains('@'))
                );
            }
            drop(cmd_tx);
            handle.await.unwrap().unwrap();
        }
    }
}

#[tokio::test]
async fn switching_to_pending_invalid_reference_restores_text_before_any_provider_call() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(vec![], observations.clone());
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let mut target = Session::default();
    let turn_id = target.create_pending_user_turn(UserMessage::new("use @../outside"));
    store
        .write(&stored_record(target.clone(), Utc::now()))
        .unwrap();
    let (runtime, session) = start_runtime(store.clone(), StartupSessionMode::New);
    let handle = tokio::spawn(agent_task(
        cmd_rx,
        event_tx,
        provider,
        CallSettings::default(),
        session,
        runtime,
    ));
    cmd_tx.send(Command::SwitchSession(target.id())).unwrap();
    let cleaned = wait_for_snapshot(&mut event_rx, 2_000, |session| {
        session.id() == target.id() && session.turns().is_empty()
    })
    .await;
    let event = event_rx.recv().await.unwrap();
    let AgentEvent::UserTurnsRestored {
        turns, failures, ..
    } = event
    else {
        panic!("expected restoration")
    };
    assert_eq!(turns[0].turn_id, turn_id);
    assert_eq!(turns[0].items, ["use @../outside"]);
    assert_eq!(failures.len(), 1);
    assert!(observations.prompts.lock().unwrap().is_empty());
    assert_eq!(store.read(target.id()).unwrap().session, cleaned);
    drop(cmd_tx);
    handle.await.unwrap().unwrap();
}

#[tokio::test]
async fn switching_sessions_loads_requested_record_and_emits_snapshot() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(vec![], ProviderObservations::default());
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let first = finalized_session("first", "one");
    let second = finalized_session("second", "two");
    store
        .write(&stored_record(first.clone(), Utc::now()))
        .unwrap();
    store
        .write(&stored_record(
            second.clone(),
            Utc::now() + Duration::seconds(1),
        ))
        .unwrap();
    let settings = CallSettings::default();
    let (runtime, session) = start_runtime_with_settings(
        store,
        StartupSessionMode::Resume(first.id()),
        settings.clone(),
    );

    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    let _ = next_snapshot(&mut event_rx).await;
    cmd_tx.send(Command::SwitchSession(second.id())).unwrap();

    let session =
        wait_for_snapshot(&mut event_rx, 500, |session| session.id() == second.id()).await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(session.id(), second.id());
}

#[tokio::test]
async fn switching_sessions_emits_cleaned_snapshot_before_restored_turn() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(vec![], ProviderObservations::default());
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let current = finalized_session("current", "history");
    let (next, turn_id) = materializing_session(&["restore me"]);
    let next_id = next.id();
    store
        .write(&stored_record(current.clone(), Utc::now()))
        .unwrap();
    store
        .write(&stored_record(next, Utc::now() + Duration::seconds(1)))
        .unwrap();
    let settings = CallSettings::default();
    let (runtime, session) = start_runtime_with_settings(
        store,
        StartupSessionMode::Resume(current.id()),
        settings.clone(),
    );

    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    let _ = next_snapshot(&mut event_rx).await;
    cmd_tx.send(Command::SwitchSession(next_id)).unwrap();
    let snapshot = next_snapshot(&mut event_rx).await;
    let restored = event_rx.recv().await.unwrap();

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(snapshot.id(), next_id);
    assert!(snapshot.turns().is_empty());
    assert_eq!(
        restored,
        AgentEvent::UserTurnsRestored {
            session_id: next_id,
            turns: vec![miso::agent::types::RestoredUserTurn {
                turn_id,
                items: vec!["restore me".to_string()]
            }],
            failures: vec![],
        }
    );
}

#[tokio::test]
async fn switching_sessions_while_streaming_persists_partial_output_before_loading_next() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let provider = ScriptedProvider::new(
        vec![StreamScript::Hanging(vec![ProviderEvent::TextDelta(
            "partial".to_string(),
        )])],
        ProviderObservations::default(),
    );
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let next_session = finalized_session("next", "history");
    store
        .write(&stored_record(next_session.clone(), Utc::now()))
        .unwrap();
    let settings = CallSettings::default();
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task(
        cmd_rx, event_tx, provider, settings, session, runtime,
    ));

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("current"),
        })
        .unwrap();
    let current = wait_for_snapshot(&mut event_rx, 500, |session| {
        session
            .turns()
            .get(1)
            .and_then(assistant_turn_text)
            .as_deref()
            == Some("partial")
    })
    .await;
    cmd_tx
        .send(Command::SwitchSession(next_session.id()))
        .unwrap();

    let session = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.id() == next_session.id()
    })
    .await;

    let persisted = store.read(current.id()).unwrap();

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(session.id(), next_session.id());
    assert_eq!(
        assistant_turn_status(&persisted.session.turns()[1]),
        Some(TurnStatus::Interrupted)
    );
    assert!(
        assistant_turn_ended_at(&persisted.session.turns()[1])
            .flatten()
            .is_some()
    );
}

#[tokio::test]
async fn switching_sessions_drains_old_tools_before_new_session_events_and_work() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, mut event_rx) = tokio::sync::mpsc::channel(64);
    let workspace = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::new(
        vec![
            StreamScript::Hanging(hanging_write_events(8)),
            StreamScript::Finite(vec![
                ProviderEvent::TextDelta("new session response".to_string()),
                ProviderEvent::Done {
                    stop_reason: StopReason::EndTurn,
                },
            ]),
        ],
        ProviderObservations::default(),
    );
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let next_session = finalized_session("next", "history");
    store
        .write(&stored_record(next_session.clone(), Utc::now()))
        .unwrap();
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
            concurrent_tools: 1,
            ..ToolLimits::default()
        },
    ));

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("old work"),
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
        .send(Command::SwitchSession(next_session.id()))
        .unwrap();
    let _ = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.id() == next_session.id()
    })
    .await;

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("new work"),
        })
        .unwrap();
    let completed = loop {
        match tokio::time::timeout(tokio::time::Duration::from_secs(2), event_rx.recv()).await {
            Ok(Some(AgentEvent::SessionSnapshot(session))) => {
                assert_eq!(session.id(), next_session.id());
                if session.turns().last().and_then(assistant_turn_status)
                    == Some(TurnStatus::Finalized)
                    && session
                        .turns()
                        .last()
                        .and_then(assistant_turn_text)
                        .as_deref()
                        == Some("new session response")
                {
                    break session;
                }
            }
            Ok(Some(
                AgentEvent::ApprovalBatch(_)
                | AgentEvent::ToolProgress { .. }
                | AgentEvent::Question(_),
            )) => {}
            Ok(Some(AgentEvent::ModeChanged(_))) => {}
            Ok(Some(
                AgentEvent::SubmissionAccepted { .. }
                | AgentEvent::UserTurnsRestored { .. }
                | AgentEvent::SubmissionFailed { .. },
            )) => {}
            Ok(Some(AgentEvent::Error(err))) => panic!("unexpected agent error: {err}"),
            Ok(Some(AgentEvent::SessionEvent { .. })) => {
                panic!("unexpected scoped event from legacy runner")
            }
            Ok(None) => panic!("event channel closed before new session completed"),
            Err(_) => panic!("timed out waiting for new session completion"),
        }
    };

    drop(cmd_tx);
    handle.await.unwrap().unwrap();

    assert!(provider_tools_are_terminal(
        &store.read(old.id()).unwrap().session,
        1,
        8
    ));
    assert_eq!(completed.id(), next_session.id());
}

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
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("hello"),
        })
        .unwrap();

    let streaming = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Streaming)
            && session
                .turns()
                .get(1)
                .and_then(assistant_turn_text)
                .as_deref()
                == Some("partial")
    })
    .await;

    let old_id = streaming.id();
    let old_settings = streaming.settings().clone();

    cmd_tx.send(Command::NewSession).unwrap();

    let cleared = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.turns().is_empty() && session.pending_user_turn_id().is_none()
    })
    .await;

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
            concurrent_tools: 1,
            ..ToolLimits::default()
        },
    ));

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("old work"),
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
    cmd_tx.send(Command::NewSession).unwrap();
    let fresh = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.id() != old.id() && session.turns().is_empty()
    })
    .await;

    cmd_tx
        .send(Command::Enqueue {
            submission_id: Uuid::new_v4(),
            message: UserMessage::new("new work"),
        })
        .unwrap();
    let completed = wait_for_snapshot(&mut event_rx, 500, |session| {
        session.id() == fresh.id()
            && session.turns().get(1).and_then(assistant_turn_status) == Some(TurnStatus::Finalized)
            && provider_tool_items(&session.turns()[1])
                .first()
                .is_some_and(|tool| tool.status() == ToolItemStatus::Completed)
    })
    .await;

    drop(cmd_tx);
    handle.await.unwrap().unwrap();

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
