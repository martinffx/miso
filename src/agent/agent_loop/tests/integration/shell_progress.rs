//! The Tool Progress of a running shell call: its start time, which stays while output arrives,
//! outlives a provider error for a User Shell Call, is removed on settle and never reaches the
//! Session Log.
use super::common::*;
use crate::agent::live_session::StartupSessionMode;
use crate::agent::protocol::{Action, Decision};
use crate::agent::types::{ItemId, Session, ToolItemStatus};
use crate::provider::types::{ProviderError, ProviderEvent, StopReason};
use std::path::Path;
use std::sync::Arc;
use tokio::sync::Notify;
use uuid::Uuid;

fn submit_shell(command: &str) -> Action {
    Action::SubmitShell {
        submission_id: Uuid::new_v4(),
        command: command.into(),
    }
}

fn submit_prompt(text: &str) -> Action {
    Action::SubmitComposer {
        submission_id: Uuid::new_v4(),
        text: text.into(),
    }
}

/// A command that prints `live`, then waits until `gate` exists.
fn gated_command(gate: &Path) -> String {
    format!(
        "echo live; while [ ! -e {} ]; do sleep 0.02; done",
        gate.display()
    )
}

fn silent_gated_command(gate: &Path) -> String {
    format!("while [ ! -e {} ]; do sleep 0.02; done", gate.display())
}

fn user_shell_id(session: &Session) -> Option<ItemId> {
    session
        .turns()
        .iter()
        .filter_map(|turn| turn.as_user())
        .flat_map(|user| user.tool_items().iter())
        .find(|tool| tool.name() == "shell")
        .map(|tool| tool.id())
}

fn started_at(session: &Session, id: ItemId) -> Option<chrono::DateTime<chrono::Utc>> {
    session
        .live()
        .tool_progress()
        .get(&id)
        .and_then(|progress| progress.started_at)
}

fn has_output(session: &Session, id: ItemId) -> bool {
    session
        .live()
        .tool_progress()
        .get(&id)
        .and_then(|progress| progress.data.as_ref())
        .is_some_and(|data| data.get("chunks").is_some())
}

fn done_script() -> StreamScript {
    StreamScript::Finite(vec![
        ProviderEvent::TextDelta("noted".to_string()),
        ProviderEvent::Done {
            stop_reason: StopReason::EndTurn,
        },
    ])
}

#[tokio::test]
async fn a_silent_user_shell_call_publishes_its_start_time_with_no_output_and_settling_removes_it()
{
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let gate = dir.path().join("gate");
    let agent = ShellTestAgent::start(
        &store,
        dir.path(),
        StartupSessionMode::New,
        vec![done_script()],
    );

    agent
        .commands
        .send(submit_shell(&silent_gated_command(&gate)))
        .unwrap();
    let running = wait_for_published(2_000, |session| {
        user_shell_id(session).is_some_and(|id| started_at(session, id).is_some())
    })
    .await;
    let id = user_shell_id(&running).unwrap();
    assert!(!has_output(&running, id), "a silent command has no output");

    std::fs::write(&gate, "").unwrap();
    let settled = wait_for_published(5_000, |session| {
        session.tool_item_status(id) == Some(ToolItemStatus::Completed)
    })
    .await;
    assert!(settled.live().tool_progress().get(&id).is_none());
    agent.shutdown().await;
}

#[tokio::test]
async fn later_output_keeps_the_start_time() {
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let gate = dir.path().join("gate");
    let agent = ShellTestAgent::start(
        &store,
        dir.path(),
        StartupSessionMode::New,
        vec![done_script()],
    );

    agent
        .commands
        .send(submit_shell(&gated_command(&gate)))
        .unwrap();
    let started = wait_for_published(2_000, |session| {
        user_shell_id(session).is_some_and(|id| started_at(session, id).is_some())
    })
    .await;
    let id = user_shell_id(&started).unwrap();
    let first = started_at(&started, id).unwrap();
    let with_output = wait_for_published(2_000, |session| has_output(session, id)).await;

    assert_eq!(started_at(&with_output, id), Some(first));
    // The count of lines written rides with the chunks.
    let progress = &with_output.live().tool_progress()[&id];
    assert_eq!(progress.data.as_ref().unwrap()["lines"], 1);
    std::fs::write(&gate, "").unwrap();
    agent.shutdown().await;
}

#[tokio::test]
async fn a_model_shell_call_publishes_its_start_time_once_it_runs() {
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let gate = dir.path().join("gate");
    let agent = ShellTestAgent::start(
        &store,
        dir.path(),
        StartupSessionMode::New,
        vec![
            shell_calls(&[("model", &silent_gated_command(&gate))]),
            done_script(),
        ],
    );

    agent.commands.send(submit_prompt("go")).unwrap();
    let waiting = wait_for_awaiting_approvals().await;
    let id = waiting.calls[0].tool_item_id;
    assert!(started_at(&last_published(), id).is_none());
    agent
        .commands
        .send(Action::ToolApproval {
            tool_item_id: id,
            decision: Decision::Approve { note: None },
        })
        .unwrap();
    let running = wait_for_published(2_000, |session| started_at(session, id).is_some()).await;
    assert!(!has_output(&running, id));

    std::fs::write(&gate, "").unwrap();
    let settled = wait_for_published(5_000, |session| {
        session.tool_item_status(id) == Some(ToolItemStatus::Completed)
    })
    .await;
    assert!(settled.live().tool_progress().get(&id).is_none());
    agent.shutdown().await;
}

#[tokio::test]
async fn a_provider_error_leaves_a_running_user_shell_calls_progress_alone() {
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let gate = dir.path().join("gate");
    let release = Arc::new(Notify::new());
    let agent = ShellTestAgent::start(
        &store,
        dir.path(),
        StartupSessionMode::New,
        vec![
            StreamScript::Gated(
                vec![ProviderEvent::TextDelta("thinking".to_string())],
                release.clone(),
                ProviderEvent::Error(ProviderError::Internal("provider failed".into())),
            ),
            done_script(),
        ],
    );

    agent.commands.send(submit_prompt("go")).unwrap();
    wait_for_prompt_count(&agent.observations, 1).await;
    agent
        .commands
        .send(submit_shell(&gated_command(&gate)))
        .unwrap();
    let running = wait_for_published(2_000, |session| {
        user_shell_id(session).is_some_and(|id| started_at(session, id).is_some())
    })
    .await;
    let id = user_shell_id(&running).unwrap();
    let first = started_at(&running, id).unwrap();
    wait_for_published(2_000, |session| has_output(session, id)).await;

    release.notify_one();
    // The drain that follows the error ends with the assistant turn interrupted.
    let failed = wait_for_published(5_000, |session| {
        session.live().error().is_some() && !session.has_active_assistant_turn()
    })
    .await;

    assert_eq!(started_at(&failed, id), Some(first));
    // A Client attaching now starts from the loop's own Session, which the drain changed.
    let attached = attached_now();
    assert_eq!(started_at(&attached, id), Some(first));
    assert!(has_output(&attached, id), "its output survives the error");
    std::fs::write(&gate, "").unwrap();
    agent.shutdown().await;
}

#[tokio::test]
async fn the_start_time_never_reaches_the_session_log() {
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let gate = dir.path().join("gate");
    let agent = ShellTestAgent::start(
        &store,
        dir.path(),
        StartupSessionMode::New,
        vec![done_script()],
    );

    agent
        .commands
        .send(submit_shell(&gated_command(&gate)))
        .unwrap();
    let running = wait_for_published(2_000, |session| {
        user_shell_id(session).is_some_and(|id| started_at(session, id).is_some())
    })
    .await;
    let id = user_shell_id(&running).unwrap();
    let start_time = serde_json::to_string(&started_at(&running, id).unwrap()).unwrap();
    std::fs::write(&gate, "").unwrap();
    wait_for_published(5_000, |session| {
        session.tool_item_status(id) == Some(ToolItemStatus::Completed)
    })
    .await;
    wait_for_prompt_count(&agent.observations, 1).await;
    agent.shutdown().await;
    flush_store(&store).await;

    let log = std::fs::read_to_string(store.log_path(running.id())).unwrap();
    assert!(log.contains("echo live"), "the log holds the call");
    assert!(
        log.contains("Settled"),
        "the log holds the settled call: {log}"
    );
    assert!(!log.contains(&start_time), "{log}");
}
