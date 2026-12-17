//! The real loop on the real `ClaudeAgentProvider`, with a scripted `claude`.
use super::common::*;
use crate::agent::agent_loop::LoopWiring;
use crate::agent::live_session::StartupSessionMode;
use crate::agent::protocol::{Action, AgentError, Decision};
use crate::agent::types::Session;
use crate::agent::types::{ToolItemStatus, TurnStatus};
use crate::config::ToolLimits;
use crate::project::SessionOrigin;
use crate::provider::claude_agent::ClaudeAgentProvider;
use crate::provider::claude_agent::tests::fake_claude::{FakeClaude, Given, calls, refused, says};
use crate::session_store::SessionStore;
use std::sync::Arc;
use uuid::Uuid;

/// The real loop on a fresh Session and workspace, running `claude`.
struct Run {
    commands: RootCommands,
    run: tokio::task::JoinHandle<Result<Session, AgentError>>,
    root: std::path::PathBuf,
    // Kept for the run.
    _dirs: [tempfile::TempDir; 2],
}

fn run_loop(claude: &FakeClaude) -> Run {
    let state = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path().canonicalize().unwrap();
    let origin = SessionOrigin::new(root.clone(), root.clone()).unwrap();
    let store = SessionStore::new(state.path().into(), project(), origin);
    let (runtime, session) = start_runtime(store, StartupSessionMode::New);
    let (commands, rx) = root_channel(session.id());
    let config = sh_workspace_config(
        rx,
        ClaudeAgentProvider::new(true),
        runtime,
        root.clone(),
        ToolLimits::default(),
        Arc::default(),
    );
    let run = tokio::spawn(run_agent_loop(LoopConfig {
        wiring: LoopWiring {
            env: claude.env(&[]),
            ..config.wiring
        },
        ..config
    }));
    Run {
        commands,
        run,
        root,
        _dirs: [state, workspace],
    }
}

fn submit(commands: &RootCommands, text: &str) {
    commands
        .send(Action::SubmitComposer {
            submission_id: Uuid::new_v4(),
            text: text.into(),
        })
        .unwrap();
}

fn shell(command: &str) -> Vec<serde_json::Value> {
    let arguments = serde_json::json!({ "command": command });
    calls(&[("toolu_1", "shell", arguments)])
}

/// The bug this pins: the refused bare call was run as well as the corrected one.
#[tokio::test]
async fn a_bare_tool_name_claude_code_refused_does_not_run_the_command_twice() {
    let claude = FakeClaude::new();
    let arguments = serde_json::json!({ "command": "printf ran >> ran.txt" });
    let mut first = refused("toolu_0", "shell", arguments.clone());
    first.extend(calls(&[("toolu_1", "shell", arguments)]));
    claude.reply(first);
    claude.reply(says("all done"));
    let Run {
        commands,
        run,
        root,
        _dirs,
    } = run_loop(&claude);

    submit(&commands, "run it");
    let waiting = wait_for_awaiting_approvals().await;
    assert_eq!(waiting.calls.len(), 1);
    commands
        .send(Action::ToolApproval {
            tool_item_id: waiting.calls[0].tool_item_id,
            decision: Decision::Approve { note: None },
        })
        .unwrap();
    wait_for_snapshot(5_000, |session| {
        session
            .turns()
            .last()
            .and_then(|turn| assistant_turn_text(turn))
            .as_deref()
            == Some("all done")
    })
    .await;
    assert_eq!(
        std::fs::read_to_string(root.join("ran.txt")).unwrap(),
        "ran"
    );

    drop(commands);
    run.await.unwrap().unwrap();
}

#[tokio::test]
async fn an_approved_call_continues_in_the_process_that_asked_for_it() {
    let claude = FakeClaude::new();
    claude.reply(shell("printf ran | tee ran.txt"));
    claude.reply(says("all done"));
    let Run {
        commands,
        run,
        root,
        _dirs,
    } = run_loop(&claude);

    submit(&commands, "run it");
    let waiting = wait_for_awaiting_approvals().await;
    assert_eq!(claude.starts()[0].only_text(), "run it");
    assert!(!root.join("ran.txt").exists());

    commands
        .send(Action::ToolApproval {
            tool_item_id: waiting.calls[0].tool_item_id,
            decision: Decision::Approve { note: None },
        })
        .unwrap();
    let session = wait_for_snapshot(5_000, |session| {
        session
            .turns()
            .last()
            .and_then(|turn| assistant_turn_status(turn))
            == Some(TurnStatus::Finalized)
    })
    .await;
    let reply = session.turns().last().and_then(|t| assistant_turn_text(t));
    assert_eq!(reply.as_deref(), Some("all done"));
    assert!(root.join("ran.txt").exists());

    let [start] = claude.starts().try_into().ok().expect("exactly one start");
    let [Given::Text(_), Given::Answer { call, output }] = &start.given[..] else {
        panic!("{:?}", start.given);
    };
    assert_eq!(call, "toolu_1");
    assert!(output.contains("ran"), "{output}");

    drop(commands);
    run.await.unwrap().unwrap();
    start.gone().await;
}

#[tokio::test]
async fn a_cancel_while_calls_wait_is_followed_by_a_replay_in_a_new_process() {
    let claude = FakeClaude::new();
    claude.reply(shell("printf ran | tee ran.txt"));
    claude.reply(says("fresh start"));
    let Run {
        commands,
        run,
        root,
        _dirs,
    } = run_loop(&claude);

    submit(&commands, "run it");
    wait_for_awaiting_approvals().await;
    commands.send(cancel_current()).unwrap();
    wait_for_snapshot(5_000, |session| {
        session
            .turns()
            .last()
            .and_then(|turn| assistant_turn_status(turn))
            == Some(TurnStatus::Interrupted)
    })
    .await;
    submit(&commands, "never mind");
    wait_for_snapshot(5_000, |session| {
        session
            .turns()
            .last()
            .and_then(|turn| assistant_turn_text(turn))
            .as_deref()
            == Some("fresh start")
    })
    .await;
    assert!(!root.join("ran.txt").exists());

    let [first, second] = claude.starts().try_into().ok().expect("two starts");
    assert_eq!(first.only_text(), "run it");
    let replay = second.only_text();
    assert!(
        replay.contains("run it") && replay.ends_with("never mind"),
        "{replay}"
    );
    first.gone().await;

    drop(commands);
    run.await.unwrap().unwrap();
    second.gone().await;
}

/// The bug this pins: the stopped request was sent as a new one, so Claude ran it again.
#[tokio::test]
async fn a_request_stopped_while_its_command_ran_reaches_the_new_process_only_as_history() {
    let claude = FakeClaude::new();
    claude.reply(shell("sleep 30"));
    claude.reply(says("4"));
    let Run {
        commands,
        run,
        root: _,
        _dirs,
    } = run_loop(&claude);

    submit(&commands, "run it");
    let waiting = wait_for_awaiting_approvals().await;
    let tool_item_id = waiting.calls[0].tool_item_id;
    commands
        .send(Action::ToolApproval {
            tool_item_id,
            decision: Decision::Approve { note: None },
        })
        .unwrap();
    wait_for_snapshot(5_000, |session| {
        session.tool_item_status(tool_item_id) == Some(ToolItemStatus::Running)
    })
    .await;
    commands.send(cancel_current()).unwrap();
    wait_for_snapshot(5_000, |session| {
        session
            .turns()
            .last()
            .and_then(|turn| assistant_turn_status(turn))
            == Some(TurnStatus::Interrupted)
    })
    .await;
    submit(&commands, "What is 2+2?");
    wait_for_snapshot(5_000, |session| {
        session
            .turns()
            .last()
            .and_then(|turn| assistant_turn_text(turn))
            .as_deref()
            == Some("4")
    })
    .await;

    let [_, second] = claude.starts().try_into().ok().expect("two starts");
    let (history, new) = second
        .only_text()
        .split_once("\n</miso_history>\n\n")
        .expect("a history");
    assert_eq!(new, "What is 2+2?");
    assert!(history.contains("<user>\"run it\"</user>"), "{history}");
    assert!(
        history.contains("<stopped_reply>{") && history.contains("sleep 30"),
        "{history}"
    );

    drop(commands);
    run.await.unwrap().unwrap();
    second.gone().await;
}
