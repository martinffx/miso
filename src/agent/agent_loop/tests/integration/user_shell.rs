//! User Shell Calls: `Action::SubmitShell` runs a command with no approval, in any Mode, and
//! records it as a User Turn without starting a Provider call.
use super::common::*;
use crate::agent::live_session::StartupSessionMode;
use crate::agent::protocol::Action;
use crate::agent::types::{ItemId, Session, ToolItem, ToolItemStatus, UserTurnStatus};
use uuid::Uuid;

fn submit_shell(command: &str) -> Action {
    Action::SubmitShell {
        submission_id: Uuid::new_v4(),
        command: command.into(),
    }
}

/// The `shell` Tool Item of the first User Turn that holds one.
fn user_shell_item(session: &Session) -> Option<&ToolItem> {
    session
        .turns()
        .iter()
        .filter_map(|turn| turn.as_user())
        .flat_map(|user| user.tool_items().iter())
        .map(|tool| &**tool)
        .find(|tool| tool.name() == "shell")
}

fn user_turn_statuses(session: &Session) -> Vec<UserTurnStatus> {
    session
        .turns()
        .iter()
        .filter_map(|turn| turn.as_user())
        .map(|user| user.status())
        .collect()
}

#[tokio::test]
async fn an_idle_shell_submission_records_a_settled_turn_and_never_calls_the_provider() {
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let agent = ShellTestAgent::start(&store, dir.path(), StartupSessionMode::New, Vec::new());

    let reply = agent.commands.request(submit_shell("echo hello"));
    wait_for_submission_accepted(reply).await;
    let session = wait_for_published(2_000, |session| {
        user_turn_statuses(session) == [UserTurnStatus::Recorded]
    })
    .await;

    let tool = user_shell_item(&session).expect("the turn holds the shell call");
    assert_eq!(tool.status(), ToolItemStatus::Completed);
    assert!(format!("{:?}", tool.result()).contains("hello"));
    let turn = session.turns()[0].as_user().unwrap();
    assert_eq!(turn.items()[0].text(), "!echo hello");
    assert!(agent.observations.prompts.lock().unwrap().is_empty());
    agent.shutdown().await;
}

#[tokio::test]
async fn a_shell_submission_runs_in_plan_mode_without_asking_for_approval() {
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let marker = dir.path().join("ran");
    let agent = ShellTestAgent::start_in_plan_mode(&store, dir.path());

    agent
        .commands
        .send(submit_shell(&format!("touch {}", marker.display())))
        .unwrap();
    // No published Session ever asks to approve the call: it is Running or settled throughout.
    let session = wait_for_published(2_000, |session| {
        assert!(
            WaitingApprovals::from_session(session).is_none(),
            "a User Shell Call asked for approval"
        );
        user_turn_statuses(session) == [UserTurnStatus::Recorded]
    })
    .await;

    assert_eq!(
        user_shell_item(&session).map(ToolItem::status),
        Some(ToolItemStatus::Completed)
    );
    assert!(marker.exists(), "the command did not run");
    assert!(agent.observations.prompts.lock().unwrap().is_empty());
    agent.shutdown().await;
}

#[tokio::test]
async fn live_output_is_published_while_the_shell_call_runs() {
    let dir = tempfile::tempdir().unwrap();
    let store = session_store(dir.path());
    let agent = ShellTestAgent::start(&store, dir.path(), StartupSessionMode::New, Vec::new());

    agent
        .commands
        .send(submit_shell("echo live; sleep 1"))
        .unwrap();
    let running = wait_for_published(2_000, |session| user_shell_item(session).is_some()).await;
    let item_id: ItemId = user_shell_item(&running).unwrap().id();
    let chunks = wait_for_shell_output(item_id).await;

    assert!(
        chunks
            .iter()
            .any(|chunk| format!("{chunk:?}").contains("live"))
    );
    // A Client attaching after the call settled sees no Live Output for it.
    wait_for_published(5_000, |session| {
        user_turn_statuses(session) == [UserTurnStatus::Recorded]
    })
    .await;
    assert!(
        attached_now()
            .live()
            .tool_progress()
            .get(&item_id)
            .is_none()
    );
    agent.shutdown().await;
}
