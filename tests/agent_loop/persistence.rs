use crate::common::*;
use chrono::Utc;
use miso::agent::live_session::StartupSessionMode;
use miso::agent::loop_task::agent_task_with_modes;
use miso::agent::protocol::Command;
use miso::agent::types::{CallSettings, Session, ToolItemStatus, TurnStatus, UserMessage};
use miso::config::ToolLimits;
use miso::instructions::InstructionSet;
use miso::prompt::PromptModeRegistry;
use miso::provider::types::{ProviderEvent, StopReason};
use std::fs;
use std::num::NonZeroUsize;
use std::sync::Arc;
use tokio::sync::Notify;
use uuid::Uuid;

#[tokio::test]
async fn resumed_startup_emits_initial_session_snapshot() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let provider = ScriptedProvider::new(vec![], ProviderObservations::default());
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let session = finalized_session("saved", "history");
    let record = stored_record(session.clone(), Utc::now());
    store.write(&record).unwrap();
    flush_store(&store).await;
    let (runtime, session) = start_runtime(store, StartupSessionMode::Resume(record.id()));

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        provider,
        CallSettings::default(),
        session.clone(),
        runtime,
    ));

    let snapshot = next_snapshot().await;

    drop(cmd_tx);
    let _ = handle.await;

    // Startup stamps the initial settings' Model ID onto the resumed session.
    let mut expected = session;
    expected.replace_settings(CallSettings::default());
    assert_eq!(snapshot.durable_snapshot(), expected.durable_snapshot());
}

#[tokio::test]
async fn resumed_startup_emits_cleaned_snapshot_before_restored_turn() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let provider = ScriptedProvider::new(vec![], ProviderObservations::default());
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (session, turn_id) = materializing_session(&["first", "second"]);
    let record = stored_record(session, Utc::now());
    store.write(&record).unwrap();
    flush_store(&store).await;
    let (runtime, session) = start_runtime(store, StartupSessionMode::Resume(record.id()));

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        provider,
        CallSettings::default(),
        session,
        runtime,
    ));

    let snapshot = next_snapshot().await;

    drop(cmd_tx);
    let _ = handle.await;

    assert!(snapshot.turns().is_empty());
    assert_eq!(
        snapshot
            .pending_restorations()
            .iter()
            .cloned()
            .collect::<Vec<_>>(),
        vec![miso::agent::types::RestoredUserTurn {
            turn_id,
            items: vec!["first".to_string(), "second".to_string()]
        }]
    );
}

#[tokio::test]
async fn resumed_session_id_is_reused_for_subsequent_provider_calls() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(vec![StreamScript::Finite(vec![])], observations.clone());
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let session = finalized_session("saved", "history");
    let resumed_id = session.id();
    store.write(&stored_record(session, Utc::now())).unwrap();
    flush_store(&store).await;
    let (runtime, session) = start_runtime(store, StartupSessionMode::Resume(resumed_id));

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        provider,
        CallSettings::default(),
        session,
        runtime,
    ));

    let _ = next_snapshot().await;
    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "follow up".into(),
        })
        .unwrap();
    let _ = wait_for_snapshot(500, |session| session.turns().len() == 3).await;

    drop(cmd_tx);
    let _ = handle.await;

    let session_ids = observations.session_ids.lock().unwrap().clone();
    assert_eq!(session_ids, vec![resumed_id]);
}

#[tokio::test]
async fn resumed_startup_with_pending_turns_calls_provider_without_new_input() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(vec![StreamScript::Finite(vec![])], observations.clone());
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let mut session = Session::default();
    session
        .create_pending_user_turn(UserMessage::new("saved"))
        .unwrap();
    let record = stored_record(session, Utc::now());
    store.write(&record).unwrap();
    flush_store(&store).await;
    let (runtime, session) = start_runtime(store, StartupSessionMode::Resume(record.id()));

    let handle = tokio::spawn(agent_task(
        cmd_rx,
        provider,
        CallSettings::default(),
        session,
        runtime,
    ));

    let _ = next_snapshot().await;
    tokio::task::yield_now().await;

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(observations.session_ids.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn first_user_turn_persists_before_provider_completion() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Hanging(vec![])],
        ProviderObservations::default(),
    );
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let settings = CallSettings::default();
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, session, runtime));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "hello".into(),
        })
        .unwrap();
    let session = wait_for_snapshot(500, |session| {
        session.turns().len() == 1
            && session.submitting_user_turn_id().is_some()
            && !session.is_in_flight()
    })
    .await;

    flush_store(&store).await;
    let persisted = store.read(session.id()).unwrap();

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(persisted.session.turns().len(), 1);
    assert_eq!(
        user_turn_text(&persisted.session.turns()[0]).as_deref(),
        Some("hello")
    );
}

#[tokio::test]
async fn streaming_deltas_do_not_write_on_every_token() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    // The provider holds back its second delta, so the store can be read between the two.
    let release = Arc::new(Notify::new());
    let provider = ScriptedProvider::new(
        vec![StreamScript::Staged(
            vec![ProviderEvent::TextDelta("par".to_string())],
            release.clone(),
            vec![ProviderEvent::TextDelta("tial".to_string())],
        )],
        ProviderObservations::default(),
    );
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let settings = CallSettings::default();
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, session, runtime));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "hello".into(),
        })
        .unwrap();
    let session = wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_text)
            .as_deref()
            == Some("par")
    })
    .await;
    flush_store(&store).await;
    let first = store.read(session.id()).unwrap();
    release.notify_one();

    let _ = wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_text)
            .as_deref()
            == Some("partial")
    })
    .await;
    flush_store(&store).await;
    let second = store.read(session.id()).unwrap();

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(first.updated_at, second.updated_at);
    assert_eq!(second.session.turns().len(), 1);
}

#[tokio::test]
async fn finalized_assistant_turn_persists() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(vec![
            ProviderEvent::TextDelta("hello".to_string()),
            ProviderEvent::Done {
                stop_reason: StopReason::EndTurn,
            },
        ])],
        ProviderObservations::default(),
    );
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let settings = CallSettings::default();
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, session, runtime));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "hello".into(),
        })
        .unwrap();
    let session = wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
    })
    .await;

    flush_store(&store).await;
    let persisted = store.read(session.id()).unwrap();

    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(persisted.session.turns().len(), 2);
    assert_eq!(
        assistant_turn_status(&persisted.session.turns()[1]),
        Some(TurnStatus::Finalized)
    );
}

#[tokio::test]
async fn shutdown_while_streaming_persists_interrupted_partial_output() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Hanging(vec![ProviderEvent::TextDelta(
            "partial".to_string(),
        )])],
        ProviderObservations::default(),
    );
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let settings = CallSettings::default();
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());

    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, session, runtime));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "hello".into(),
        })
        .unwrap();
    let _session = wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_text)
            .as_deref()
            == Some("partial")
    })
    .await;
    cmd_tx.send(Command::Shutdown).unwrap();

    let session = wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Interrupted)
    })
    .await;

    let _ = handle.await;
    flush_store(&store).await;
    let persisted = store.read(session.id()).unwrap();

    assert_eq!(
        assistant_turn_status(&persisted.session.turns()[1]),
        Some(TurnStatus::Interrupted)
    );
}

#[tokio::test]
async fn event_receiver_closure_while_idle_exits_without_another_command() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let provider = ScriptedProvider::new(vec![], ProviderObservations::default());
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let session = finalized_session("saved", "history");
    store
        .write(&stored_record(session.clone(), Utc::now()))
        .unwrap();
    let settings = CallSettings::default();
    flush_store(&store).await;
    let (runtime, session) = start_runtime_with_settings(
        store,
        StartupSessionMode::Resume(session.id()),
        settings.clone(),
    );
    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, session, runtime));

    let _ = next_snapshot().await;
    drop_view();

    tokio::time::timeout(tokio::time::Duration::from_secs(2), handle)
        .await
        .expect("agent should observe UI receiver closure while idle")
        .unwrap()
        .unwrap();
    drop(cmd_tx);
}

#[tokio::test]
async fn event_receiver_closure_while_streaming_persists_interrupted_partial_output() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let release = Arc::new(Notify::new());
    let provider = GatedEventProvider {
        before_release: ProviderEvent::TextDelta("partial".to_string()),
        after_release: ProviderEvent::TextDelta(String::new()),
        release: release.clone(),
    };
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let settings = CallSettings::default();
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, session, runtime));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "hello".into(),
        })
        .unwrap();
    let active = wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_text)
            .as_deref()
            == Some("partial")
    })
    .await;

    drop_view();
    tokio::time::timeout(tokio::time::Duration::from_secs(2), handle)
        .await
        .expect("agent should observe UI receiver closure while provider stream is stalled")
        .unwrap()
        .unwrap();

    flush_store(&store).await;
    let persisted = store.read(active.id()).unwrap();
    assert_eq!(
        assistant_turn_status(&persisted.session.turns()[1]),
        Some(TurnStatus::Interrupted)
    );
    assert_eq!(
        assistant_turn_text(&persisted.session.turns()[1]).as_deref(),
        Some("partial")
    );
    drop(cmd_tx);
}

#[tokio::test]
async fn event_receiver_closure_during_incomplete_tool_call_cancels_open_item() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let release = Arc::new(Notify::new());
    let provider = GatedEventProvider {
        before_release: ProviderEvent::ToolCallStarted {
            item_id: "incomplete".to_string(),
            call_id: "call_incomplete".to_string(),
            name: "read".to_string(),
        },
        after_release: ProviderEvent::TextDelta(String::new()),
        release: release.clone(),
    };
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let settings = CallSettings::default();
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, session, runtime));

    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "read".into(),
        })
        .unwrap();
    let active = wait_for_snapshot(500, |session| {
        session.turns().get(1).is_some_and(|turn| {
            provider_tool_items(turn)
                .first()
                .is_some_and(|tool| tool.status() == ToolItemStatus::Pending)
        })
    })
    .await;
    drop_view();
    tokio::time::timeout(tokio::time::Duration::from_secs(2), handle)
        .await
        .expect("agent should observe UI receiver closure during an incomplete tool call")
        .unwrap()
        .unwrap();

    flush_store(&store).await;
    let persisted = store.read(active.id()).unwrap();
    assert_eq!(
        provider_tool_items(&persisted.session.turns()[1])[0].status(),
        ToolItemStatus::Cancelled
    );
    assert!(!persisted.session.has_open_tool_item());
    drop(cmd_tx);
}

#[tokio::test]
async fn command_channel_closure_drains_admitted_tools_to_durable_terminal_states() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let workspace = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Hanging(hanging_write_events(8))],
        ProviderObservations::default(),
    );
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let settings = CallSettings::default();
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let handle = tokio::spawn(agent_task_with_modes(
        cmd_rx,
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
            text: "write repeatedly".into(),
        })
        .unwrap();
    let active = wait_for_snapshot(500, |session| {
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
    drop_view();
    drop(cmd_tx);
    handle.await.unwrap().unwrap();

    flush_store(&store).await;
    let persisted = store.read(active.id()).unwrap();
    assert!(provider_tools_are_terminal(&persisted.session, 1, 8));
}

#[tokio::test]
async fn explicit_shutdown_drains_admitted_tools_to_durable_terminal_states() {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let workspace = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Hanging(hanging_write_events(8))],
        ProviderObservations::default(),
    );
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let settings = CallSettings::default();
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let handle = tokio::spawn(agent_task_with_modes(
        cmd_rx,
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
            text: "write repeatedly".into(),
        })
        .unwrap();
    let active = wait_for_snapshot(500, |session| {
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

    cmd_tx.send(Command::Shutdown).unwrap();
    handle.await.unwrap().unwrap();

    flush_store(&store).await;
    let persisted = store.read(active.id()).unwrap();
    assert!(provider_tools_are_terminal(&persisted.session, 1, 8));
}

/// Runs a root loop on a script that answers once, submits "hello" and waits until the answer
/// is finalized. Returns the commands, events, task and the Session id.
async fn answered_session(
    store: &miso::session_store::SessionStore,
    script: StreamScript,
) -> (
    tokio::sync::mpsc::UnboundedSender<Command>,
    tokio::task::JoinHandle<Result<(), miso::agent::protocol::AgentError>>,
    Uuid,
) {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let provider = ScriptedProvider::new(vec![script], ProviderObservations::default());
    let settings = CallSettings::default();
    let (runtime, session) =
        start_runtime_with_settings(store.clone(), StartupSessionMode::New, settings.clone());
    let id = session.id();
    let handle = tokio::spawn(agent_task(cmd_rx, provider, settings, session, runtime));
    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "hello".into(),
        })
        .unwrap();
    wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
    })
    .await;
    (cmd_tx, handle, id)
}

fn answer_script() -> StreamScript {
    StreamScript::Finite(vec![
        ProviderEvent::TextDelta("answer".to_string()),
        ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        },
    ])
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_session_during_a_save_keeps_the_old_sessions_last_turn_on_disk() {
    // The answer was just published, so the saver may be mid-write when /clear arrives. The
    // switch waits for that write and then writes the outgoing Session itself, so no flush is
    // needed before reading the old record.
    for _ in 0..10 {
        let dir = tempfile::tempdir().unwrap();
        let store = session_store(dir.path());
        let (cmd_tx, handle, old_id) = answered_session(&store, answer_script()).await;
        cmd_tx
            .send(Command::SubmitComposer {
                submission_id: Uuid::new_v4(),
                text: "/clear".into(),
            })
            .unwrap();
        wait_for_snapshot(500, |session| session.id() != old_id).await;
        let old = store.read(old_id).unwrap().session;
        assert_eq!(old.turns().len(), 2);
        assert_eq!(
            assistant_turn_status(&old.turns()[1]),
            Some(TurnStatus::Finalized)
        );
        cmd_tx.send(Command::Shutdown).unwrap();
        handle.await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn new_session_then_quit_leaves_latest_on_the_old_session() {
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let (cmd_tx, handle, old_id) = answered_session(&store, answer_script()).await;
    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "/clear".into(),
        })
        .unwrap();
    let fresh = wait_for_snapshot(500, |session| session.id() != old_id).await;
    cmd_tx.send(Command::Shutdown).unwrap();
    handle.await.unwrap().unwrap();

    // The empty Session that /clear started is never written, so --continue finds the old one.
    assert!(store.read(fresh.id()).is_err());
    let latest = store.latest().unwrap().expect("a session is stored");
    assert_eq!(latest.id(), old_id);
    assert_eq!(latest.session.turns().len(), 2);
}

#[tokio::test]
async fn resuming_from_a_copy_of_the_store_taken_mid_run_interrupts_in_flight_work() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let store = session_store(state.path());
    let agent = ShellTestAgent::start(
        &store,
        workspace.path(),
        StartupSessionMode::New,
        vec![answer_script(), shell_calls(&[("slow", "sleep 30")])],
    );
    let id = agent.view.observe().id();
    let submit = |text: &str| {
        agent
            .commands
            .send(Command::SubmitComposer {
                submission_id: Uuid::new_v4(),
                text: text.into(),
            })
            .unwrap()
    };
    submit("first");
    wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .map(|turn| &**turn)
            .and_then(assistant_turn_status)
            == Some(TurnStatus::Finalized)
    })
    .await;
    submit("second");
    let waiting = wait_for_awaiting_approvals().await;
    let tool_item_id = waiting.calls[0].tool_item_id;
    agent
        .commands
        .send(Command::ToolApproval {
            tool_item_id,
            decision: miso::agent::protocol::Decision::Approve { note: None },
        })
        .unwrap();
    wait_for_snapshot(500, |session| {
        session.tool_item_status(tool_item_id) == Some(ToolItemStatus::Running)
    })
    .await;

    // A kill -9 leaves exactly what the saver already wrote. Copy the store as it is now and
    // resume from the copy, so the loop's save-on-drop cannot add anything to it.
    flush_store(&store).await;
    let killed = tempfile::tempdir().unwrap();
    copy_dir(state.path(), killed.path());
    agent.task.abort();
    let _ = agent.task.await;

    let (_resumed, view) = miso::agent::live_session::LiveSession::start_mode(
        session_store(killed.path()),
        StartupSessionMode::Resume(id),
    )
    .unwrap();
    let resumed = view.observe();
    assert_eq!(
        assistant_turn_status(&resumed.turns()[1]),
        Some(TurnStatus::Finalized)
    );
    assert_eq!(
        assistant_turn_text(&resumed.turns()[1]).as_deref(),
        Some("answer")
    );
    assert_eq!(
        resumed.tool_item_status(tool_item_id),
        Some(ToolItemStatus::Interrupted)
    );
    assert_eq!(
        assistant_turn_status(&resumed.turns()[3]),
        Some(TurnStatus::Interrupted)
    );
}

#[tokio::test]
async fn approving_a_shell_call_starts_it_without_waiting_for_a_save() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let marker = workspace.path().join("ran");
    let store = session_store(state.path());
    let agent = ShellTestAgent::start(
        &store,
        workspace.path(),
        StartupSessionMode::New,
        vec![shell_calls(&[("go", "touch ran")]), answer_script()],
    );
    agent
        .commands
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "run it".into(),
        })
        .unwrap();
    let waiting = wait_for_awaiting_approvals().await;
    let session_id = agent.observations.session_ids.lock().unwrap()[0];
    flush_store(&store).await;

    // Saving is impossible from here on. The call used to wait for its approval to be saved.
    let directory = store
        .session_path(session_id)
        .parent()
        .unwrap()
        .to_path_buf();
    let backup = directory.with_extension("backup");
    fs::rename(&directory, &backup).unwrap();
    fs::write(&directory, "blocked").unwrap();
    agent
        .commands
        .send(Command::ToolApproval {
            tool_item_id: waiting.calls[0].tool_item_id,
            decision: miso::agent::protocol::Decision::Approve { note: None },
        })
        .unwrap();

    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while !marker.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the approved call started although nothing could be saved");

    fs::remove_file(&directory).unwrap();
    // The saver retries on its own and may recreate the directory first: clear what it made
    // and put the original back.
    let mut restored = false;
    for _ in 0..100 {
        if fs::rename(&backup, &directory).is_ok() {
            restored = true;
            break;
        }
        let _ = fs::remove_dir_all(&directory);
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert!(restored, "the session directory could not be restored");
    agent.shutdown().await;
}

fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// Starts like `main`: read the stored Model ID, overlay it on the config, then start the loop.
fn startup_settings(
    store: miso::session_store::SessionStore,
    mode: StartupSessionMode,
    config: &miso::config::Config,
) -> (
    miso::agent::live_session::LiveSession,
    Session,
    CallSettings,
) {
    let (_, stored) =
        miso::agent::live_session::LiveSession::validate_startup(&store, mode).unwrap();
    let config =
        miso::agent::live_session::overlay_session_model(config.clone(), stored.model.as_ref());
    let (runtime, session) = start_runtime(store, mode);
    let settings = CallSettings {
        model: config.model,
        reasoning_effort: config.reasoning_effort,
    };
    (runtime, session, settings)
}

#[tokio::test]
async fn resume_after_only_a_model_pick_restores_that_model() {
    let config = miso::config::Config {
        model: "openrouter/moonshotai/kimi-k2.6".parse().unwrap(),
        ..miso::config::Config::default()
    };
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let record = stored_record(finalized_session("saved", "history"), Utc::now());
    store.write(&record).unwrap();
    let mode = StartupSessionMode::Resume(record.id());

    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (runtime, session, settings) = startup_settings(store.clone(), mode, &config);
    let handle = tokio::spawn(agent_task(
        cmd_rx,
        ScriptedProvider::new(vec![], ProviderObservations::default()),
        settings,
        session,
        runtime,
    ));
    cmd_tx
        .send(Command::SetModel(
            "openrouter/picked/model".parse().unwrap(),
        ))
        .unwrap();
    wait_for_snapshot(500, |session| {
        session.settings().model.model() == "picked/model"
    })
    .await;
    cmd_tx.send(Command::Shutdown).unwrap();
    let _ = handle.await;

    let (_, _, resumed) = startup_settings(store, mode, &config);
    assert_eq!(
        resumed.model,
        "openrouter/picked/model"
            .parse::<miso::config::ModelId>()
            .unwrap()
    );
}

#[tokio::test]
async fn clear_keeps_the_resumed_provider_and_model() {
    let config = miso::config::Config {
        model: "openai/gpt-5".parse().unwrap(),
        ..miso::config::Config::default()
    };
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let mut saved = finalized_session("saved", "history");
    saved.replace_settings(CallSettings::with_model(
        "openrouter/moonshotai/kimi-k2.6".parse().unwrap(),
    ));
    let record = stored_record(saved, Utc::now());
    store.write(&record).unwrap();

    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (runtime, session, settings) =
        startup_settings(store, StartupSessionMode::Resume(record.id()), &config);
    let handle = tokio::spawn(agent_task(
        cmd_rx,
        ScriptedProvider::new(vec![], ProviderObservations::default()),
        settings,
        session,
        runtime,
    ));
    cmd_tx
        .send(Command::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: "/clear".into(),
        })
        .unwrap();
    let cleared = wait_for_snapshot(500, |session| {
        session.id() != record.id() && session.turns().is_empty()
    })
    .await;
    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        cleared.settings().model,
        "openrouter/moonshotai/kimi-k2.6".parse().unwrap()
    );
}
