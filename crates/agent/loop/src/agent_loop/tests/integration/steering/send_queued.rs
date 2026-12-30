use super::*;
use crate::agent_loop::harness::HoldTool;
use crate::agent_loop::submission_tests::pending_approval;
use miso_core::protocol::Reply;
use miso_core::types::InterruptCause;
use miso_tools::ToolRegistry;
use tokio::sync::mpsc::UnboundedReceiver;

fn submit(commands: &RootCommands, text: &str) {
    commands
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: text.into(),
        })
        .unwrap();
}

/// Sends `SendQueued` and waits until the Agent has accepted it.
async fn send_queued(commands: &RootCommands) {
    let reply = commands.request(Action::SendQueued);
    let reply = tokio::time::timeout(tokio::time::Duration::from_secs(5), reply)
        .await
        .expect("timed out waiting for the reply")
        .expect("the request was not answered");
    assert!(
        matches!(reply, Reply::Accepted { outcome: None, .. }),
        "{reply:?}"
    );
}

fn interrupt_cause(turn: &Turn) -> Option<InterruptCause> {
    turn.as_assistant()?.interrupt_cause()
}

fn text_delta() -> ProviderEvent {
    ProviderEvent::TextDelta("partial".into())
}

fn held_call(name: &str) -> Vec<ProviderEvent> {
    vec![
        ProviderEvent::ToolCallStarted {
            item_id: "held".into(),
            call_id: "call_held".into(),
            name: name.into(),
        },
        ProviderEvent::ToolCallArgumentsDone {
            item_id: "held".into(),
            arguments: "{}".into(),
        },
        ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        },
    ]
}

/// A loop whose only tools are `tools`.
fn tool_loop<P: Provider + Send + Sync + 'static>(
    commands: UnboundedReceiver<crate::command::Command>,
    provider: P,
    runtime: miso_session::LiveSession,
    tools: &[Arc<HoldTool>],
) -> tokio::task::JoinHandle<Result<Session, miso_core::protocol::AgentError>> {
    let mut registry = ToolRegistry::default();
    for tool in tools {
        registry.register(tool.clone()).unwrap();
    }
    tokio::spawn(run_agent_loop(LoopConfig::new(
        commands,
        provider,
        runtime,
        Arc::new(registry),
    )))
}

fn last_prompt_is(observations: &ProviderObservations, text: &str) -> bool {
    let prompts = observations.prompts.lock().unwrap();
    matches!(
        prompts.last().and_then(|turns| turns.last()),
        Some(PromptTurn::User { content }) if content == text
    )
}

#[tokio::test]
async fn send_queued_stops_a_streaming_reply_and_sends_the_queued_message() {
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Hanging(vec![text_delta()])],
        observations.clone(),
    );
    let dir = tempfile::tempdir().unwrap();
    let (runtime, _session) = start_runtime_with_settings(
        session_store(dir.path()),
        StartupSessionMode::New,
        CallSettings::default(),
    );
    let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());
    let handle = tokio::spawn(agent_task(
        cmd_rx,
        provider,
        CallSettings::default(),
        runtime,
    ));

    submit(&cmd_tx, "first");
    wait_for_snapshot(500, |session| {
        session
            .turns()
            .get(1)
            .and_then(|turn| assistant_turn_text(turn))
            == Some("partial".into())
    })
    .await;
    submit(&cmd_tx, "second");
    wait_for_snapshot(500, |session| session.has_ready_user_turn()).await;
    send_queued(&cmd_tx).await;

    wait_for_prompt_count(&observations, 2).await;
    let session = wait_for_snapshot(500, |session| {
        session.turns().len() == 4 && !session.has_active_assistant_turn()
    })
    .await;
    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        interrupt_cause(&session.turns()[1]),
        Some(InterruptCause::Steering)
    );
    assert!(last_prompt_is(&observations, "second"));
    assert!(session.pending_restorations().is_empty());
}

async fn send_queued_stops_a_held_call(approval: bool) {
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Finite(held_call("hold"))],
        observations.clone(),
    );
    let mut tool = HoldTool::new("hold");
    if approval {
        tool = tool.approval(pending_approval());
    }
    let tool = Arc::new(tool);
    let dir = tempfile::tempdir().unwrap();
    let (runtime, _session) = start_runtime(session_store(dir.path()), StartupSessionMode::New);
    let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());
    let handle = tool_loop(cmd_rx, provider, runtime, std::slice::from_ref(&tool));

    submit(&cmd_tx, "first");
    if approval {
        wait_for_awaiting_approvals().await;
    } else {
        tool.entered.notified().await;
    }
    submit(&cmd_tx, "second");
    wait_for_snapshot(500, |session| session.has_ready_user_turn()).await;
    let reply = cmd_tx.request(Action::SendQueued);
    if !approval {
        // The running call is cancelled, and finishes once released.
        tokio::time::timeout(
            tokio::time::Duration::from_secs(5),
            tool.signalled.notified(),
        )
        .await
        .expect("the running tool was not cancelled");
        tool.release.notify_one();
    }
    assert!(matches!(reply.await, Ok(Reply::Accepted { .. })));

    wait_for_prompt_count(&observations, 2).await;
    let session = wait_for_snapshot(500, |session| session.turns().len() == 4).await;
    drop(cmd_tx);
    let _ = handle.await;

    assert_eq!(
        interrupt_cause(&session.turns()[1]),
        Some(InterruptCause::Steering)
    );
    assert!(!session.has_open_tool_item());
    // The cancelled call's note and result can follow the message.
    assert!(
        observations.prompts.lock().unwrap()[1]
            .iter()
            .any(|turn| matches!(turn, PromptTurn::User { content } if content == "second"))
    );
    assert!(session.pending_restorations().is_empty());
}

#[tokio::test]
async fn send_queued_stops_a_running_tool() {
    send_queued_stops_a_held_call(false).await;
}

#[tokio::test]
async fn send_queued_stops_a_turn_waiting_for_approval() {
    send_queued_stops_a_held_call(true).await;
}

#[tokio::test]
async fn send_queued_changes_nothing_when_idle_or_nothing_is_queued() {
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Hanging(vec![text_delta()])],
        observations.clone(),
    );
    let dir = tempfile::tempdir().unwrap();
    let (runtime, _session) = start_runtime_with_settings(
        session_store(dir.path()),
        StartupSessionMode::New,
        CallSettings::default(),
    );
    let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());
    let handle = tokio::spawn(agent_task(
        cmd_rx,
        provider,
        CallSettings::default(),
        runtime,
    ));

    send_queued(&cmd_tx).await;
    assert!(observations.prompts.lock().unwrap().is_empty());

    submit(&cmd_tx, "first");
    wait_for_snapshot(500, |session| session.turns().len() == 2).await;
    send_queued(&cmd_tx).await;

    let session = last_published();
    drop(cmd_tx);
    let _ = handle.await;
    assert!(session.has_active_assistant_turn());
    assert_eq!(observations.prompts.lock().unwrap().len(), 1);
}

/// The first call answers once released; the next never starts.
struct StallingProvider {
    release: Arc<Notify>,
    calls: Arc<Mutex<usize>>,
}

impl Provider for StallingProvider {
    #[allow(clippy::manual_async_fn)]
    fn stream(
        &self,
        _: &miso_core::provider::types::CallScope,
        _: &PromptProjection,
        _: &CallSettings,
    ) -> impl std::future::Future<
        Output = Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>,
    > + Send {
        let call = {
            let mut calls = self.calls.lock().unwrap();
            *calls += 1;
            *calls
        };
        let release = self.release.clone();
        async move {
            if call > 1 {
                futures::future::pending::<()>().await;
            }
            Box::pin(async_stream! {
                yield ProviderEvent::TextDelta("partial".into());
                release.notified().await;
                yield ProviderEvent::Done { stop_reason: StopReason::EndTurn };
            }) as Pin<Box<dyn futures::Stream<Item = ProviderEvent> + Send>>
        }
    }
}

#[tokio::test]
async fn send_queued_leaves_a_message_already_being_sent_and_restores_nothing() {
    let release = Arc::new(Notify::new());
    let provider = StallingProvider {
        release: release.clone(),
        calls: Arc::default(),
    };
    let dir = tempfile::tempdir().unwrap();
    let (runtime, _session) = start_runtime_with_settings(
        session_store(dir.path()),
        StartupSessionMode::New,
        CallSettings::default(),
    );
    let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());
    let handle = tokio::spawn(agent_task(
        cmd_rx,
        provider,
        CallSettings::default(),
        runtime,
    ));

    submit(&cmd_tx, "first");
    wait_for_snapshot(500, |session| session.turns().len() == 2).await;
    submit(&cmd_tx, "second");
    wait_for_snapshot(500, |session| session.has_ready_user_turn()).await;
    release.notify_one();
    let before = wait_for_snapshot(500, |session| session.has_submitting_user_turn()).await;
    send_queued(&cmd_tx).await;

    let after = last_published();
    drop(cmd_tx);
    let _ = handle.await;
    assert!(after.has_submitting_user_turn());
    assert!(after.pending_restorations().is_empty());
    assert_eq!(after.turns().len(), before.turns().len());
}

#[tokio::test]
async fn send_queued_changes_nothing_while_the_queued_message_loads_its_files() {
    let observations = ProviderObservations::default();
    let provider = ScriptedProvider::new(
        vec![StreamScript::Hanging(vec![text_delta()])],
        observations.clone(),
    );
    // File references load through the `read` tool, which holds here.
    let read = Arc::new(HoldTool::new("read"));
    let shell = Arc::new(HoldTool::new("shell"));
    shell.release.notify_one();
    let dir = tempfile::tempdir().unwrap();
    let (runtime, _session) = start_runtime(session_store(dir.path()), StartupSessionMode::New);
    let (cmd_tx, cmd_rx) = root_channel(runtime.session().id());
    let handle = tool_loop(cmd_rx, provider, runtime, &[read.clone(), shell]);

    submit(&cmd_tx, "first");
    wait_for_snapshot(500, |session| session.turns().len() == 2).await;
    submit(&cmd_tx, "queued");
    wait_for_snapshot(500, |session| session.has_ready_user_turn()).await;
    // A `!` command splits the queued messages into two turns.
    cmd_tx
        .send(Action::SubmitShell {
            submission_id: Uuid::new_v4(),
            command: "true".into(),
        })
        .unwrap();
    wait_for_snapshot(500, |session| session.turns().len() == 4).await;
    submit(&cmd_tx, "and @Cargo.toml");
    read.entered.notified().await;
    assert!(last_published().has_ready_user_turn());
    send_queued(&cmd_tx).await;

    let session = last_published();
    read.release.notify_one();
    drop(cmd_tx);
    let _ = handle.await;
    assert!(session.has_active_assistant_turn());
    assert!(session.pending_restorations().is_empty());
    assert_eq!(observations.prompts.lock().unwrap().len(), 1);
}

#[test]
fn a_subagent_refuses_send_queued() {
    let child = miso_core::test_support::child_with_outcome(&Session::default(), "reviewer", None);

    assert!(!crate::agent_loop::child_run::child_action_allowed(
        &child,
        &Action::SendQueued
    ));
}
